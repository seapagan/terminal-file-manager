use super::*;
use crate::operations::{
    EntryResult, OperationPath, Outcome, Record, Recovery, SftpPath, SftpRecovery,
    SftpRecoveryPhase,
};
use crate::ssh::{SftpRequest, SftpRequestIssue, SftpWriterState};

#[test]
fn stage_targeting_retry_is_reconsidered_when_the_owner_stops() {
    for inspecting in [false, true] {
        assert_stopped_stage_refusal(inspecting);
    }
}

fn assert_stopped_stage_refusal(inspecting: bool) {
    let dir = tempfile::tempdir().unwrap();
    let owner = upload(dir.path(), "output");
    let mut retry = upload(dir.path(), "stage");
    retry.retrying = true;
    let stage = target(&retry);
    retry.retry_stages.insert(stage.clone());
    let mut coordinator = Coordinator::default();
    assert!(coordinator.acquire(7, &owner).unwrap());
    assert!(
        coordinator
            .reserve_destination(7, OperationPath::Sftp(stage.clone()))
            .unwrap()
    );
    let record = attempt(
        &owner,
        &stage,
        SftpRecoveryPhase::Publication,
        Outcome::Failed,
    );
    if inspecting {
        coordinator.retain_sftp_stages(7, &record);
        assert_eq!(coordinator.claims[&7].remote.len(), 1);
        assert!(coordinator.resume(7).unwrap());
    }
    let mut blocked_by = None;
    assert!(matches!(
        coordinator
            .acquire_pending(8, &retry, &mut blocked_by, &Evidence::default())
            .unwrap(),
        Admission::Waiting
    ));

    coordinator.retain_sftp_stages(7, &record);
    assert_eq!(coordinator.claims[&7].remote.len(), 1);
    let error = coordinator
        .acquire_pending(8, &retry, &mut blocked_by, &Evidence::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains(&stage.to_string()), "{error}");
    assert!(
        error.contains("job 7") && error.contains("inspect"),
        "{error}"
    );
    assert_eq!(coordinator.active(), 0);
    assert!(
        !coordinator
            .reserve_destination(8, OperationPath::Sftp(stage))
            .unwrap()
    );
}

#[test]
fn retained_link_retry_requires_verified_creation_and_unsubmitted_publication() {
    use SftpRecoveryPhase::{Publication, StageCreation, StageVerified};
    use SftpRequestIssue::{NotSubmitted, Unresolved};
    use SftpWriterState::{CreateUnconfirmed, LinkCreated};

    let dir = tempfile::tempdir().unwrap();
    let owner = upload(dir.path(), "output");
    let stage = target(&upload(dir.path(), "stage"));
    for (acknowledged, writer, issue) in [
        (StageCreation, LinkCreated, NotSubmitted),
        (StageVerified, CreateUnconfirmed, NotSubmitted),
        (StageVerified, LinkCreated, Unresolved),
    ] {
        let mut record = attempt(&owner, &stage, Publication, Outcome::Failed);
        let evidence = link_evidence(&mut record);
        evidence.last_acknowledged = Some(acknowledged);
        evidence.writer = writer;
        evidence.receipt.issues = vec![(SftpRequest::Publish, issue)];

        assert_eq!(record.retained_sftp_stages().next(), Some(&stage));
        assert_eq!(record.retryable_sftp_stages().count(), 0, "{record:?}");
    }
}

#[test]
fn unknown_publication_and_source_removal_do_not_allow_stage_retry() {
    let dir = tempfile::tempdir().unwrap();
    let original = upload(dir.path(), "output");
    let stage_job = upload(dir.path(), "stage");
    let stage = target(&stage_job);
    for (phase, link) in [
        (SftpRecoveryPhase::Publication, false),
        (SftpRecoveryPhase::Publication, true),
        (SftpRecoveryPhase::SourceRemoval, false),
    ] {
        let mut record = attempt(&original, &stage, phase, Outcome::OutcomeUnknown);
        if link {
            link_evidence(&mut record).writer = SftpWriterState::LinkCreated;
        }
        assert!(record.retains_operands());
        assert!(original.retry(&record).is_err());
        assert_eq!(record.retryable_sftp_stages().count(), 0);
        let mut coordinator = Coordinator::default();
        assert!(coordinator.acquire(1, &original).unwrap());
        assert!(
            coordinator
                .reserve_destination(1, OperationPath::Sftp(stage.clone()))
                .unwrap()
        );
        coordinator.quarantine(1);
        assert!(!coordinator.acquire(2, &stage_job).unwrap());
        assert!(!coordinator.acquire(2, &original).unwrap());
        assert_eq!(coordinator.active(), 0);
    }
}

fn link_evidence(record: &mut Record) -> &mut SftpRecovery {
    let entry = &mut record.entries[0];
    entry.kind = crate::fs::EntryKind::Link;
    let Some(Recovery::Sftp(evidence)) = &mut entry.recovery else {
        panic!("expected a retained SFTP link stage");
    };
    evidence
}

fn upload(root: &Path, name: &str) -> Plan {
    let source = root.join(name);
    std::fs::write(&source, b"bytes").unwrap();
    let mut plan = Plan::paths(Operation::Copy, vec![source], Some(root.into())).unwrap();
    sftp_target(&mut plan, "fixture@host", 4, b"/target");
    plan
}

pub(super) fn target(plan: &Plan) -> SftpPath {
    let Some(OperationPath::Sftp(path)) = plan.operation_target(&plan.operands[0]).unwrap() else {
        panic!("expected remote target");
    };
    path
}

pub(super) fn attempt(
    plan: &Plan,
    stage: &SftpPath,
    phase: SftpRecoveryPhase,
    outcome: Outcome,
) -> Record {
    let mut entry = EntryResult::new(
        plan.operation_source(&plan.operands[0]).unwrap(),
        crate::fs::EntryKind::File,
    );
    entry.destination = Some(OperationPath::Sftp(target(plan)));
    entry.outcome = outcome;
    entry.destination_committed = phase == SftpRecoveryPhase::SourceRemoval;
    let request = if entry.destination_committed {
        SftpRequest::Remove
    } else {
        SftpRequest::Publish
    };
    let issue = if outcome == Outcome::Failed {
        SftpRequestIssue::NotSubmitted
    } else {
        SftpRequestIssue::Unresolved
    };
    let receipt = crate::ssh::SftpReceipt {
        issues: vec![(request, issue)],
        ..Default::default()
    };
    entry.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
        receipt,
        stage: Some(OperationPath::Sftp(stage.clone())),
        last_acknowledged: Some(if entry.destination_committed {
            SftpRecoveryPhase::Publication
        } else {
            SftpRecoveryPhase::StageVerified
        }),
        phase,
        writer: SftpWriterState::Closed,
        acknowledged_bytes: 5,
    })));
    Record {
        entries: vec![entry],
    }
}
