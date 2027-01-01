use super::*;

#[tokio::test]
async fn publication_admission_refusal_keeps_a_verified_stage_without_cleanup_or_retry() {
    let (source, mut result, mut stage, mut wire) = regular_copy();
    stage.publication = Err((
        SftpMutation::Failed(io::ErrorKind::ResourceBusy.into()),
        true,
    ));
    let operations = stage.operations.clone();
    wire.stats.push_back(Ok(source.attributes.clone().unwrap()));
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert_eq!(job.errors, [io::ErrorKind::ResourceBusy]);
    assert_eq!(*operations.borrow(), ["publish"]);
    let evidence = evidence(&result);
    assert_eq!(evidence.stage, Some(OperationPath::Sftp(remote(STAGE))));
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::StageVerified)
    );
    assert!(!result.destination_committed);
}

#[tokio::test]
async fn rejected_copy_data_without_a_stage_keeps_the_approved_route() {
    let (source, mut result, _, mut wire) = regular_copy();
    wire.upload = Some(Err(SftpStageFailure {
        stage_removed: false,
        receipt: Default::default(),
        path: REMOTE.into(),
        writer: SftpWriterState::Absent,
        acknowledged_bytes: 0,
        error: SftpMutation::Failed(io::Error::new(
            io::ErrorKind::Unsupported,
            "copy-data unavailable",
        )),
    }));
    let mut job = Job::new(false, |event| {
        assert!(matches!(event, Event::ReserveDestination(_)));
        Decision::Replace
    });
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert_eq!(job.errors, [io::ErrorKind::Unsupported]);
    assert_eq!(wire.remote_streamed, Some(false));
    assert_eq!(result.bytes, 0);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn failed_copy_retains_the_exact_reserved_stage() {
    let (source, mut result, _, mut wire) = regular_copy();
    wire.upload = Some(Err(SftpStageFailure {
        stage_removed: false,
        receipt: SftpReceipt {
            last_acknowledged: Some(SftpRequest::Close),
            issues: vec![(
                SftpRequest::CopyData,
                crate::ssh::SftpRequestIssue::Rejected,
            )],
            ..Default::default()
        },
        path: STAGE.into(),
        writer: SftpWriterState::Closed,
        acknowledged_bytes: 13,
        error: SftpMutation::Failed(io::Error::other("server rejected copy-data")),
    }));
    let mut job = Job::new(false, |event| {
        let Event::ReserveDestination(path) = event else {
            panic!("unexpected progress after failed stage");
        };
        assert_eq!(path, OperationPath::Sftp(remote(STAGE)));
        Decision::Replace
    });
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert_eq!(result.bytes, 13);
    let receipt = evidence(&result);
    assert_eq!(receipt.stage, Some(OperationPath::Sftp(remote(STAGE))));
    assert_eq!(
        receipt.last_acknowledged,
        Some(SftpRecoveryPhase::StageClose)
    );
}

#[tokio::test]
async fn missing_source_timestamps_are_not_invented() {
    let mut attrs = regular(29);
    attrs.mtime = None;
    attrs.atime = None;
    let source = Item::remote(&remote(SAME_SOURCE), attrs.clone());
    let (_, mut result, _, mut wire) = regular_copy();
    wire.stats.extend([Ok(attrs.clone()), Ok(attrs.clone())]);
    let mut stage = StageHandle::new(attrs);
    stage.verification.checksum_verified = false;
    stage.publication = Ok(false);
    let operations = stage.operations.clone();
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let uploaded = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap();
    assert_eq!(wire.options.unwrap().times, None);
    assert_eq!(uploaded.attributes.mtime, None);
    assert_eq!(*operations.borrow(), ["publish"]);
    assert!(result.detail.contains("Source timestamps are unavailable"));
}

#[tokio::test]
async fn rejected_publication_does_not_repeat_when_collision_is_absent_or_inconclusive() {
    for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
        let (source, mut result, mut stage, mut wire) = regular_copy();
        stage.publication = Err((
            SftpMutation::Failed(io::Error::other("rename rejected")),
            true,
        ));
        let operations = stage.operations.clone();
        wire.stats
            .extend([Ok(source.attributes.clone().unwrap()), Err(kind.into())]);
        wire.upload = Some(Ok(stage));
        let mut job = Job::new(false, |_| Decision::Replace);

        let error = run_copy(&mut job, &mut wire, &source, &mut result)
            .await
            .unwrap_err();
        assert_eq!(error.outcome, Outcome::Failed);
        assert_eq!(error.detail, "rename rejected");
        let mut kinds = vec![io::ErrorKind::Other];
        if kind == io::ErrorKind::PermissionDenied {
            kinds.push(kind);
        }
        assert_eq!(job.errors, kinds);
        assert_eq!(*operations.borrow(), ["publish", "discard"]);
        assert!(result.recovery.is_none());
    }
}

#[tokio::test]
async fn rejected_publication_keeps_both_causes_if_stage_cleanup_loses_its_reply() {
    let (source, mut result, mut stage, mut wire) = regular_copy();
    stage.publication = Err((
        SftpMutation::Failed(io::Error::other("rename rejected")),
        true,
    ));
    stage.cleanup = Err(SftpMutation::OutcomeUnknown {
        operation: SftpRequest::StageRemove,
        error: io::ErrorKind::ConnectionReset.into(),
    });
    let operations = stage.operations.clone();
    wire.stats.push_back(Ok(source.attributes.clone().unwrap()));
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();

    assert_eq!(error.outcome, Outcome::Failed);
    assert!(error.detail.contains("rename rejected"));
    assert!(error.detail.contains("stage cleanup unverified"));
    assert_eq!(*operations.borrow(), ["publish", "discard"]);
    let receipt = evidence(&result);
    assert_eq!(receipt.phase, SftpRecoveryPhase::StageCleanup);
    assert_eq!(
        receipt.last_acknowledged,
        Some(SftpRecoveryPhase::StageVerified)
    );
    assert_eq!(receipt.stage, Some(OperationPath::Sftp(remote(STAGE))));
}

#[tokio::test]
async fn refused_copy_stage_claim_sends_no_mutation() {
    let (source, mut result, _, mut wire) = regular_copy();
    let mut job = Job::new(false, |event| {
        assert!(matches!(event, Event::ReserveDestination(path)
            if path == OperationPath::Sftp(remote(STAGE))));
        Decision::Skip
    });
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();

    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(wire.remote_streamed, None);
    assert_eq!(wire.parent_checks, 0);
    assert!(result.recovery.is_none());
}
