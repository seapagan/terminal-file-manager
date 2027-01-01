use super::inspection::PathState;
use super::*;
use crate::operations::Recovery;
use crate::{
    fs::EntryKind,
    operations::Record,
    ssh::{
        Authentication, FilesystemIdentity, SftpMutation, SftpRequestIssue, SftpStageFailure,
        endpoint::Endpoint,
    },
};
use russh::keys::ssh_key::Fingerprint;
use std::sync::atomic::AtomicBool;

fn remote(raw: &[u8]) -> SftpPath {
    SftpPath::new(
        Endpoint::parse("fixture@host").unwrap(),
        FilesystemIdentity {
            host_key: Fingerprint::Sha256([4; 32]),
            authentication: Authentication::Password,
        },
        raw,
    )
    .unwrap()
}

fn stage_failure(writer: SftpWriterState, bytes: u64, path: &[u8]) -> SftpStageFailure {
    use SftpRequest::{Close, Open, Symlink, Write};
    use SftpWriterState as W;
    let last_acknowledged = match writer {
        W::Absent | W::CreateUnconfirmed => None,
        W::Open | W::CloseUnconfirmed if bytes > 0 => Some(Write),
        W::Open | W::CloseUnconfirmed => Some(Open),
        W::Closed => Some(Close),
        W::LinkCreated => Some(Symlink),
    };
    let issues = match writer {
        W::CreateUnconfirmed => vec![(Open, SftpRequestIssue::Unresolved)],
        W::Open => vec![(Write, SftpRequestIssue::Rejected)],
        W::CloseUnconfirmed => vec![(Close, SftpRequestIssue::Unresolved)],
        _ => Vec::new(),
    };
    SftpStageFailure {
        stage_removed: false,
        receipt: SftpReceipt {
            last_acknowledged,
            issues,
            ..Default::default()
        },
        path: path.into(),
        writer,
        acknowledged_bytes: bytes,
        error: SftpMutation::Failed(io::Error::other("fixture request failed")),
    }
}

#[test]
fn stage_failure_retains_only_the_acknowledged_progress_of_its_sibling() {
    use SftpRecoveryPhase::{StageClose, StageCreation, StageWrite};
    use SftpWriterState::{Absent, CloseUnconfirmed, Closed, CreateUnconfirmed, LinkCreated, Open};

    let target = remote(b"/target/file");
    for (writer, bytes, expected) in [
        (Absent, 0, None),
        (CreateUnconfirmed, 0, Some((StageCreation, None))),
        (Open, 0, Some((StageWrite, Some(StageCreation)))),
        (Open, 29, Some((StageWrite, Some(StageWrite)))),
        (CloseUnconfirmed, 0, Some((StageClose, Some(StageCreation)))),
        (CloseUnconfirmed, 29, Some((StageClose, Some(StageWrite)))),
        (Closed, 29, Some((StageClose, Some(StageClose)))),
        (LinkCreated, 0, Some((StageCreation, Some(StageCreation)))),
    ] {
        let stage = b"/target/.tfm-stage-\xff";
        let recovered =
            SftpRecovery::from_stage_failure(&target, &stage_failure(writer, bytes, stage))
                .unwrap();
        assert_eq!(
            recovered
                .as_ref()
                .map(|receipt| (receipt.phase, receipt.last_acknowledged)),
            expected
        );
        if let Some(receipt) = recovered {
            assert_eq!(
                (receipt.writer, receipt.acknowledged_bytes),
                (writer, bytes)
            );
            assert_eq!(receipt.stage, Some(OperationPath::Sftp(remote(stage))));
        }
    }
    let foreign = stage_failure(Open, 9, b"/other/.tfm-stage-foreign");
    assert_eq!(
        SftpRecovery::from_stage_failure(&target, &foreign)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}

fn unresolved(
    source: PathBuf,
    destination: Option<OperationPath>,
    stage: Option<OperationPath>,
) -> EntryResult {
    EntryResult {
        source: source.into(),
        destination,
        kind: EntryKind::File,
        outcome: Outcome::OutcomeUnknown,
        destination_committed: false,
        created_directory: false,
        retry_directory: None,
        inspection: None,
        bytes: 3,
        checksum_verified: false,
        detail: "Publication reply lost".into(),
        recovery: Some(Recovery::Sftp(Box::new(SftpRecovery {
            receipt: Default::default(),
            stage,
            phase: SftpRecoveryPhase::Publication,
            last_acknowledged: Some(SftpRecoveryPhase::StageVerified),
            writer: SftpWriterState::Closed,
            acknowledged_bytes: 3,
        }))),
        trash: None,
    }
}

#[tokio::test]
async fn reconciliation_observes_native_paths_without_inventing_a_remote_acknowledgement() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    fs::write(&source, b"abc").unwrap();
    let mut record = Record {
        entries: vec![unresolved(
            source.clone(),
            Some(OperationPath::Sftp(remote(b"/to/file"))),
            Some(root.path().join("missing-stage").into()),
        )],
    };
    inspect_sftp(&mut record, &[], &AtomicBool::new(true)).await;
    assert_eq!(record.entries[0].detail, "Publication reply lost");
    inspect_sftp(&mut record, &[], &AtomicBool::new(false)).await;
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::OutcomeUnknown);
    let inspection = entry.inspection.as_ref().unwrap();
    assert_eq!(inspection.stage, Some(PathState::Absent));
    assert_eq!(inspection.source, PathState::Present("file", Some(3)));
    assert_eq!(inspection.destination, Some(PathState::AccessUnavailable));
    assert_eq!(fs::read(source).unwrap(), b"abc");
}

#[test]
fn report_storage_refuses_a_non_directory_recovery_path() {
    let root = tempfile::tempdir().unwrap();
    let report_path = root.path().join("recovery");
    fs::write(&report_path, b"keep").unwrap();
    assert!(write_exit_report(&root.path().join("config.toml"), &[]).is_err());
    assert_eq!(fs::read(report_path).unwrap(), b"keep");
}

#[tokio::test]
async fn native_rename_inspection_without_trusted_access_keeps_ack_and_both_paths() {
    let source = OperationPath::Sftp(remote(b"/from/name-\xff"));
    let destination = OperationPath::Sftp(remote(b"/to/name-\xff"));
    let entry = EntryResult {
        source: source.clone(),
        destination: Some(destination.clone()),
        kind: EntryKind::File,
        outcome: Outcome::OutcomeUnknown,
        destination_committed: false,
        created_directory: false,
        retry_directory: None,
        inspection: None,
        bytes: 0,
        checksum_verified: false,
        detail: "SFTP rename acknowledged but result not verified".into(),
        recovery: Some(Recovery::Sftp(Box::new(SftpRecovery {
            receipt: Default::default(),
            stage: None,
            phase: SftpRecoveryPhase::NativeRename,
            last_acknowledged: Some(SftpRecoveryPhase::NativeRename),
            writer: SftpWriterState::Absent,
            acknowledged_bytes: 0,
        }))),
        trash: None,
    };
    let mut record = Record {
        entries: vec![entry],
    };
    inspect_sftp(&mut record, &[], &AtomicBool::new(false)).await;

    let entry = &record.entries[0];
    assert!(record.unresolved() && record.reconcilable());
    assert_eq!(entry.source, source);
    assert_eq!(entry.destination, Some(destination));
    let inspection = entry.inspection.as_ref().unwrap();
    assert_eq!(inspection.source, PathState::AccessUnavailable);
    assert_eq!(inspection.destination, Some(PathState::AccessUnavailable));
    assert_eq!(inspection.stage, None);
    let report = evidence_text(entry);
    assert!(report.contains("Phase: NativeRename"));
    assert!(report.contains("Last acknowledged: NativeRename"));
    assert!(report.contains("/from/name-%FF") && report.contains("/to/name-%FF"));
    assert!(!report.contains("  Stage:"));
}

#[tokio::test]
async fn trusted_remote_inspection_reports_each_path_without_resolving_publication() {
    use crate::{ssh::test_sftp, workers::Pool};

    let (session, peer) = test_sftp::connect(RecoveryPeer).await;
    let endpoint = session.direct_endpoint().unwrap();
    let identity = session.filesystem_identity();
    let remote = |path: &[u8]| {
        OperationPath::Sftp(SftpPath::new(endpoint.clone(), identity.clone(), path).unwrap())
    };
    let mut entry = unresolved(
        PathBuf::new(),
        Some(remote(b"/to/name-\xff")),
        Some(remote(b"/to/.tfm-stage-\xff")),
    );
    entry.source = remote(b"/from/name-\xff");
    let mut record = Record {
        entries: vec![entry],
    };
    let mut pool = Pool::new(Default::default()).unwrap();
    pool.install_ssh(0, session);
    let leases = pool.operation_leases();
    assert_eq!(leases.len(), 1);
    inspect_sftp(&mut record, &leases, &AtomicBool::new(false)).await;
    assert_read_only_observations(&record);

    record.entries[0].outcome = Outcome::Failed;
    inspect_sftp(&mut record, &leases, &AtomicBool::new(false)).await;
    assert_eq!(record.entries[0].outcome, Outcome::Failed);
    assert!(record.reconcilable() && !record.unresolved());

    let entry = &mut record.entries[0];
    entry.outcome = Outcome::OutcomeUnknown;
    entry.source = remote(b"/from/unresponsive");
    inspect_sftp(&mut record, &leases, &AtomicBool::new(false)).await;
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::OutcomeUnknown);
    let observation = entry.inspection.as_deref().unwrap();
    assert_eq!(observation.source, PathState::TimedOut);
    assert_eq!(
        observation.stage,
        Some(PathState::Failed(io::ErrorKind::PermissionDenied))
    );

    drop(leases);
    tokio::task::spawn_blocking(move || pool.shutdown_ssh().unwrap())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), peer)
        .await
        .unwrap()
        .unwrap();
}

fn assert_read_only_observations(record: &Record) {
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::OutcomeUnknown);
    let inspection = entry.inspection.as_ref().unwrap();
    assert_eq!(
        inspection.stage,
        Some(PathState::Failed(io::ErrorKind::PermissionDenied))
    );
    assert_eq!(inspection.source, PathState::Absent);
    assert_eq!(
        inspection.destination,
        Some(PathState::Present("file", Some(3)))
    );
    let Some(Recovery::Sftp(evidence)) = &entry.recovery else {
        panic!("inspection lost the recovery receipt");
    };
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::StageVerified)
    );
    assert_eq!(evidence.acknowledged_bytes, 3);
}

#[derive(Clone)]
struct RecoveryPeer;

impl russh_sftp::server::Handler for RecoveryPeer {
    type Error = russh_sftp::server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("recovery inspection should send only LSTAT");
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: russh_sftp::protocol::SftpString,
    ) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
        use russh_sftp::protocol::{Attrs, FileAttributes, StatusCode};

        match path.as_bytes() {
            b"/to/.tfm-stage-\xff" => Err(StatusCode::PermissionDenied.into()),
            b"/from/name-\xff" => Err(StatusCode::NoSuchFile.into()),
            b"/from/unresponsive" => std::future::pending().await,
            b"/to/name-\xff" => Ok(Attrs {
                id,
                attrs: FileAttributes {
                    permissions: Some(0o100644),
                    size: Some(3),
                    ..Default::default()
                },
            }),
            path => panic!("unexpected inspection of {path:?}"),
        }
    }
}

#[test]
fn exit_report_records_exact_deletion_uncertainty_and_omits_unrelated_jobs() {
    use crate::operations::{JobState, Operation, Plan};

    let root = tempfile::tempdir().unwrap();
    let child = OperationPath::Sftp(remote(b"/selected/tree/link-\xff"));
    let mut unknown = unresolved(PathBuf::new(), None, None);
    unknown.source = child;
    unknown.kind = EntryKind::Link;
    unknown.bytes = 0;
    unknown.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
        receipt: Default::default(),
        stage: None,
        phase: SftpRecoveryPhase::PermanentDeletion,
        last_acknowledged: None,
        writer: SftpWriterState::Absent,
        acknowledged_bytes: 0,
    })));
    let mut plan = Plan::mkdir(root.path().join("unused"));
    plan.operation = Operation::Delete;
    let history = [
        report_job(&plan, 1, JobState::Queued, None),
        report_job(
            &plan,
            2,
            JobState::Completed,
            Some(Record::default().into()),
        ),
        report_job(
            &plan,
            3,
            JobState::Unknown,
            Some(
                Record {
                    entries: vec![unknown],
                }
                .into(),
            ),
        ),
    ];

    let path = write_exit_report(
        &root.path().join("config.toml"),
        &exit_report_jobs(&history),
    )
    .unwrap();
    let report = fs::read_to_string(path).unwrap();

    assert!(report.contains("Job 3 (Delete)"));
    assert!(report.contains("/selected/tree/link-%FF"));
    assert!(report.contains("Phase: PermanentDeletion"));
    assert!(!report.contains("Job 1") && !report.contains("Job 2"));
    assert!(!report.contains("  Stage:"));
}

#[tokio::test]
async fn uncertain_trash_receipt_records_both_recovery_paths_and_retains_unknown() {
    let mut entry = unresolved(
        PathBuf::new(),
        Some(OperationPath::Sftp(remote(b"/trash/files/tfm-12"))),
        Some(OperationPath::Sftp(remote(b"/trash/info/tfm-12.trashinfo"))),
    );
    entry.source = OperationPath::Sftp(remote(b"/selected/link-\xff"));
    let Some(Recovery::Sftp(evidence)) = entry.recovery.as_mut() else {
        panic!("test receipt requires SFTP evidence");
    };
    evidence.phase = SftpRecoveryPhase::TrashRename;
    evidence.last_acknowledged = Some(SftpRecoveryPhase::TrashMetadata);
    let mut record = Record {
        entries: vec![entry],
    };

    inspect_sftp(&mut record, &[], &AtomicBool::new(false)).await;

    let entry = &record.entries[0];
    let report = evidence_text(entry);
    assert!(record.unresolved());
    assert_eq!(
        entry.inspection.as_ref().unwrap().stage,
        Some(PathState::AccessUnavailable)
    );
    assert!(report.contains("Source: sftp://fixture@host:22/selected/link-%FF"));
    assert!(report.contains("Destination: sftp://fixture@host:22/trash/files/tfm-12"));
    assert!(
        report.contains("Recovery metadata: sftp://fixture@host:22/trash/info/tfm-12.trashinfo")
    );
    assert!(report.contains("Phase: TrashRename"));
    assert!(report.contains("Last acknowledged: TrashMetadata"));
}

fn report_job(
    plan: &crate::operations::Plan,
    id: u64,
    state: crate::operations::JobState,
    record: Option<std::sync::Arc<Record>>,
) -> Job {
    Job {
        presentation: None,
        retry_eligible: false,
        id,
        plan: plan.clone(),
        options: Default::default(),
        state,
        record,
        progress: None,
        started: std::time::UNIX_EPOCH,
        finished: None,
        retry_of: None,
    }
}

fn evidence_text(entry: &EntryResult) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    visit_evidence(entry, |label, value| writeln!(text, "  {label}: {value}")).unwrap();
    text
}
