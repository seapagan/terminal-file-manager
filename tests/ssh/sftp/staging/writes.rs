use super::*;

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
    let (peer, state, _events) = start([Some(Failure::NoWritePayload)]).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let error = ssh.stage_sftp(STAGE, b"x", None).await.err().unwrap();
    assert!(
        matches!(&error, SftpMutation::Failed(reason) if reason.to_string().contains("no room for write data")),
        "{error:?}"
    );
    {
        let state = state.lock().unwrap();
        assert!(state.chunks.is_empty());
        assert!(state.closed);
    }
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}
