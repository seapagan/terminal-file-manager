use super::*;
use crate::operations::execute::sftp::payload::tests::*;
use std::{rc::Rc, sync::atomic::Ordering};

struct Fixture {
    _root: tempfile::TempDir,
    source: Entry,
    bytes: Vec<u8>,
    wire: Wire,
    result: EntryResult,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("upload");
        let bytes = payload();
        std::fs::write(&path, &bytes).unwrap();
        let source = fs::inspect(&path);
        Self {
            _root: root,
            source,
            result: result(&path, true, EntryKind::File),
            bytes,
            wire: Wire::default(),
        }
    }

    fn stage(&self) -> StageHandle {
        StageHandle::new(regular(self.bytes.len()))
    }

    async fn run(
        &mut self,
        job: &mut Job<impl FnMut(Event) -> Decision>,
        previous: Option<&FileAttributes>,
    ) -> safety::Result<Uploaded> {
        upload_leaf(
            job,
            &mut self.wire,
            &self.source,
            &remote(REMOTE),
            previous,
            &mut self.result,
        )
        .await
    }
}

#[tokio::test]
async fn preclaimed_stage_honours_cancellation_during_retry_check() {
    let mut job = Job::new(false, |_| panic!("stage already claimed"));
    job.batch = Some(StageBatch {
        reserved: vec![remote(STAGE)],
        ..Default::default()
    });
    job.cancel_during_retry_check = true;
    let error = reserve_stage(&mut job, &Wire::default(), &remote(REMOTE))
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Cancelled);
}

#[tokio::test]
async fn cancellation_takes_precedence_over_a_failed_stage_batch() {
    let mut job = Job::new(false, |event| {
        assert!(matches!(event, Event::ReserveStages { count: 2, .. }));
        Decision::ReservationFailed(
            io::ErrorKind::PermissionDenied,
            "stage lookup denied".into(),
        )
    });
    job.batch = Some(StageBatch {
        remaining: 2,
        ..Default::default()
    });
    let wire = Wire::default();
    let destination = remote(REMOTE);
    let error = reserve_stage(&mut job, &wire, &destination)
        .await
        .unwrap_err();
    assert_eq!(error.detail, "stage lookup denied");
    assert_eq!(job.errors, [io::ErrorKind::PermissionDenied]);
    job.cancel.store(true, Ordering::Relaxed);
    let error = reserve_stage(&mut job, &wire, &destination)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Cancelled);
}

#[tokio::test]
async fn failed_single_reservation_does_not_reject_an_independent_stage() {
    let mut job = Job::new(false, |event| match event {
        Event::ReserveDestination(OperationPath::Sftp(path)) if path == remote(STAGE) => {
            Decision::Replace
        }
        Event::ReserveDestination(_) => Decision::ReservationFailed(
            io::ErrorKind::PermissionDenied,
            "single lookup denied".into(),
        ),
        _ => panic!("expected an individual reservation"),
    });
    job.batch = Some(StageBatch {
        remaining: 1,
        ..Default::default()
    });
    let error = claim_stage(
        &mut job,
        &remote(b"/dir/other"),
        remote(b"/dir/.other-stage"),
    )
    .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    let next = reserve_stage(&mut job, &Wire::default(), &remote(REMOTE))
        .await
        .unwrap();
    assert_eq!(next, remote(STAGE));
}

#[tokio::test]
async fn upload_streams_verifies_and_publishes_bounded_chunks() {
    let mut fixture = Fixture::new();
    let stage = fixture.stage();
    let ops = stage.operations.clone();
    fixture.wire.stats.push_back(Ok(stage.attributes.clone()));
    fixture.wire.upload = Some(Ok(stage));
    let mut progress = Vec::new();
    let route = (
        fixture.result.source.clone(),
        fixture.result.destination.clone().unwrap(),
    );
    let mut job = Job::new(true, |event| {
        match event {
            Event::ReserveDestination(path) => assert_eq!(path, OperationPath::Sftp(remote(STAGE))),
            event => record_progress(event, &route, &mut progress),
        }
        Decision::Replace
    });
    let actual = fixture.run(&mut job, None).await.unwrap();
    let size = fixture.bytes.len() as u64;
    assert_eq!(actual.attributes.size, Some(size));
    assert_eq!(fixture.wire.uploaded, fixture.bytes);
    assert_eq!(*ops.borrow(), ["publish", "discard"]);
    assert_upload_options(&fixture);
    assert!(fixture.result.recovery.is_none());
    super::super::tests::assert_transfer_progress(&progress, size);
}

fn assert_upload_options(fixture: &Fixture) {
    let options = fixture.wire.options.as_ref().unwrap();
    assert!(options.checksum && fixture.result.checksum_verified);
    assert_eq!(options.mode, fixture.source.mode);
    let accessed = fixture.source.accessed.and_then(sftp_time);
    let modified = fixture.source.modified.and_then(sftp_time);
    assert_eq!(options.times, accessed.zip(modified));
}

#[tokio::test]
async fn upload_replacement_reports_unavailable_metadata_and_modified_access_time() {
    let mut fixture = Fixture::new();
    fixture.source.accessed = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(42));
    fixture.source.mode = None;
    let previous = regular(3);
    let mut stage = fixture.stage();
    stage.previous = Some(previous.clone());
    stage.verification.checksum_verified = false;
    stage.verification.metadata_supported = false;
    stage.publication = Ok(false);
    let ops = stage.operations.clone();
    fixture.wire.stats.push_back(Ok(stage.attributes.clone()));
    fixture.wire.upload = Some(Ok(stage));
    fixture
        .run(&mut Job::new(false, |_| Decision::Replace), Some(&previous))
        .await
        .unwrap();
    assert_eq!(*ops.borrow(), ["replace"]);
    assert!(!fixture.result.checksum_verified);
    assert!(
        fixture
            .result
            .detail
            .contains("permission bits are unavailable")
    );
    assert!(fixture.result.detail.contains("server does not support"));
    assert!(
        fixture
            .result
            .detail
            .contains("did not retain the requested access timestamp")
    );
}

#[tokio::test]
async fn refused_upload_stage_claim_sends_no_mutation() {
    let mut fixture = Fixture::new();
    let error = fixture
        .run(
            &mut Job::new(false, |event| {
                assert!(matches!(event, Event::ReserveDestination(path)
                    if path == OperationPath::Sftp(remote(STAGE))));
                Decision::Skip
            }),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert!(fixture.wire.uploaded.is_empty());
    assert!(fixture.result.recovery.is_none());
}

#[tokio::test]
async fn upload_destination_mismatch_and_cancel_at_verification_discard_stage() {
    for (approves, outcome) in [(false, Outcome::Changed), (true, Outcome::Cancelled)] {
        let mut fixture = Fixture::new();
        let mut stage = fixture.stage();
        stage.approves = approves;
        let ops = stage.operations.clone();
        fixture.wire.upload = Some(Ok(stage));
        let cancel = Rc::new(AtomicBool::new(false));
        let mut job = Job::new(false, |event| {
            if approves
                && matches!(
                    event,
                    Event::Progress {
                        stage: Stage::Verified,
                        ..
                    }
                )
            {
                cancel.store(true, Ordering::Relaxed);
            }
            Decision::Replace
        });
        job.cancel = cancel.clone();
        assert_eq!(
            fixture.run(&mut job, None).await.unwrap_err().outcome,
            outcome
        );
        assert_eq!(*ops.borrow(), ["discard"]);
        assert!(fixture.result.recovery.is_none());
    }
}

#[tokio::test]
async fn upload_late_collision_discards_stage_and_reports_changed() {
    let mut fixture = Fixture::new();
    let mut stage = fixture.stage();
    stage.publication = Err((
        SftpMutation::Failed(io::Error::other("rename refused")),
        true,
    ));
    let ops = stage.operations.clone();
    fixture.wire.upload = Some(Ok(stage));
    fixture.wire.stats.push_back(Ok(regular(3)));
    let error = fixture
        .run(&mut Job::new(false, |_| Decision::Replace), None)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert!(error.detail.contains("destination appeared"));
    assert_eq!(*ops.borrow(), ["publish", "discard"]);
    assert!(fixture.result.recovery.is_none());
}

#[tokio::test]
async fn cleanup_timeout_reaches_worker_without_replacing_publication_rejection() {
    let mut fixture = Fixture::new();
    let mut stage = fixture.stage();
    stage.publication = Err((
        SftpMutation::Failed(io::Error::other("rename refused")),
        true,
    ));
    stage.cleanup = Err(SftpMutation::Failed(io::ErrorKind::TimedOut.into()));
    fixture.wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert!(error.detail.contains("rename refused"));
    assert!(error.detail.contains("stage cleanup"));
    assert_eq!(job.errors, [io::ErrorKind::Other, io::ErrorKind::TimedOut]);
    assert_eq!(
        evidence(&fixture.result).phase,
        SftpRecoveryPhase::StageCleanup
    );
}

#[tokio::test]
async fn upload_keeps_abandoned_stage_after_acknowledged_publication() {
    let mut fixture = Fixture::new();
    let mut stage = fixture.stage();
    stage.cleanup = Err(SftpMutation::Failed(io::ErrorKind::PermissionDenied.into()));
    let ops = stage.operations.clone();
    fixture.wire.stats.push_back(Ok(stage.attributes.clone()));
    fixture.wire.upload = Some(Ok(stage));
    fixture
        .run(&mut Job::new(false, |_| Decision::Replace), None)
        .await
        .unwrap();

    assert!(fixture.result.destination_committed);
    let receipt = evidence(&fixture.result);
    assert_eq!(receipt.stage, Some(OperationPath::Sftp(remote(STAGE))));
    assert_eq!(receipt.acknowledged_bytes, fixture.bytes.len() as u64);
    assert_eq!(receipt.phase, SftpRecoveryPhase::StageCleanup);
    assert_eq!(
        receipt.last_acknowledged,
        Some(SftpRecoveryPhase::Publication)
    );
    assert_eq!(*ops.borrow(), ["publish", "discard"]);
}

#[tokio::test]
async fn upload_lost_publication_retains_verified_stage_without_cleanup() {
    let mut fixture = Fixture::new();
    let mut stage = fixture.stage();
    stage.publication = Err((
        SftpMutation::OutcomeUnknown {
            operation: SftpRequest::Rename,
            error: io::ErrorKind::TimedOut.into(),
        },
        false,
    ));
    let ops = stage.operations.clone();
    fixture.wire.upload = Some(Ok(stage));
    let error = fixture
        .run(&mut Job::new(false, |_| Decision::Replace), None)
        .await
        .unwrap_err();

    assert_eq!(error.outcome, Outcome::OutcomeUnknown);
    assert!(!fixture.result.destination_committed);
    let receipt = evidence(&fixture.result);
    assert_eq!(receipt.stage, Some(OperationPath::Sftp(remote(STAGE))));
    assert_eq!(receipt.acknowledged_bytes, fixture.bytes.len() as u64);
    assert_eq!(receipt.phase, SftpRecoveryPhase::Publication);
    assert_eq!(
        receipt.last_acknowledged,
        Some(SftpRecoveryPhase::StageVerified)
    );
    assert_eq!(*ops.borrow(), ["publish"]);
}

#[tokio::test]
async fn upload_observation_failure_distinguishes_changed_from_unknown_publication() {
    for (observation, outcome) in [
        (Ok(regular(3)), Outcome::CopiedSourceRetained),
        (
            Err(io::ErrorKind::NotFound.into()),
            Outcome::CopiedSourceRetained,
        ),
        (Err(io::ErrorKind::TimedOut.into()), Outcome::OutcomeUnknown),
    ] {
        let mut fixture = Fixture::new();
        let stage = fixture.stage();
        fixture.wire.upload = Some(Ok(stage));
        fixture.wire.stats.push_back(observation);
        let error = fixture
            .run(&mut Job::new(false, |_| Decision::Replace), None)
            .await
            .unwrap_err();
        assert_eq!(error.outcome, outcome);
        if outcome == Outcome::OutcomeUnknown {
            let evidence = evidence(&fixture.result);
            assert_eq!(evidence.stage, None);
            assert_eq!(
                evidence.last_acknowledged,
                Some(SftpRecoveryPhase::Publication)
            );
        } else {
            assert!(fixture.result.recovery.is_none());
        }
        assert_eq!(
            std::fs::read(fixture.source.local_path()).unwrap(),
            fixture.bytes
        );
    }
}

#[tokio::test]
async fn upload_close_and_write_failures_record_exact_acknowledged_state() {
    use crate::ssh::SftpRequestIssue::{Rejected, Unresolved};
    for (error, issue, outcome) in [
        (
            SftpMutation::Failed(io::ErrorKind::PermissionDenied.into()),
            Rejected,
            Outcome::Failed,
        ),
        (
            SftpMutation::OutcomeUnknown {
                operation: SftpRequest::Write,
                error: io::ErrorKind::TimedOut.into(),
            },
            Unresolved,
            Outcome::OutcomeUnknown,
        ),
    ] {
        assert_close_failure_receipt(error, issue, outcome).await;
    }
}

async fn assert_close_failure_receipt(
    error: SftpMutation,
    issue: crate::ssh::SftpRequestIssue,
    outcome: Outcome,
) {
    use crate::ssh::SftpRequestIssue::Unresolved;
    let expected_issues = [
        (SftpRequest::Write, issue),
        (SftpRequest::Close, Unresolved),
    ];
    let mut fixture = Fixture::new();
    fixture.wire.upload = Some(Err(SftpStageFailure {
        stage_removed: false,
        receipt: SftpReceipt {
            last_acknowledged: Some(SftpRequest::Write),
            issues: expected_issues.to_vec(),
            ..Default::default()
        },
        path: STAGE.into(),
        writer: SftpWriterState::CloseUnconfirmed,
        acknowledged_bytes: 14,
        error,
    }));
    let mut reserved = Vec::new();
    let error = fixture
        .run(
            &mut Job::new(false, |event| {
                if let Event::ReserveDestination(path) = event {
                    reserved.push(path);
                }
                Decision::Replace
            }),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(error.outcome, outcome);
    assert_eq!(fixture.result.bytes, 14);
    let evidence = evidence(&fixture.result);
    assert_eq!(evidence.phase, SftpRecoveryPhase::StageClose);
    assert_eq!(evidence.receipt.issues, expected_issues);
    assert_eq!(evidence.writer, SftpWriterState::CloseUnconfirmed);
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::StageWrite)
    );
    assert_eq!(reserved, [OperationPath::Sftp(remote(STAGE))]);
}

#[tokio::test]
async fn upload_cancel_after_a_payload_ack_preserves_acknowledged_bytes() {
    let mut fixture = Fixture::new();
    fixture.wire.upload = Some(Ok(fixture.stage()));
    let cancel = Rc::new(AtomicBool::new(false));
    let mut job = Job::new(false, |event| {
        if matches!(
            event,
            Event::Progress {
                stage: Stage::Transferring,
                ..
            }
        ) {
            cancel.store(true, Ordering::Relaxed);
        }
        Decision::Replace
    });
    job.cancel = cancel.clone();
    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Cancelled);
    assert_eq!(fixture.result.bytes, CHUNK as u64);
    assert_eq!(fixture.wire.uploaded, fixture.bytes[..CHUNK]);
    let recovery = evidence(&fixture.result);
    assert_eq!(recovery.writer, SftpWriterState::Closed);
    assert_eq!(recovery.stage, Some(OperationPath::Sftp(remote(STAGE))));
}

#[tokio::test]
async fn upload_special_and_link_entries_refuse_before_transport() {
    let mut fixture = Fixture::new();
    for (kind, checksum, detail) in [
        (
            EntryKind::Directory,
            false,
            "Unsupported native upload entry",
        ),
        (EntryKind::Link, false, "symlink target could not be read"),
        (EntryKind::Link, true, "SHA-256 verification is unavailable"),
    ] {
        fixture.source.kind = kind;
        let error = fixture
            .run(
                &mut Job::new(checksum, |_| panic!("unexpected event")),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.outcome, Outcome::Failed);
        assert!(error.detail.contains(detail));
        assert!(fixture.wire.options.is_none());
    }
}

#[cfg(unix)]
mod links;

#[cfg(windows)]
#[test]
fn windows_link_targets_require_lossless_utf8() {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt as _};

    let relative = Path::new(r".\..\café");
    assert_eq!(link_bytes(relative).unwrap(), r".\..\café".as_bytes());
    let unpaired_surrogate = OsString::from_wide(&[0xd800]);
    let error = link_bytes(Path::new(&unpaired_surrogate)).unwrap_err();
    assert!(error.detail.contains("no lossless SFTP representation"));
}
