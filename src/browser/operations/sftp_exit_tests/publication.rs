use super::*;

#[test]
fn unresolved_sftp_exit_requires_confirmation_and_private_report_before_save_quit() {
    let (root, mut controller, _queue, plan) = fixture();
    let record = unknown_record(&plan);
    install(&mut controller, plan, record);
    let config = root.path().join("config.toml");
    let pool = Pool::new(Default::default()).unwrap();

    key(&mut controller, KeyCode::Char('Q'));
    assert!(matches!(
        controller.app.operations.dialog,
        Some(Dialog::SftpExit { save: true })
    ));
    key(&mut controller, KeyCode::Enter);
    assert!(!controller.quit);
    assert!(controller.app.operations.exit_snapshot.is_none());
    assert!(!root.path().join("recovery").exists());

    key(&mut controller, KeyCode::Char('Q'));
    key(&mut controller, KeyCode::F(10));
    assert!(!controller.quit);
    fs::write(root.path().join("recovery"), b"occupied").unwrap();
    start_sftp_exit(&mut controller, Some(&config), &pool);
    assert!(controller.app.operations.sftp_exit_publication.is_some());
    key(&mut controller, KeyCode::Esc);
    assert!(!controller.quit);
    assert!(matches!(
        controller.app.operations.dialog,
        Some(Dialog::SftpExit { .. })
    ));
    await_report(&mut controller);
    assert!(controller.app.operations.sftp_exit_error.is_some());
    assert_eq!(fs::read(root.path().join("recovery")).unwrap(), b"occupied");
    key(&mut controller, KeyCode::Esc);
    assert!(controller.app.operations.exit_snapshot.is_none());
    assert!(!controller.quit);

    key(&mut controller, KeyCode::Char('Q'));
    key(&mut controller, KeyCode::F(10));
    start_sftp_exit(&mut controller, Some(&config), &pool);
    await_report(&mut controller);
    fs::remove_file(root.path().join("recovery")).unwrap();
    assert!(!controller.quit);
    assert!(!controller.save_session);

    key(&mut controller, KeyCode::F(10));
    start_sftp_exit(&mut controller, Some(&config), &pool);
    await_report(&mut controller);
    assert!(controller.quit && controller.save_session);
    assert!(controller.app.operations.exit_snapshot.is_some());
    assert_report(root.path(), &["OutcomeUnknown", "StageClose"]);
}

#[test]
fn cancelled_operation_with_abandoned_stage_requires_confirmed_recovery_report() {
    let (root, mut controller, _queue, plan) = fixture();
    let mut record = unknown_record(&plan);
    record.entries[0].outcome = Outcome::Cancelled;
    assert!(plan.retry(&record).is_ok());
    install(&mut controller, plan, record);

    confirm_save(&mut controller, root.path());
    assert_report(root.path(), &["Cancelled", "StageClose"]);
}

#[test]
fn failed_exit_report_requires_an_explicit_exit_without_it() {
    let (root, mut controller, _queue, plan) = fixture();
    let record = unknown_record(&plan);
    install(&mut controller, plan, record);
    let pool = Pool::new(Default::default()).unwrap();
    key(&mut controller, KeyCode::Char('q'));
    key(&mut controller, KeyCode::Char('q'));
    assert!(!controller.quit);
    let geometry = crate::ui::geometry(&controller.app, Rect::new(0, 0, 120, 30));
    for event in [
        KeyEvent::new(KeyCode::F(10), KeyModifiers::SHIFT),
        KeyEvent::new_with_kind(
            KeyCode::F(10),
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Repeat,
        ),
    ] {
        controller.handle(InputEvent::Key(event), &geometry, Duration::ZERO);
        assert!(controller.app.operations.sftp_exit_report.is_none());
        assert!(matches!(
            controller.app.operations.dialog,
            Some(Dialog::SftpExit { .. })
        ));
    }
    key(&mut controller, KeyCode::F(10));
    start_sftp_exit(&mut controller, None, &pool);
    assert!(controller.app.operations.sftp_exit_error.is_some());
    assert!(!controller.quit);
    key(&mut controller, KeyCode::Char('q'));
    assert!(controller.quit);
    assert!(!root.path().join("recovery").exists());
}

#[test]
fn abandoned_download_requires_confirmation_and_reports_only_recorded_paths() {
    let (root, mut controller, _queue, plan) = fixture();
    let mut record = unknown_record(&plan);
    let entry = &mut record.entries[0];
    let stage = root.path().join(".tfm-stage-test");
    let sibling = root.path().join(".tfm-download-test");
    let destination = root.path().join("downloaded");
    entry.source = remote_path(b"/remote/source-\xff");
    entry.destination = Some(destination.clone().into());
    entry.bytes = 0;
    entry.recovery = Some(crate::operations::Recovery::AbandonedDownload {
        root: stage.clone(),
        sibling: Some(sibling.clone()),
    });
    install(&mut controller, plan, record);
    let job = &controller.app.operations.history[0];
    assert!(job.can_reconcile() && !job.can_retry());
    key(&mut controller, KeyCode::Char('q'));
    assert!(matches!(
        controller.app.operations.dialog,
        Some(Dialog::SftpExit { save: false })
    ));
    key(&mut controller, KeyCode::Enter);
    assert!(!controller.quit && !root.path().join("recovery").exists());
    confirm_save(&mut controller, root.path());
    assert_report_contents(
        root.path(),
        &[
            "sftp://user@offline:22/remote/source-%FF",
            destination.to_str().unwrap(),
            stage.to_str().unwrap(),
            sibling.to_str().unwrap(),
            "Destination publication: Not attempted",
        ],
    );
}
