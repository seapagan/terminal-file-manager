use super::*;

#[test]
fn unresolved_sftp_exit_requires_confirmation_and_private_report_before_save_quit() {
    let (root, mut controller, _queue, plan) = fixture();
    let record = unknown_record(&plan);
    install(&mut controller, plan, record);
    let config = root.path().join("config.toml");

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
    super::super::finish_sftp_exit(&mut controller, None);
    assert!(!controller.quit);
    assert!(!controller.save_session);

    key(&mut controller, KeyCode::F(10));
    super::super::finish_sftp_exit(&mut controller, Some(&config));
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
fn unresolved_remote_move_reports_the_private_stage_and_source_removal() {
    use crate::operations::{Recovery, SftpRecoveryPhase};
    use crate::ssh::{SftpRequest, SftpRequestIssue};

    let (root, mut controller, _queue, plan) = fixture();
    let mut record = unknown_record(&plan);
    let entry = &mut record.entries[0];
    let Some(Recovery::Sftp(mut cleanup)) = entry.recovery.take() else {
        panic!("fixture stage unavailable");
    };
    cleanup.phase = SftpRecoveryPhase::StageCleanup;
    cleanup.last_acknowledged = Some(SftpRecoveryPhase::Publication);
    cleanup.receipt.issues = vec![(SftpRequest::StageRemove, SftpRequestIssue::Unresolved)];
    let mut removal = cleanup.clone();
    removal.stage = None;
    removal.phase = SftpRecoveryPhase::SourceRemoval;
    removal.receipt.issues = vec![(SftpRequest::Remove, SftpRequestIssue::Unresolved)];
    entry.source = remote_path(b"/remote/source");
    entry.destination_committed = true;
    entry.recovery = Some(Recovery::Move {
        cleanup,
        removal: Box::new(Recovery::Sftp(removal)),
    });
    install(&mut controller, plan, record);

    confirm_save(&mut controller, root.path());
    assert_report(
        root.path(),
        &[
            "/remote/source",
            "Phase: StageCleanup",
            "Phase: SourceRemoval",
            "Some(Publication)",
            "(StageRemove, Unresolved)",
            "(Remove, Unresolved)",
        ],
    );
}

fn confirm_save(controller: &mut Controller, root: &Path) {
    key(controller, KeyCode::Char('Q'));
    assert!(matches!(
        controller.app.operations.dialog,
        Some(Dialog::SftpExit { save: true })
    ));
    key(controller, KeyCode::F(10));
    super::super::finish_sftp_exit(controller, Some(&root.join("config.toml")));
    assert!(controller.quit && controller.save_session);
}

fn remote_path(raw: &[u8]) -> crate::operations::OperationPath {
    use crate::operations::{OperationPath, SftpPath};
    use crate::ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint};
    use russh::keys::ssh_key::Fingerprint;

    OperationPath::Sftp(
        SftpPath::new(
            Endpoint::parse("user@offline").unwrap(),
            FilesystemIdentity {
                host_key: Fingerprint::Sha256([7; 32]),
                authentication: Authentication::Password,
            },
            raw,
        )
        .unwrap(),
    )
}

fn unknown_record(plan: &Plan) -> Record {
    use crate::operations::{EntryResult, Recovery, SftpRecovery, SftpRecoveryPhase};
    use crate::ssh::SftpWriterState;
    Record {
        entries: vec![EntryResult {
            recovery: Some(Recovery::Sftp(Box::new(SftpRecovery {
                receipt: Default::default(),
                stage: Some(remote_path(b"/remote/.tfm-\xff")),
                phase: SftpRecoveryPhase::Publication,
                last_acknowledged: Some(SftpRecoveryPhase::StageClose),
                writer: SftpWriterState::Closed,
                acknowledged_bytes: 77,
            }))),
            source: plan.operands[0].local_path().clone().into(),
            destination: Some(remote_path(b"/remote/final-\xff")),
            kind: crate::fs::EntryKind::File,
            outcome: Outcome::OutcomeUnknown,
            bytes: 77,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            detail: "untrusted server diagnostic must not persist".into(),
            trash: None,
        }],
    }
}

fn assert_report(root: &Path, expected: &[&str]) {
    let files: Vec<_> = fs::read_dir(root.join("recovery"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let report = fs::read_to_string(&files[0]).unwrap();
    for part in [
        "sftp://user@offline:22/remote/final-%FF",
        "/remote/.tfm-%FF",
    ]
    .into_iter()
    .chain(expected.iter().copied())
    {
        assert!(report.contains(part), "{report}");
    }
    assert!(!report.contains("untrusted server diagnostic"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn unresolved_remote_outcome_waits_for_active_local_job_before_exit() {
    let (root, mut controller, mut queue, plan) = fixture();
    install(&mut controller, plan.clone(), unknown_record(&plan));
    fs::write(root.path().join("target/source"), b"previous destination").unwrap();
    let id = queue.submit(plan.clone(), Options::default()).unwrap();
    controller.register_operation(id, plan, Options::default(), None);

    let reply = loop {
        let update = queue
            .next(Duration::from_secs(5))
            .expect("local operation update");
        if let Update::Conflict { reply, .. } = &update {
            break reply.clone();
        }
        controller.complete_operation(update);
    };
    key(&mut controller, KeyCode::Char('q'));
    assert!(matches!(
        controller.app.operations.dialog,
        Some(Dialog::Exit { save: false })
    ));
    key(&mut controller, KeyCode::Char('w'));
    assert!(!controller.quit);
    assert!(!root.path().join("recovery").exists());

    reply.send(Decision::Skip).unwrap();
    assert_eq!(acknowledge(&mut controller, &mut queue, Decision::Skip), id);
    assert!(matches!(
        controller.app.operations.dialog,
        Some(Dialog::SftpExit { save: false })
    ));
    assert!(!controller.quit);
    assert_eq!(
        fs::read(root.path().join("target/source")).unwrap(),
        b"previous destination"
    );
}

#[test]
fn changed_transfer_destination_is_rejected_before_queueing() {
    use crate::{app::transfer::TransferRequest, workers::Pool};

    let (root, mut controller, mut queue, _) = fixture();
    controller.app.transfer.request = Some(TransferRequest {
        source: 1,
        source_path: crate::app::transfer::TransferTarget::from_pane(&controller.app.panes[1], 1)
            .unwrap()
            .path,
        destination: root.path().join("old-destination").into(),
        destination_pane: Some(0),
        route: crate::operations::SftpRoute::Download,
        plan: Plan::mkdir(root.path().into()),
        options: Options { checksum: true },
    });

    let pool = Pool::new(Default::default()).unwrap();
    super::super::submit_with_pool(&mut controller, &mut queue, &pool);
    assert!(controller.app.transfer.request.is_none());
    assert!(controller.app.operations.history.is_empty());
    assert!(queue.next(Duration::ZERO).is_none());
    assert_eq!(
        controller.app.operations.last_error.as_deref(),
        Some("Destination changed. Reopen the transfer.")
    );
    assert_eq!(
        fs::read(root.path().join("source")).unwrap(),
        b"approved bytes"
    );
}
