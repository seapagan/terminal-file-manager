use super::*;
use std::{ffi::OsStr, os::unix::ffi::OsStrExt, os::unix::fs::symlink};

fn link_fixture(target: &[u8]) -> (Fixture, StageHandle) {
    let mut fixture = Fixture::new();
    let path = fixture.source.local_path().to_owned();
    std::fs::remove_file(&path).unwrap();
    symlink(OsStr::from_bytes(target), &path).unwrap();
    fixture.source = fs::inspect(&path);
    fixture.result = result(&path, true, EntryKind::Link);
    let mut attributes = regular(target.len());
    attributes.permissions = Some(0o120777);
    (fixture, StageHandle::new(attributes))
}

#[tokio::test]
async fn upload_claims_private_link_before_creation_and_verifies_literal_target() {
    for target in [b"./../missing-\xff".as_slice(), b"/missing//absolute"] {
        let (mut fixture, mut stage) = link_fixture(target);
        stage.publication = Ok(false);
        let operations = stage.operations.clone();
        fixture.wire.stats.push_back(Ok(stage.attributes.clone()));
        fixture.wire.links.push_back(Ok(target.into()));
        fixture.wire.upload = Some(Ok(stage));
        let mut job = Job::new(false, |event| {
            if let Event::ReserveDestination(path) = event {
                assert_eq!(path, OperationPath::Sftp(remote(STAGE)));
                assert!(operations.borrow().is_empty());
                operations.borrow_mut().push("claim");
            }
            Decision::Replace
        });

        let uploaded = fixture.run(&mut job, None).await.unwrap();
        assert_eq!(uploaded.attributes.file_type(), FileType::Symlink);
        assert_eq!(uploaded.link_target.unwrap().as_bytes(), target);
        assert_eq!(fixture.wire.link_uploaded.as_deref(), Some(target));
        assert_eq!(*operations.borrow(), ["claim", "create", "publish"]);
        assert!(fixture.source.local_path().is_symlink());
        assert_eq!(fixture.result.bytes, 0);
        assert!(!fixture.result.checksum_verified);
    }
}

#[tokio::test]
async fn refused_link_stage_claim_sends_no_creation() {
    let (mut fixture, _) = link_fixture(b"missing");
    let mut job = Job::new(false, |event| {
        assert!(matches!(event, Event::ReserveDestination(_)));
        Decision::Cancel
    });
    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert!(fixture.wire.link_uploaded.is_none());
    assert!(fixture.result.recovery.is_none());
}

#[tokio::test]
async fn acknowledged_link_publication_requires_exact_final_readlink() {
    for (target, outcome) in [
        (
            Ok(b"foreign".as_slice().into()),
            Outcome::CopiedSourceRetained,
        ),
        (
            Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            Outcome::OutcomeUnknown,
        ),
    ] {
        let (mut fixture, mut stage) = link_fixture(b"missing");
        stage.publication = Ok(false);
        fixture.wire.stats.push_back(Ok(stage.attributes.clone()));
        fixture.wire.links.push_back(target);
        fixture.wire.upload = Some(Ok(stage));
        let mut job = Job::new(false, |_| Decision::Replace);

        let error = fixture.run(&mut job, None).await.unwrap_err();
        assert_eq!(error.outcome, outcome);
        assert!(fixture.source.local_path().is_symlink());
        if outcome == Outcome::OutcomeUnknown {
            let evidence = evidence(&fixture.result);
            assert_eq!(evidence.writer, SftpWriterState::LinkCreated);
            assert_eq!(
                evidence.last_acknowledged,
                Some(SftpRecoveryPhase::Publication)
            );
            assert!(evidence.stage.is_none());
        }
    }
}

#[tokio::test]
async fn lost_link_creation_reply_retains_original_reserved_path() {
    let (mut fixture, _) = link_fixture(b"missing");
    fixture.wire.upload = Some(Err(SftpStageFailure {
        stage_removed: false,
        receipt: Default::default(),
        path: STAGE.into(),
        writer: SftpWriterState::CreateUnconfirmed,
        acknowledged_bytes: 0,
        error: SftpMutation::OutcomeUnknown {
            operation: SftpRequest::Symlink,
            error: io::Error::from(io::ErrorKind::ConnectionReset),
        },
    }));
    let mut claims = 0;
    let mut job = Job::new(false, |event| {
        assert!(matches!(event, Event::ReserveDestination(_)));
        claims += 1;
        Decision::Replace
    });

    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::OutcomeUnknown);
    assert_eq!(claims, 1);
    let evidence = evidence(&fixture.result);
    assert_eq!(evidence.phase, SftpRecoveryPhase::StageCreation);
    assert_eq!(evidence.last_acknowledged, None);
    assert_eq!(evidence.stage, Some(OperationPath::Sftp(remote(STAGE))));
    assert!(fixture.source.local_path().is_symlink());
}

#[tokio::test]
async fn link_changed_during_verification_discards_only_the_private_stage() {
    let (mut fixture, stage) = link_fixture(b"./missing");
    let source = fixture.source.local_path().to_owned();
    let operations = stage.operations.clone();
    fixture.wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |event| {
        if matches!(
            event,
            Event::SftpProgress {
                stage: Stage::Verified,
                ..
            }
        ) {
            std::fs::remove_file(&source).unwrap();
            symlink("./foreign", &source).unwrap();
        }
        Decision::Replace
    });

    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(*operations.borrow(), ["create", "discard"]);
    assert_eq!(std::fs::read_link(&source).unwrap(), Path::new("./foreign"));
    assert!(fixture.result.recovery.is_none());
}

#[tokio::test]
async fn acknowledged_link_creation_with_mismatched_readback_preserves_stage_evidence() {
    let (mut fixture, _) = link_fixture(b"missing");
    fixture.wire.upload = Some(Err(SftpStageFailure {
        stage_removed: false,
        receipt: SftpReceipt {
            write_window: None,
            last_acknowledged: Some(SftpRequest::Symlink),
            issues: Vec::new(),
        },
        path: STAGE.into(),
        writer: SftpWriterState::LinkCreated,
        acknowledged_bytes: 0,
        error: SftpMutation::Failed(io::Error::new(
            io::ErrorKind::InvalidData,
            "SFTP link target did not match the approved bytes",
        )),
    }));
    let error = fixture
        .run(&mut Job::new(false, |_| Decision::Replace), None)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    let evidence = evidence(&fixture.result);
    assert_eq!(evidence.writer, SftpWriterState::LinkCreated);
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::StageCreation)
    );
    assert_eq!(evidence.stage, Some(OperationPath::Sftp(remote(STAGE))));
    assert!(fixture.source.local_path().is_symlink());
}
