use super::*;
use crate::{
    fs::EntryKind,
    operations::Record,
    ssh::{
        Authentication, FilesystemIdentity, SftpMutation, SftpPublicationFailure, SftpStageFailure,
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
    SftpStageFailure {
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

#[test]
fn publication_evidence_requires_matching_operands_and_an_uncertain_reply() {
    use SftpRecoveryPhase::{Publication, StageVerified};

    let target = remote(b"/target/file");
    let mut failure = SftpPublicationFailure {
        stage: b"/target/.tfm-stage-\xff".as_slice().into(),
        destination: b"/other/file".as_slice().into(),
        verified_bytes: 29,
        error: SftpMutation::OutcomeUnknown {
            operation: "rename",
            error: io::Error::new(io::ErrorKind::BrokenPipe, "fixture lost reply"),
        },
    };
    assert!(SftpRecovery::from_publication_failure(&target, &failure).is_err());
    failure.destination = target.as_bytes().into();
    let receipt = SftpRecovery::from_publication_failure(&target, &failure)
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.stage,
        Some(OperationPath::Sftp(remote(failure.stage.as_bytes())))
    );
    assert_eq!(
        (receipt.phase, receipt.last_acknowledged),
        (Publication, Some(StageVerified))
    );
    assert_eq!(
        (receipt.writer, receipt.acknowledged_bytes),
        (SftpWriterState::Closed, 29)
    );
    failure.stage = target.as_bytes().into();
    assert!(SftpRecovery::from_publication_failure(&target, &failure).is_err());
    failure.error =
        SftpMutation::Failed(io::Error::new(io::ErrorKind::PermissionDenied, "rejected"));
    assert!(
        SftpRecovery::from_publication_failure(&target, &failure)
            .unwrap()
            .is_none()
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
        bytes: 3,
        checksum_verified: false,
        detail: "Publication reply lost".into(),
        recovery: Some(Recovery::Sftp(Box::new(SftpRecovery {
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
    assert!(entry.detail.contains("Stage absent when inspected"));
    assert!(entry.detail.contains("Source present"));
    assert!(entry.detail.contains("3 bytes"));
    assert!(
        entry
            .detail
            .contains("Destination trusted access unavailable")
    );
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
        bytes: 0,
        checksum_verified: false,
        detail: "SFTP rename acknowledged but result not verified".into(),
        recovery: Some(Recovery::Sftp(Box::new(SftpRecovery {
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
    assert!(entry.detail.contains("Stage not recorded. Source trusted access unavailable. Destination trusted access unavailable."));
    let mut report = String::new();
    render_entry(&mut report, entry);
    assert!(report.contains("Phase: NativeRename; last acknowledged: Some(NativeRename)"));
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

    let entry = &mut record.entries[0];
    entry.source = remote(b"/from/unresponsive");
    inspect_sftp(&mut record, &leases, &AtomicBool::new(false)).await;
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::OutcomeUnknown);
    assert!(
        entry
            .detail
            .ends_with("SFTP recovery inspection timed out. Outcome remains unknown.")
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
    assert!(entry.detail.contains("Stage could not be inspected"));
    assert!(entry.detail.contains("Source absent when inspected"));
    assert!(
        entry
            .detail
            .contains("Destination present (File, size Some(3))")
    );
    assert!(entry.detail.contains("Outcome remains unknown"));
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
        stage: None,
        phase: SftpRecoveryPhase::PermanentDeletion,
        last_acknowledged: None,
        writer: SftpWriterState::Absent,
        acknowledged_bytes: 0,
    })));
    let mut plan = Plan::mkdir(root.path().join("unused"));
    plan.operation = Operation::Delete;
    let job = |id, state, record| Job {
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
    };
    let history = [
        job(1, JobState::Queued, None),
        job(2, JobState::Completed, Some(Record::default())),
        job(
            3,
            JobState::Unknown,
            Some(Record {
                entries: vec![unknown],
            }),
        ),
    ];

    let path = write_exit_report(&root.path().join("config.toml"), &history).unwrap();
    let report = fs::read_to_string(path).unwrap();

    assert!(report.contains("Job 3 (Delete)"));
    assert!(report.contains("/selected/tree/link-%FF"));
    assert!(report.contains("Phase: PermanentDeletion; last acknowledged: None"));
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
    let mut report = String::new();
    render_entry(&mut report, entry);
    assert!(record.unresolved());
    assert!(
        entry
            .detail
            .contains("Recovery metadata trusted access unavailable")
    );
    assert!(report.contains("Source: sftp://fixture@host:22/selected/link-%FF"));
    assert!(report.contains("Destination: sftp://fixture@host:22/trash/files/tfm-12"));
    assert!(
        report.contains("Recovery metadata: sftp://fixture@host:22/trash/info/tfm-12.trashinfo")
    );
    assert!(report.contains("Phase: TrashRename; last acknowledged: Some(TrashMetadata)"));
}
