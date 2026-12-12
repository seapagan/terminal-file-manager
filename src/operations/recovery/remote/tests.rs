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
