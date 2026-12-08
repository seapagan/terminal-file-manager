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
            operation: "SFTP write",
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
        tokio::join!(ssh.stage_sftp(STAGE, b"rejected", Some(cancelled)), async {
            entered.await.expect("rejected write must send CLOSE");
            cancel.send(()).unwrap();
        })
    })
    .await
    .unwrap();
    assert_write_rejected(result);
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
