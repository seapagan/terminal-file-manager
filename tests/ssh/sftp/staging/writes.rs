use super::*;

#[tokio::test]
async fn distinguishes_rejected_writes_and_failed_close_from_success() {
    for (failure, kind) in [
        (None, None),
        (Some(Failure::Write), Some(ErrorKind::PermissionDenied)),
        (Some(Failure::Close), Some(ErrorKind::Other)),
        (Some(Failure::BadSize), Some(ErrorKind::InvalidInput)),
    ] {
        let (peer, state, _events) = start([failure]).await;
        let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let source = vec![7; 34 * 1024];
        match (session.stage_sftp(STAGE, &source, None).await, kind) {
            (Ok(_), None) => assert_eq!(state.lock().unwrap().writes, source),
            (Err(SftpMutation::Failed(error)), Some(kind)) => assert_eq!(error.kind(), kind),
            _ => panic!("wrong SFTP staging outcome"),
        }
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn staging_writes_fit_payload_and_packet_limits_and_close_the_handle() {
    for (limits, size, chunks) in [
        (
            Failure::WriteLimits {
                packet: 1024,
                payload: 7,
            },
            16,
            [7, 7, 2],
        ),
        (
            Failure::WriteLimits {
                packet: 96,
                payload: 100,
            },
            123,
            [58, 58, 7],
        ),
        (Failure::NoLimits, 32_771, [16_384, 16_384, 3]),
    ] {
        let (peer, state, _events) = start([Some(limits)]).await;
        let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let source: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
        ssh.stage_sftp(STAGE, &source, None)
            .await
            .expect("staging must fit the negotiated limits");
        {
            let state = state.lock().unwrap();
            assert_eq!(state.chunks, chunks);
            assert_eq!(state.writes, source);
            assert!(state.closed);
        }
        ssh.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn staging_closes_the_handle_when_the_packet_fits_no_write_payload() {
    for reject_close in [false, true] {
        let (peer, state, _events) = start([Some(Failure::NoWritePayload { reject_close })]).await;
        let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let error = ssh.stage_sftp(STAGE, b"x", None).await.err().unwrap();
        assert!(
            matches!(&error, SftpMutation::Failed(reason) if reason.to_string().contains("no room for write data")),
            "{error:?}"
        );
        {
            let state = state.lock().unwrap();
            assert!(state.chunks.is_empty());
            assert_eq!(state.write_requests, 0);
            assert_eq!(state.close_requests, 1);
            assert_eq!(state.remove_requests, 0);
            assert_eq!(state.closed, !reject_close);
        }
        ssh.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn rejected_write_closes_the_handle_and_preserves_the_write_error() {
    for (failure, closed) in [
        (Failure::Write, true),
        (Failure::WriteAndRejectClose, false),
    ] {
        let (peer, state, _events) = start([Some(failure)]).await;
        let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let result = ssh.stage_sftp(STAGE, b"rejected", None).await;
        assert_write_rejected(result);
        {
            let state = state.lock().unwrap();
            assert_eq!(state.write_requests, 1);
            assert_eq!(state.close_requests, 1);
            assert_eq!(state.remove_requests, 0);
            assert_eq!(state.closed, closed);
            assert!(state.writes.is_empty());
        }
        assert!(ssh.list_sftp(None).await.unwrap().1.count() > 0);
        ssh.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn unacknowledged_write_closes_the_handle_and_keeps_the_outcome_unknown() {
    let (peer, state, _events) = start([Some(Failure::WriteNoAck)]).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let result = timeout(LIMIT * 2, ssh.stage_sftp(STAGE, b"written", None))
        .await
        .unwrap();
    assert!(matches!(
        result,
        Err(SftpMutation::OutcomeUnknown {
            operation: SftpRequest::Write,
            error,
        }) if error.kind() == ErrorKind::TimedOut
    ));
    {
        let state = state.lock().unwrap();
        assert_eq!(state.write_requests, 1);
        assert_eq!(state.close_requests, 1);
        assert_eq!(state.remove_requests, 0);
        assert!(state.closed);
        assert_eq!(state.writes, b"written");
    }
    assert!(ssh.list_sftp(None).await.unwrap().1.count() > 0);
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn cancellation_during_handle_cleanup_preserves_the_write_error() {
    let (started, entered) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let (cancel, cancelled) = oneshot::channel();
    let (peer, state, _events) = start([Some(Failure::WriteAndHoldClose(started, held))]).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let (result, ()) = timeout(LIMIT, async {
        tokio::join!(
            ssh.stage_sftp_reader(STAGE, &b"rejected"[..], 8, Some(cancelled)),
            async {
                entered.await.expect("rejected write must send CLOSE");
                cancel.send(()).unwrap();
            }
        )
    })
    .await
    .unwrap();
    let failure = result.err().expect("write rejection");
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == ErrorKind::PermissionDenied));
    assert_eq!(
        failure.writer,
        terminal_file_manager::ssh::SftpWriterState::CloseUnconfirmed
    );
    assert_eq!(failure.receipt.last_acknowledged, Some(SftpRequest::Open));
    assert_eq!(
        failure.receipt.issues,
        [(SftpRequest::Close, SftpRequestIssue::Unresolved)]
    );
    assert_eq!(
        failure.receipt.writes(),
        [terminal_file_manager::ssh::SftpWriteRange {
            offset: 0,
            length: 8,
            issue: Some(SftpRequestIssue::Rejected),
        }]
    );
    {
        let state = state.lock().unwrap();
        assert_eq!(state.write_requests, 1);
        assert_eq!(state.close_requests, 1);
        assert_eq!(state.remove_requests, 0);
        assert!(!state.closed);
        assert!(state.writes.is_empty());
    }
    assert!(ssh.list_sftp(None).await.unwrap().1.count() > 0);
    let _ = release.send(());
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

fn assert_write_rejected(result: Result<terminal_file_manager::ssh::SftpStage<'_>, SftpMutation>) {
    match result {
        Err(SftpMutation::Failed(error)) => {
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(error.to_string().starts_with("SFTP write failed:"));
        }
        _ => panic!("expected the original SFTP write rejection"),
    }
}

#[tokio::test]
async fn streamed_stage_accepts_fragmented_input_and_rejects_length_changes() {
    for approved in [2, 3, 4] {
        let (peer, state, _events) = start([None]).await;
        let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let source = tokio::io::AsyncReadExt::chain(&b"a"[..], &b"bc"[..]);
        let result = ssh.stage_sftp_reader(STAGE, source, approved, None).await;
        assert_eq!(result.is_ok(), approved == 3);
        {
            let state = state.lock().unwrap();
            assert!(state.closed);
            assert_eq!(state.remove_requests, 0);
            if approved == 3 {
                assert_eq!(state.writes, b"abc");
            }
        }
        ssh.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn checksum_rereads_the_stage_and_reports_unsupported_metadata() {
    use terminal_file_manager::ssh::{SftpStageOptions, SftpWriterState};

    for (behavior, corrupt) in [(None, false), (Some(Failure::CorruptRead), true)] {
        let (peer, state, _) = start([behavior]).await;
        let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let bytes = b"same size isn't the same content";
        let result = ssh
            .stage_sftp_verified(
                STAGE,
                &bytes[..],
                bytes.len() as u64,
                SftpStageOptions {
                    checksum: true,
                    mode: Some(0o644),
                    times: None,
                },
                None,
            )
            .await;
        if corrupt {
            let Err(failure) = result else {
                panic!("same-size corruption accepted")
            };
            assert_eq!(failure.writer, SftpWriterState::Closed);
            assert_eq!(failure.acknowledged_bytes, bytes.len() as u64);
            assert!(
                matches!(failure.error, SftpMutation::Failed(error) if error.to_string().contains("checksum"))
            );
        } else {
            let facts = result.unwrap().verification();
            assert!(facts.checksum_verified);
            assert!(!facts.metadata_supported);
        }
        {
            let state = state.lock().unwrap();
            assert_eq!(state.close_requests, 1);
            assert_eq!(state.remove_requests, 0);
            assert!(!state.reads.is_empty());
        }
        ssh.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn cancellation_drains_the_write_window_and_closes_without_refilling_it() {
    use terminal_file_manager::ssh::SftpWriterState;

    let (entered, writing) = oneshot::channel();
    let (release, blocked) = oneshot::channel();
    let (cancel, cancelled) = oneshot::channel();
    let (peer, state, _) = start([Some(Failure::Hold(entered, blocked))]).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    const CHUNK: usize = 32 * 1024; // The fixture's negotiated write limit.
    let source = vec![4; 5 * CHUNK];
    let (result, ()) = timeout(LIMIT, async {
        tokio::join!(
            ssh.stage_sftp_reader(STAGE, &source[..], source.len() as u64, Some(cancelled)),
            async {
                writing.await.unwrap();
                cancel.send(()).unwrap();
                release.send(()).unwrap();
            }
        )
    })
    .await
    .unwrap();
    let Err(failure) = result else {
        panic!("cancelled upload completed")
    };
    assert_eq!(failure.writer, SftpWriterState::Closed);
    assert_eq!(failure.acknowledged_bytes, 4 * CHUNK as u64);
    assert!(
        matches!(failure.error, SftpMutation::Failed(error) if error.kind() == ErrorKind::Interrupted)
    );
    {
        let state = state.lock().unwrap();
        assert_eq!(state.write_requests, 4);
        assert_eq!(state.writes, &source[..4 * CHUNK]);
        assert_eq!(state.close_requests, 1);
        assert_eq!(state.remove_requests, 0);
    }
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn managed_stages_refuse_parent_stage_and_destination_changes() {
    for changed in ["parent", "stage", "destination"] {
        let (peer, state, _) = start([None, Some(Failure::Publish)]).await;
        let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let stage = ssh
            .stage_sftp_destination(FINAL, &b"new"[..], 3, Default::default(), None)
            .await
            .unwrap();
        assert!(stage.path().starts_with(b"/staging/.tfm-stage-"));
        assert_eq!(stage.path().len(), b"/staging/.tfm-stage-".len() + 32);
        {
            let mut state = state.lock().unwrap();
            match changed {
                "parent" => state.parent_replaced = true,
                "stage" => state.stage_mtime = Some(7),
                "destination" => state.destination = b"previous".to_vec(),
                _ => unreachable!(),
            }
        }
        let result = stage.commit(FINAL, SftpCommit::Publish, None).await;
        let expected = if changed == "destination" {
            ErrorKind::AlreadyExists
        } else {
            ErrorKind::InvalidInput
        };
        assert!(matches!(result, Err(SftpMutation::Failed(error)) if error.kind() == expected));
        {
            let state = state.lock().unwrap();
            assert_eq!(state.writes, b"new");
            assert_eq!(state.remove_requests, 0);
            if changed == "destination" {
                assert_eq!(state.destination, b"previous");
            } else {
                assert!(state.destination.is_empty());
            }
        }
        ssh.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn large_stream_stays_within_one_bounded_write_request() {
    use tokio::io::AsyncReadExt as _;

    let (peer, state, _) = start([Some(Failure::NoLimits)]).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let size = 2 * 1024 * 1024 + 1;
    let source = tokio::io::repeat(5).take(size);
    timeout(LIMIT, ssh.stage_sftp_reader(STAGE, source, size, None))
        .await
        .unwrap()
        .unwrap();
    {
        let state = state.lock().unwrap();
        assert_eq!(state.writes.len() as u64, size);
        assert!(state.writes.iter().all(|&byte| byte == 5));
        assert_eq!(state.chunks.last(), Some(&1));
        assert!(state.chunks.iter().all(|&count| count <= 16 * 1024));
        assert_eq!(state.close_requests, 1);
    }
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn exclusive_open_rejection_leaves_the_existing_file_untouched() {
    let (peer, state, _events) = start([Some(Failure::ExclusiveCollision)]).await;
    state.lock().unwrap().writes = b"sentinel".to_vec();
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let Err(failure) = session.stage_sftp_reader(STAGE, &b"new"[..], 3, None).await else {
        panic!("exclusive open unexpectedly succeeded");
    };
    assert_eq!(failure.path.as_bytes(), STAGE);
    assert_eq!(
        failure.writer,
        terminal_file_manager::ssh::SftpWriterState::Absent
    );
    assert_eq!(failure.acknowledged_bytes, 0);
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == ErrorKind::Other));
    {
        let state = state.lock().unwrap();
        assert_eq!(state.writes, b"sentinel");
        assert_eq!(state.write_requests, 0);
        assert_eq!(state.close_requests, 0);
        assert_eq!(state.remove_requests, 0);
    }
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}
