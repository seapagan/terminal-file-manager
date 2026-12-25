use super::*;

async fn failure(session: &Session, streamed: bool, checksum: bool) -> SftpStageFailure {
    let Err(failure) = stage(session, streamed, checksum).await else {
        panic!("stage unexpectedly succeeded");
    };
    failure
}

fn rejected(failure: &SftpStageFailure, kind: io::ErrorKind, writer: SftpWriterState, bytes: u64) {
    assert!(
        matches!(&failure.error, SftpMutation::Failed(error) if error.kind() == kind),
        "unexpected receipt: {failure:?}"
    );
    assert_eq!(failure.writer, writer);
    assert_eq!(failure.acknowledged_bytes, bytes);
}

fn uncertain(
    failure: &SftpStageFailure,
    expected: SftpRequest,
    writer: SftpWriterState,
    bytes: u64,
) {
    assert!(
        matches!(&failure.error, SftpMutation::OutcomeUnknown { operation, .. }
        if *operation == expected),
        "unexpected receipt: {failure:?}"
    );
    assert_eq!(failure.writer, writer);
    assert_eq!(failure.acknowledged_bytes, bytes);
}

#[tokio::test]
async fn invalid_operands_send_no_path_requests() {
    let regular = source_attrs(CONTENT.len() as u64);
    let link = FileAttributes {
        permissions: Some(0o120777),
        ..regular.clone()
    };
    let missing_size = FileAttributes {
        size: None,
        ..regular.clone()
    };
    for (source, destination, expected) in [
        (SOURCE, b"relative".as_slice(), &regular),
        (b"/parent/../source".as_slice(), FINAL, &regular),
        (SOURCE, SOURCE, &regular),
        (SOURCE, FINAL, &link),
        (SOURCE, FINAL, &missing_size),
    ] {
        let (session, state, peer) = start(State::default()).await;
        let Err(failure) = session
            .stage_sftp_copy(
                source,
                expected,
                (destination, b"/parent/.tfm-stage-boundary"),
                options(false),
                true,
                (None, None),
            )
            .await
        else {
            panic!("invalid operands unexpectedly accepted");
        };
        rejected(
            &failure,
            io::ErrorKind::InvalidInput,
            SftpWriterState::Absent,
            0,
        );
        let invalid_path = destination == b"relative" || source == b"/parent/../source";
        if invalid_path {
            assert_eq!(failure.path.as_bytes(), destination);
        }
        {
            let state = state.lock().unwrap();
            assert!(state.stats.is_empty());
            assert_eq!(state.opens, 0);
            assert_eq!(state.subsystems, usize::from(!invalid_path));
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn shared_handle_and_zero_payload_limit_send_no_payload_requests() {
    let fixtures = [
        State {
            fault: Fault::SharedHandle,
            ..Default::default()
        },
        State {
            packet_limit: Some(128),
            stage_handle: &[b'h'; 103],
            ..Default::default()
        },
    ];
    for fixture in fixtures {
        let (session, state, peer) = start(fixture).await;
        let failure = failure(&session, true, false).await;
        rejected(
            &failure,
            io::ErrorKind::InvalidInput,
            SftpWriterState::Closed,
            0,
        );
        {
            let state = state.lock().unwrap();
            assert!(state.reads.is_empty());
            assert_eq!(state.writes, 0);
            assert!(state.copies.is_empty());
            assert_eq!(state.closes.len(), 2);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn streaming_honors_the_negotiated_read_and_write_bounds() {
    for (read_limit, write_limit) in [(2, 3), (3, 2)] {
        let (session, state, peer) = start(State {
            packet_limit: Some(256),
            read_limit,
            write_limit,
            ..Default::default()
        })
        .await;
        let staged = stage(&session, true, false).await.unwrap();
        assert_eq!(staged.attributes().size, Some(CONTENT.len() as u64));
        {
            let state = state.lock().unwrap();
            let requests: Vec<_> = state
                .reads
                .iter()
                .map(|(_, offset, len)| (*offset, *len))
                .collect();
            let expected: Vec<_> = (0..CONTENT.len() as u64)
                .step_by(2)
                .map(|offset| (offset, (CONTENT.len() as u64 - offset).min(2) as u32))
                .collect();
            assert_eq!(requests, expected);
            assert_eq!(state.writes, expected.len());
            assert_eq!(state.bytes, CONTENT);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn empty_overlong_or_rejected_read_never_reaches_the_writer() {
    for (fault, kind) in [
        (Fault::EmptyRead, io::ErrorKind::UnexpectedEof),
        (Fault::OversizedRead, io::ErrorKind::InvalidData),
        (Fault::ReadDenied, io::ErrorKind::PermissionDenied),
    ] {
        let (session, state, peer) = start(State {
            fault,
            ..Default::default()
        })
        .await;
        let failure = failure(&session, true, false).await;
        rejected(&failure, kind, SftpWriterState::Closed, 0);
        {
            let state = state.lock().unwrap();
            assert_eq!(state.reads.len(), 1);
            assert_eq!(state.writes, 0);
            assert!(state.bytes.is_empty());
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn resolved_and_uncertain_payload_failures_keep_exact_writer_evidence() {
    for (fault, operation, retained, sent) in [
        (Fault::WriteDenied, None, false, true),
        (Fault::WriteLost, Some(SftpRequest::Write), true, true),
        (Fault::StageOpenLost, Some(SftpRequest::Open), false, false),
    ] {
        let (session, state, peer) = start(State {
            fault,
            ..Default::default()
        })
        .await;
        let failure = failure(&session, true, false).await;
        let writer = if sent {
            SftpWriterState::Closed
        } else {
            SftpWriterState::CreateUnconfirmed
        };
        if let Some(operation) = operation {
            uncertain(&failure, operation, writer, 0);
        } else {
            rejected(&failure, io::ErrorKind::PermissionDenied, writer, 0);
        }
        {
            let state = state.lock().unwrap();
            assert_stage_receipt(&failure, &state, operation.is_none());
            assert_eq!(state.writes, usize::from(sent));
            assert_eq!(state.closes.len(), 1 + usize::from(sent));
            assert_eq!(state.bytes.as_slice(), if retained { CONTENT } else { &[] });
            if sent {
                assert_eq!(
                    failure.receipt.writes(),
                    [SftpWriteRange {
                        offset: 0,
                        length: CONTENT.len() as u64,
                        issue: Some(if retained {
                            SftpRequestIssue::Unresolved
                        } else {
                            SftpRequestIssue::Rejected
                        }),
                    }]
                );
            }
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn close_fstat_and_metadata_errors_keep_acknowledged_payload_counts() {
    for (fault, operation, writer) in [
        (Fault::SourceCloseDenied, None, SftpWriterState::Closed),
        (
            Fault::StageCloseDenied,
            None,
            SftpWriterState::CloseUnconfirmed,
        ),
        (
            Fault::StageCloseLost,
            Some(SftpRequest::Close),
            SftpWriterState::CloseUnconfirmed,
        ),
        (Fault::StageFstatDenied, None, SftpWriterState::Closed),
        (Fault::MetadataDenied, None, SftpWriterState::Closed),
        (
            Fault::MetadataLost,
            Some(SftpRequest::StageMetadata),
            SftpWriterState::Closed,
        ),
    ] {
        let (session, state, peer) = start(State {
            fault,
            ..Default::default()
        })
        .await;
        let failure = failure(&session, false, false).await;
        let bytes = CONTENT.len() as u64;
        if let Some(operation) = operation {
            uncertain(&failure, operation, writer, bytes);
        } else {
            rejected(&failure, io::ErrorKind::PermissionDenied, writer, bytes);
        }
        {
            let state = state.lock().unwrap();
            assert_stage_receipt(&failure, &state, matches!(fault, Fault::MetadataDenied));
            assert_eq!(state.bytes, CONTENT);
            assert_eq!(state.closes.len(), 2);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn fsync_is_verified_only_after_acknowledgement() {
    for fault in [Fault::None, Fault::SyncDenied, Fault::SyncLost] {
        let (session, state, peer) = start(State {
            fault,
            advertise_sync: true,
            ..Default::default()
        })
        .await;
        let result = stage(&session, false, false).await;
        let bytes = CONTENT.len() as u64;
        match (fault, result) {
            (Fault::None, Ok(staged)) => assert!(staged.verification().file_synced),
            (Fault::SyncDenied, Err(failure)) => rejected(
                &failure,
                io::ErrorKind::PermissionDenied,
                SftpWriterState::Closed,
                bytes,
            ),
            (Fault::SyncLost, Err(failure)) => {
                uncertain(&failure, SftpRequest::Fsync, SftpWriterState::Closed, bytes)
            }
            _ => panic!("unexpected fsync outcome"),
        }
        assert_eq!(state.lock().unwrap().syncs, 1);
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn unverified_readback_or_metadata_refuses_the_closed_stage() {
    for (fault, checksum, kind) in [
        (Fault::StageChanged, false, io::ErrorKind::InvalidInput),
        (Fault::MetadataIgnored, false, io::ErrorKind::InvalidInput),
        (
            Fault::StageLookupDenied,
            false,
            io::ErrorKind::PermissionDenied,
        ),
        (
            Fault::SourceRereadDenied,
            true,
            io::ErrorKind::PermissionDenied,
        ),
        (
            Fault::StageRereadDenied,
            true,
            io::ErrorKind::PermissionDenied,
        ),
    ] {
        let (session, state, peer) = start(State {
            fault,
            ..Default::default()
        })
        .await;
        let failure = failure(&session, false, checksum).await;
        rejected(
            &failure,
            kind,
            SftpWriterState::Closed,
            CONTENT.len() as u64,
        );
        {
            let state = state.lock().unwrap();
            assert_stage_receipt(&failure, &state, checksum);
            if checksum {
                assert_ne!(state.metadata.permissions, Some(0o100640));
            }
            assert_eq!(state.bytes, CONTENT);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn guard_and_source_observation_failures_stop_at_their_boundaries() {
    for (path, occurrence, checksum, opens, copied) in [
        (b"/parent".as_slice(), 1, false, 0, false),
        (FINAL, 1, false, 0, false),
        (b"/parent".as_slice(), 3, false, 0, false),
        (SOURCE, 1, false, 0, false),
        (b"/parent".as_slice(), 4, false, 1, false),
        (b"/parent".as_slice(), 5, false, 2, true),
        (SOURCE, 2, false, 2, true),
        (b"/parent".as_slice(), 6, true, 2, true),
        (SOURCE, 4, true, 2, true),
        (b"/parent".as_slice(), 6, false, 2, true),
    ] {
        check_stat_failure(path, occurrence, checksum, opens, copied).await;
    }
}

async fn check_stat_failure(
    path: &'static [u8],
    occurrence: usize,
    checksum: bool,
    opens: usize,
    copied: bool,
) {
    let fixture = State {
        stat_fault: Some((path, occurrence)),
        ..Default::default()
    };
    let (session, state, peer) = start(fixture).await;
    let failure = failure(&session, false, checksum).await;
    let writer = if copied {
        SftpWriterState::Closed
    } else {
        SftpWriterState::Absent
    };
    let bytes = if copied { CONTENT.len() as u64 } else { 0 };
    rejected(&failure, io::ErrorKind::PermissionDenied, writer, bytes);
    {
        let state = state.lock().unwrap();
        assert_eq!(state.opens, opens);
        assert_eq!(state.copies.len(), usize::from(copied));
        assert_eq!(state.stats.last().unwrap().as_bytes(), path);
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn initialization_limits_and_source_open_rejection_leave_no_stage() {
    for (fault, opens) in [
        (Fault::InitDenied, 0),
        (Fault::LimitsDenied, 0),
        (Fault::SourceOpenDenied, 1),
        (Fault::SourceFstatDenied, 1),
        (Fault::StageOpenDenied, 2),
    ] {
        let (session, state, peer) = start(State {
            fault,
            ..Default::default()
        })
        .await;
        let failure = failure(&session, false, false).await;
        assert!(
            matches!(failure.error, SftpMutation::Failed(_)),
            "{failure:?}"
        );
        assert_eq!(failure.writer, SftpWriterState::Absent);
        assert_eq!(failure.acknowledged_bytes, 0);
        {
            let state = state.lock().unwrap();
            assert_eq!(state.opens, opens);
            assert!(state.stage.is_none());
            assert!(state.copies.is_empty());
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn cancellation_at_wire_boundaries_stops_further_mutations() {
    let size = CONTENT.len() as u64;
    for (boundary, streamed, writer, bytes) in [
        (Boundary::Read, true, SftpWriterState::Closed, 0),
        (Boundary::Write, true, SftpWriterState::Closed, size),
        (Boundary::SourceLookup, false, SftpWriterState::Absent, 0),
        (Boundary::SourceFstat, false, SftpWriterState::Absent, 0),
        (Boundary::SourceClose, false, SftpWriterState::Closed, size),
        (Boundary::StageLookup, false, SftpWriterState::Closed, size),
    ] {
        let (cancel, cancelled) = oneshot::channel();
        let fixture = State {
            cancel_after: Some((boundary, cancel)),
            ..Default::default()
        };
        let (session, state, peer) = start(fixture).await;
        let attrs = source_attrs(size);
        let Err(failure) = session
            .stage_sftp_copy(
                SOURCE,
                &attrs,
                (FINAL, &private_sibling(FINAL).unwrap()),
                options(false),
                streamed,
                (Some(cancelled), None),
            )
            .await
        else {
            panic!("cancelled stage unexpectedly succeeded");
        };
        rejected(&failure, io::ErrorKind::Interrupted, writer, bytes);
        {
            let state = state.lock().unwrap();
            assert_eq!(state.copies.len(), usize::from(!streamed && bytes != 0));
            assert_eq!(state.writes, usize::from(boundary == Boundary::Write));
            assert!(state.cancel_after.is_none());
        }
        finish(session, peer).await;
    }
}

#[path = "remaining.rs"]
mod remaining;
