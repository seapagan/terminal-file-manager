use super::*;
use crate::operations::execute::sftp::payload::tests::*;

fn regular_copy() -> (Item, EntryResult, StageHandle, Wire) {
    let expected = regular(29);
    let source = Item::remote(&remote(SAME_SOURCE), expected.clone());
    let mut result = result(Path::new("unused"), true, EntryKind::File);
    result.source = source.path.clone();
    let stage = StageHandle::new(expected);
    (source, result, stage, Wire::default())
}

#[tokio::test]
async fn verified_regular_copy_preserves_the_selected_transport_and_checksum() {
    for streamed in [false, true] {
        let (source, mut result, stage, mut wire) = regular_copy();
        let operations = stage.operations.clone();
        let expected = stage.attributes.clone();
        wire.stats.extend([Ok(expected.clone()), Ok(expected)]);
        wire.upload = Some(Ok(stage));
        let mut job = Job::new(true, |_| Decision::Replace);

        let copy = copy_leaf(
            &mut job,
            &mut wire,
            &source,
            &remote(REMOTE),
            (None, streamed),
            &mut result,
        )
        .await
        .unwrap();

        assert_eq!(wire.remote_streamed, Some(streamed));
        assert!(wire.options.unwrap().checksum);
        assert_eq!(copy.attributes.size, Some(29));
        assert_eq!(result.bytes, 29);
        assert!(result.checksum_verified);
        assert_eq!(*operations.borrow(), ["publish", "discard"]);
        assert!(result.recovery.is_none());
    }
}

#[tokio::test]
async fn source_changed_after_staging_discards_the_stage_before_publication() {
    let (source, mut result, stage, mut wire) = regular_copy();
    let operations = stage.operations.clone();
    wire.stats.push_back(Ok(regular(30)));
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (None, false),
        &mut result,
    )
    .await
    .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(*operations.borrow(), ["discard"]);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn lost_copy_data_reply_is_recorded_as_an_unresolved_stage_write() {
    let (source, mut result, _, mut wire) = regular_copy();
    wire.upload = Some(Err(SftpStageFailure {
        stage_removed: false,
        receipt: SftpReceipt {
            last_acknowledged: Some(SftpRequest::Close),
            issues: vec![(
                SftpRequest::CopyData,
                crate::ssh::SftpRequestIssue::Unresolved,
            )],
            ..Default::default()
        },
        path: STAGE.into(),
        writer: SftpWriterState::Closed,
        acknowledged_bytes: 13,
        error: SftpMutation::OutcomeUnknown {
            operation: SftpRequest::CopyData,
            error: io::ErrorKind::ConnectionReset.into(),
        },
    }));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (None, false),
        &mut result,
    )
    .await
    .unwrap_err();
    assert_eq!(error.outcome, Outcome::OutcomeUnknown);
    assert_eq!(wire.remote_streamed, Some(false));
    let evidence = evidence(&result);
    assert_eq!(evidence.phase, SftpRecoveryPhase::StageWrite);
    assert_eq!(evidence.acknowledged_bytes, 13);
    assert_eq!(evidence.stage, Some(OperationPath::Sftp(remote(STAGE))));
}

#[tokio::test]
async fn remote_link_copy_uses_exact_target_without_invoking_file_copy() {
    let target = b"./missing-\xff".as_slice();
    let mut expected = regular(target.len());
    expected.permissions = Some(0o120777);
    let mut source = Item::remote(&remote(SAME_SOURCE), expected.clone());
    source.link_target = Some(target.into());
    let mut result = result(Path::new("unused"), true, EntryKind::Link);
    result.source = source.path.clone();
    let mut wire = Wire::default();
    wire.stats
        .extend([Ok(expected.clone()), Ok(expected.clone())]);
    wire.links.extend([Ok(target.into()), Ok(target.into())]);
    let mut stage = StageHandle::new(expected);
    stage.publication = Ok(false);
    let operations = stage.operations.clone();
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);

    let copy = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (None, false),
        &mut result,
    )
    .await
    .unwrap();

    assert_eq!(copy.link_target.as_ref().unwrap().as_bytes(), target);
    assert_eq!(wire.link_uploaded.as_deref(), Some(target));
    assert_eq!(wire.remote_streamed, None);
    assert_eq!(result.bytes, 0);
    assert_eq!(*operations.borrow(), ["create", "publish"]);
}

async fn run_copy(
    job: &mut Job<impl FnMut(Event) -> Decision>,
    wire: &mut Wire,
    source: &Item,
    result: &mut EntryResult,
) -> safety::Result<Uploaded> {
    copy_leaf(job, wire, source, &remote(REMOTE), (None, false), result).await
}

#[tokio::test]
async fn non_remote_or_unsupported_sources_do_not_open_a_stage() {
    let (source, _, _, _) = regular_copy();
    let local = Item::local(Path::new("unused"), source.entry);
    let mut directory = regular(0);
    directory.permissions = Some(0o40755);
    let mut link = regular(0);
    link.permissions = Some(0o120777);
    for (source, message) in [
        (local, "requires an SFTP source"),
        (
            Item::remote(&remote(SAME_SOURCE), directory),
            "Unsupported SFTP copy entry",
        ),
        (
            Item::remote(&remote(SAME_SOURCE), link),
            "Unsupported SFTP copy entry",
        ),
    ] {
        let (_, mut result, _, mut wire) = regular_copy();
        let mut job = Job::new(false, |_| panic!("unexpected stage event"));
        let error = run_copy(&mut job, &mut wire, &source, &mut result)
            .await
            .unwrap_err();
        assert_eq!(error.outcome, Outcome::Failed);
        assert!(error.detail.contains(message));
        assert!(wire.remote_streamed.is_none());
        assert!(wire.link_uploaded.is_none());
        assert!(result.recovery.is_none());
    }
}

#[tokio::test]
async fn unsupported_metadata_is_reported_after_approved_empty_replacement() {
    let expected = regular(0);
    let source = Item::remote(&remote(SAME_SOURCE), expected.clone());
    let (_, mut result, _, mut wire) = regular_copy();
    let mut stage = StageHandle::new(expected.clone());
    let previous = regular(9);
    stage.previous = Some(previous.clone());
    stage.verification.metadata_supported = false;
    stage.verification.checksum_verified = false;
    stage.publication = Ok(false);
    let operations = stage.operations.clone();
    wire.stats.extend([Ok(expected.clone()), Ok(expected)]);
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);

    let actual = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (Some(&previous), true),
        &mut result,
    )
    .await
    .unwrap();
    assert_eq!(actual.attributes.size, Some(0));
    assert_eq!(*operations.borrow(), ["replace"]);
    assert!(
        result
            .detail
            .contains("does not support the requested file metadata")
    );
    assert_eq!(result.bytes, 0);
    assert!(!result.checksum_verified);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn changed_destination_evidence_discards_stage_without_publication() {
    let (source, mut result, mut stage, mut wire) = regular_copy();
    stage.previous = Some(regular(9));
    stage.approves = false;
    let operations = stage.operations.clone();
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (Some(&regular(9)), false),
        &mut result,
    )
    .await
    .unwrap_err();

    assert_eq!(error.outcome, Outcome::Changed);
    assert!(error.detail.contains("destination changed since approval"));
    assert_eq!(wire.parent_checks, 0);
    assert_eq!(*operations.borrow(), ["discard"]);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn cancellation_before_staging_sends_no_request() {
    use std::sync::atomic::Ordering;

    let (source, mut result, _, mut wire) = regular_copy();
    let mut job = Job::new(false, |_| panic!("unexpected stage event"));
    job.cancel.store(true, Ordering::Relaxed);
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Cancelled);
    assert!(wire.remote_streamed.is_none());
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn cancellation_after_stage_verification_cleans_the_owned_stage() {
    use std::{rc::Rc, sync::atomic::Ordering};

    let (source, mut result, stage, mut wire) = regular_copy();
    let operations = stage.operations.clone();
    wire.upload = Some(Ok(stage));
    let cancel = Rc::new(AtomicBool::new(false));
    let mut job = Job::new(false, |event| {
        if matches!(
            event,
            Event::Progress {
                stage: Stage::Verified,
                ..
            }
        ) {
            cancel.store(true, Ordering::Relaxed);
        }
        Decision::Replace
    });
    job.cancel = cancel.clone();
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Cancelled);
    assert_eq!(*operations.borrow(), ["discard"]);
    assert_eq!(wire.parent_checks, 0);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn changed_source_parent_blocks_publication_and_cleanup_loses_acknowledgement() {
    let (source, mut result, mut stage, mut wire) = regular_copy();
    stage.cleanup = Err(SftpMutation::OutcomeUnknown {
        operation: SftpRequest::StageRemove,
        error: io::ErrorKind::ConnectionReset.into(),
    });
    let operations = stage.operations.clone();
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    wire.parent_error = Some(io::ErrorKind::InvalidData);
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();

    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(job.errors, [io::ErrorKind::ConnectionReset]);
    assert_eq!(wire.parent_checks, 1);
    assert_eq!(*operations.borrow(), ["discard"]);
    let evidence = evidence(&result);
    assert_eq!(evidence.phase, SftpRecoveryPhase::StageCleanup);
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::StageVerified)
    );
    assert_eq!(evidence.stage, Some(OperationPath::Sftp(remote(STAGE))));
}

#[tokio::test]
async fn missing_source_after_staging_discards_without_publishing() {
    let (source, mut result, stage, mut wire) = regular_copy();
    let operations = stage.operations.clone();
    wire.stats.push_back(Err(io::ErrorKind::NotFound.into()));
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert!(job.errors.is_empty());
    assert_eq!(*operations.borrow(), ["discard"]);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn unobservable_source_after_staging_stops_publication() {
    let (source, mut result, stage, mut wire) = regular_copy();
    let operations = stage.operations.clone();
    wire.stats
        .push_back(Err(io::ErrorKind::ConnectionReset.into()));
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);

    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert_eq!(job.errors, [io::ErrorKind::ConnectionReset]);
    assert_eq!(*operations.borrow(), ["discard"]);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn retargeted_or_unobservable_source_link_stops_publication_and_cleans_the_stage() {
    for (observation, outcome, remote_errors) in [
        (
            Err(io::ErrorKind::NotFound.into()),
            Outcome::Changed,
            [].as_slice(),
        ),
        (
            Ok(b"./new".as_slice().into()),
            Outcome::Changed,
            [].as_slice(),
        ),
        (
            Err(io::ErrorKind::PermissionDenied.into()),
            Outcome::Failed,
            [io::ErrorKind::PermissionDenied].as_slice(),
        ),
    ] {
        let target = b"./old".as_slice();
        let mut attrs = regular(target.len());
        attrs.permissions = Some(0o120777);
        let mut source = Item::remote(&remote(SAME_SOURCE), attrs.clone());
        source.link_target = Some(target.into());
        let mut result = result(Path::new("unused"), true, EntryKind::Link);
        result.source = source.path.clone();
        let stage = StageHandle::new(attrs.clone());
        let operations = stage.operations.clone();
        let mut wire = Wire::default();
        wire.stats.push_back(Ok(attrs));
        let retargeted = observation.is_ok();
        wire.links.push_back(observation);
        wire.upload = Some(Ok(stage));
        let mut job = Job::new(false, |_| Decision::Replace);

        let error = run_copy(&mut job, &mut wire, &source, &mut result)
            .await
            .unwrap_err();
        assert_eq!(error.outcome, outcome);
        if retargeted {
            assert!(error.detail.contains("source symlink target changed"));
        }
        assert_eq!(job.errors, remote_errors);
        assert_eq!(wire.link_uploaded.as_deref(), Some(target));
        assert_eq!(*operations.borrow(), ["create", "discard"]);
        assert!(result.recovery.is_none());
    }
}

#[tokio::test]
async fn independent_checksum_requested_for_link_refuses_before_staging() {
    let target = b"./missing".as_slice();
    let mut attrs = regular(target.len());
    attrs.permissions = Some(0o120777);
    let mut source = Item::remote(&remote(SAME_SOURCE), attrs);
    source.link_target = Some(target.into());
    let mut result = result(Path::new("unused"), true, EntryKind::Link);
    result.source = source.path.clone();
    let mut wire = Wire::default();
    let mut job = Job::new(true, |_| panic!("unexpected staging event"));

    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert!(error.detail.contains("SHA-256 verification is unavailable"));
    assert!(wire.link_uploaded.is_none());
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn late_copy_collision_cleans_stage_and_requests_fresh_conflict_review() {
    let (source, mut result, mut stage, mut wire) = regular_copy();
    stage.publication = Err((
        SftpMutation::Failed(io::Error::other("rename rejected")),
        true,
    ));
    let operations = stage.operations.clone();
    wire.stats
        .extend([Ok(source.attributes.clone().unwrap()), Ok(regular(41))]);
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();

    assert_eq!(error.outcome, Outcome::Changed);
    assert!(
        error
            .detail
            .contains("destination appeared before publication")
    );
    assert_eq!(*operations.borrow(), ["publish", "discard"]);
    assert_eq!(wire.remote_streamed, Some(false));
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn unobservable_copy_after_publication_acknowledgement_keeps_recovery_evidence() {
    let (source, mut result, mut stage, mut wire) = regular_copy();
    stage.publication = Ok(false);
    let operations = stage.operations.clone();
    wire.stats.extend([
        Ok(source.attributes.clone().unwrap()),
        Err(io::ErrorKind::PermissionDenied.into()),
    ]);
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = run_copy(&mut job, &mut wire, &source, &mut result)
        .await
        .unwrap_err();

    assert_eq!(error.outcome, Outcome::OutcomeUnknown);
    assert_eq!(*operations.borrow(), ["publish"]);
    let evidence = evidence(&result);
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::Publication)
    );
    assert!(evidence.stage.is_none());
    assert_eq!(result.source, source.path);
    assert_eq!(
        result.destination,
        Some(OperationPath::Sftp(remote(REMOTE)))
    );
}

mod publication;
