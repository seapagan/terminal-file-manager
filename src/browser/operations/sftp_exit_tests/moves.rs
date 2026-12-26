use super::*;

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
            "Last acknowledged: Publication",
            "Unresolved request: SFTP remove owned stage",
            "Unresolved request: SFTP REMOVE",
        ],
    );
}
