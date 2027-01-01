use super::*;

fn unknown_move(plan: &Plan) -> Record {
    use crate::operations::{Recovery, SftpRecoveryPhase};
    use crate::ssh::{SftpRequest, SftpRequestIssue};

    let mut record = unknown_record(plan);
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
    record
}

#[test]
fn unresolved_remote_move_reports_the_private_stage_and_source_removal() {
    let (root, mut controller, _queue, plan) = fixture();
    let record = unknown_move(&plan);
    install(&mut controller, plan, record);

    confirm_save(&mut controller, root.path());
    assert_report(
        root.path(),
        &[
            "/remote/source",
            "Phase: StageCleanup",
            "Phase: SourceRemoval",
            "Last acknowledged: Publication",
            "Unresolved request: SFTP remove owned stage",
            "Unresolved request: SFTP REMOVE",
        ],
    );
}

#[test]
fn incident_with_only_remote_uncertainty_leads_to_separate_sftp_confirmation() {
    use crate::browser::operations::sftp_mutation_tests::screen;
    let (_root, mut c, _queue, plan) = fixture();
    install(&mut c, plan.clone(), unknown_move(&plan));
    let mut trash = plan;
    trash.operation = Operation::Trash;
    trash.destination = None;
    let mut record =
        crate::operations::execute(&trash, Options::default(), &true.into(), |_| Decision::Skip);
    record.entries[0].outcome = Outcome::SafetyIncident;
    c.register_operation(101, trash, Options::default(), None);
    c.complete_operation(Update::Finished { id: 101, record });
    key(&mut c, KeyCode::Char('q'));
    let incident = screen(&c, 120);
    assert!(incident.contains("ACKNOWLEDGE"), "{incident}");
    assert!(!incident.contains("Exit disabled"), "{incident}");
    for ch in "ACKNOWLEDGE".chars() {
        key(&mut c, KeyCode::Char(ch));
    }
    key(&mut c, KeyCode::F(10));
    assert!(!c.quit);
    assert!(matches!(
        c.app.operations.dialog,
        Some(Dialog::SftpExit { .. })
    ));
    assert!(screen(&c, 120).contains("Sent SFTP requests may still complete."));
}
