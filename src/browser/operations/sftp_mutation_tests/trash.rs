use super::*;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

#[tokio::test]
async fn unavailable_remote_trash_offers_a_separate_delete_preview() {
    let peer = DeletionPeer::default();
    let (session, server) = crate::ssh::test_sftp::connect_at(peer.clone(), "fixture@host").await;
    tokio::time::timeout(Duration::from_secs(20), async {
        tokio::task::spawn_blocking(move || review_trash(session, peer))
            .await
            .unwrap();
        server.await.unwrap();
    })
    .await
    .expect("remote Trash fixture did not finish");
}

fn review_trash(session: crate::ssh::Session, peer: DeletionPeer) {
    let (_root, mut c, mut queue, _) = fixture();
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

    show_unavailable_trash(&mut c, &mut queue, &pool);
    assert!(!operation_dialog(&c).ready);
    assert!(operation_dialog(&c).trash_unavailable.is_some());
    assert!(c.app.operations.history.is_empty());
    assert!(!peer.removed.load(Ordering::Relaxed));

    click_delete_review(&mut c);
    assert_eq!(
        operation_dialog(&c).plan.operands[0].remote_path(),
        Some(FILE)
    );
    key(&mut c, KeyCode::Char('D'));
    assert!(matches!(
        c.app.operations.outbox.as_slice(),
        [Intent::Preview(plan)] if plan.operation == Operation::Delete
    ));
    complete_preview(&mut c, &mut queue, &pool);
    confirm_deletion(&mut c, &mut queue, &pool, &peer);
    pool.shutdown_ssh().unwrap();
}

fn show_unavailable_trash(c: &mut Controller, queue: &mut Queue, pool: &Pool) {
    key(c, KeyCode::F(8));
    let pending = recovery::screen(c, 140);
    assert!(
        pending.contains("Checking Trash for the selected paths"),
        "{pending}"
    );
    let Some(Intent::Preview(plan)) = c.app.operations.outbox.pop() else {
        panic!("expected read-only Trash preview");
    };
    assert_eq!(plan.operation, Operation::Trash);
    c.app
        .operations
        .outbox
        .push(Intent::Submit(plan, Options::default()));
    super::super::submit_with_pool(c, queue, pool);
    assert!(
        c.app
            .operations
            .last_error
            .as_deref()
            .unwrap()
            .contains("confirm an SSH Trash preview")
    );
    assert!(queue.next(Duration::ZERO).is_none());

    let id = 99;
    let Some(Dialog::Operation(dialog)) = &mut c.app.operations.dialog else {
        panic!("expected pending Trash review");
    };
    dialog.preview_id = Some(id);
    c.complete_operation(crate::operations::Update::TrashUnavailable {
        id,
        reason: "Server did not provide Trash discovery evidence".into(),
    });
}

fn click_delete_review(c: &mut Controller) {
    let screen = recovery::screen(c, 140);
    assert!(
        screen.contains("Trash unavailable for this selection"),
        "{screen}"
    );
    let geometry = crate::ui::geometry(&c.app, Rect::new(0, 0, 140, 40));
    assert!(!geometry.operation_enabled(KeyCode::Char('T')));
    assert!(!geometry.operation_enabled(KeyCode::Char('D')));
    let review = geometry
        .operation_controls
        .iter()
        .find(|control| control.target == crate::ui::OperationTarget::Key(KeyCode::F(6)))
        .unwrap();
    assert!(review.enabled);
    c.handle(
        InputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: review.area.x,
            row: review.area.y,
            modifiers: KeyModifiers::NONE,
        }),
        &geometry,
        Duration::ZERO,
    );
}
