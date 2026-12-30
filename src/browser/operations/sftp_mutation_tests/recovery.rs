use super::*;
use crate::operations::Outcome;
use ratatui::{Terminal, backend::TestBackend, buffer::Cell};

#[tokio::test]
async fn lost_remote_delete_reply_exposes_evidence_and_exit_inspects_without_retrying() {
    let reached = Arc::new(tokio::sync::Notify::new());
    let peer = DeletionPeer {
        withhold_remove: Some(Arc::clone(&reached)),
        ..Default::default()
    };
    let (session, server) = crate::ssh::test_sftp::connect_at(peer.clone(), "fixture@host").await;
    let disconnect = server.handle();
    tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(
            async {
                tokio::task::spawn_blocking(move || inspect_lost_delete(session, peer))
                    .await
                    .unwrap()
            },
            async {
                reached.notified().await;
                disconnect
                    .disconnect(
                        russh::Disconnect::ByApplication,
                        "fixture withheld REMOVE reply".into(),
                        String::new(),
                    )
                    .await
                    .unwrap();
            },
        );
        server.await.unwrap();
    })
    .await
    .expect("remote deletion recovery fixture did not finish");
}

fn inspect_lost_delete(session: crate::ssh::Session, peer: DeletionPeer) {
    let (root, mut c, mut queue, _) = fixture();
    c.app.install_sftp(
        1,
        "/remote".into(),
        std::iter::empty(),
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
    );
    install_operand(&mut c, &peer);
    c.app.active = 1;
    let mut pool = Pool::new(Default::default()).unwrap();
    pool.install_ssh(1, session);
    open_delete(&mut c);
    complete_preview(&mut c, &mut queue, &pool);
    submit_confirmed_delete(&mut c, &mut queue, &pool);
    let id = acknowledge(&mut c, &mut queue, Decision::Skip);
    assert!(peer.removed.load(Ordering::Relaxed));
    assert_unknown(&c);

    assert_jobs_evidence(&mut c);
    assert_exit_inspection(&mut c, &mut queue, &pool, id);
    key(&mut c, KeyCode::F(10));
    start_sftp_exit(&mut c, Some(&root.path().join("config.toml")), &pool);
    super::super::tests::sftp_exit_tests::await_report(&mut c);
    assert!(c.quit);
    assert_report(root.path());
    assert!(queue.next(Duration::ZERO).is_none());
    pool.shutdown_ssh().unwrap();
}

fn assert_jobs_evidence(c: &mut Controller) {
    c.app.operations.show_history = true;
    assert_screen(
        c,
        120,
        &["UNKNOWN: retry blocked", "x Inspect recovery paths"],
    );
    assert_screen(c, 29, &["UNKNOWN: no retry"]);
    key(c, KeyCode::Char('e'));
    key(c, KeyCode::PageDown);
    assert!(c.app.operations.scroll > 0);
    key(c, KeyCode::PageUp);
    assert_eq!(c.app.operations.scroll, 0);
    assert_screen(
        c,
        120,
        &["sftp://fixture@host:22/remote/item", "Outcome unknown"],
    );
    key(c, KeyCode::Char('r'));
    assert!(c.app.operations.outbox.is_empty());
    key(c, KeyCode::Esc);
}

fn assert_exit_inspection(c: &mut Controller, queue: &mut Queue, pool: &Pool, id: u64) {
    let geometry = crate::ui::geometry(&c.app, Rect::new(0, 0, 120, 40));
    c.dispatch(crate::input::Action::Quit, &geometry);
    assert!(matches!(
        c.app.operations.dialog,
        Some(Dialog::SftpExit { .. })
    ));
    assert!(inspect_sftp_on_exit(c, queue, pool));
    assert_screen(
        c,
        120,
        &["Checking retained paths through trusted SSH connections."],
    );
    key(c, KeyCode::F(10));
    assert!(!c.quit);
    assert!(c.app.operations.sftp_exit_report.is_none());

    assert_eq!(acknowledge(c, queue, Decision::Skip), id);
    assert_unknown(c);
    let entry = &c.app.operations.history[0].record.as_ref().unwrap().entries[0];
    assert_eq!(
        entry.inspection.as_ref().unwrap().source.to_string(),
        "trusted access unavailable"
    );
}

fn assert_report(root: &std::path::Path) {
    let mut reports = std::fs::read_dir(root.join("recovery")).unwrap();
    let report = std::fs::read_to_string(reports.next().unwrap().unwrap().path()).unwrap();
    assert!(reports.next().is_none());
    assert!(report.contains("Outcome: OutcomeUnknown"), "{report}");
    assert!(report.contains("Phase: PermanentDeletion"), "{report}");
    assert!(
        report.contains("sftp://fixture@host:22/remote/item"),
        "{report}"
    );
}

fn assert_unknown(c: &Controller) {
    let job = &c.app.operations.history[0];
    assert_eq!(job.state, JobState::Unknown);
    assert_eq!(
        job.record.as_ref().unwrap().entries[0].outcome,
        Outcome::OutcomeUnknown
    );
    assert!(job.can_reconcile());
    assert!(!job.can_retry());
}

fn assert_screen(c: &Controller, width: u16, expected: &[&str]) {
    let screen = screen(c, width);
    for text in expected {
        assert!(screen.contains(text), "expected {text:?} in {screen}");
    }
}

pub(in crate::browser::operations) fn screen(c: &Controller, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 40)).unwrap();
    let theme = crate::color::Theme::new(colored_text::ColorLevel::NoColor);
    terminal
        .draw(|frame| {
            crate::ui::render(frame, &c.app, &theme);
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(Cell::symbol)
        .collect()
}
