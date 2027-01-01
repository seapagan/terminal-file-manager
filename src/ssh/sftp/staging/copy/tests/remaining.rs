use super::*;

#[tokio::test]
async fn single_session_publication_refusal_preserves_the_verified_stage() {
    let (session, state, peer) = start(State::default()).await;
    let stage = session
        .stage_sftp_destination(FINAL, CONTENT, CONTENT.len() as u64, options(true), None)
        .await
        .unwrap();
    assert!(stage.verification().checksum_verified);
    let path = stage.path().to_vec();
    let Err(rejection) = stage
        .publish_with_stage(FINAL, SftpCommit::Publish, None)
        .await
    else {
        panic!("fixture only admits the staging channel");
    };
    let (failure, stage) = *rejection;
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::ResourceBusy));
    assert_eq!(
        failure.receipt.issues,
        [(SftpRequest::Publish, SftpRequestIssue::NotSubmitted)]
    );
    assert_eq!(stage.unwrap().path(), path);
    {
        let state = state.lock().unwrap();
        assert_eq!(state.subsystems, 1);
        assert_eq!(state.stage.as_ref().unwrap().as_bytes(), path);
        assert_eq!(state.bytes, CONTENT);
        assert!(!state.published);
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn copy_request_exceeding_packet_limit_is_unsent() {
    let (session, state, peer) = start(State {
        packet_limit: Some(128),
        stage_handle: &[b'h'; 103],
        ..Default::default()
    })
    .await;
    let failure = failure(&session, false, false).await;
    rejected(&failure, io::ErrorKind::Other, SftpWriterState::Closed, 0);
    let SftpMutation::Failed(error) = failure.error else {
        unreachable!()
    };
    assert!(error.to_string().contains("packet exceeds server limit"));
    {
        let state = state.lock().unwrap();
        assert_eq!(state.opens, 2);
        assert_eq!(state.closes.len(), 2);
        assert!(state.copies.is_empty());
        assert!(state.reads.is_empty());
        assert_eq!(state.writes, 0);
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn missing_source_close_reply_preserves_closed_stage_and_payload_count() {
    use crate::ssh::test_sftp;

    let (release, held) = oneshot::channel();
    let (wire, state) = adapter_peer(State {
        hold_source_close: Some(held),
        ..Default::default()
    });
    let (session, peer) = test_sftp::connect(wire).await;
    let failure = failure(&session, false, false).await;
    rejected(
        &failure,
        io::ErrorKind::TimedOut,
        SftpWriterState::Closed,
        CONTENT.len() as u64,
    );
    let SftpMutation::Failed(error) = failure.error else {
        unreachable!()
    };
    assert!(error.to_string().contains("SFTP copy source close"));
    {
        let state = state.lock().unwrap();
        assert_eq!(state.bytes, CONTENT);
        assert_eq!(
            state.closes,
            [
                SftpHandle::from(STAGE_HANDLE),
                SftpHandle::from(SOURCE_HANDLE)
            ]
        );
        assert_eq!(failure.path, *state.stage.as_ref().unwrap());
    }
    release.send(()).unwrap();
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn local_upload_rejects_invalid_destination_or_failed_parent_evidence() {
    for (destination, stat_fault, writer, bytes) in [
        (b"relative".as_slice(), None, SftpWriterState::Absent, 0),
        (
            FINAL,
            Some((b"/parent".as_slice(), 1)),
            SftpWriterState::Absent,
            0,
        ),
        (
            FINAL,
            Some((b"/parent".as_slice(), 2)),
            SftpWriterState::Closed,
            CONTENT.len() as u64,
        ),
    ] {
        let (session, state, peer) = start(State {
            stat_fault,
            ..Default::default()
        })
        .await;
        let Err(failure) = session
            .stage_sftp_destination(
                destination,
                CONTENT,
                CONTENT.len() as u64,
                options(false),
                None,
            )
            .await
        else {
            panic!("unverified local upload unexpectedly succeeded");
        };
        let kind = if stat_fault.is_some() {
            io::ErrorKind::PermissionDenied
        } else {
            io::ErrorKind::InvalidInput
        };
        rejected(&failure, kind, writer, bytes);
        assert!(stat_fault.is_some() || failure.path.as_bytes() == destination);
        {
            let state = state.lock().unwrap();
            assert_eq!(state.opens, usize::from(bytes != 0));
            assert_eq!(state.bytes.len() as u64, bytes);
            assert_eq!(state.subsystems, usize::from(stat_fault.is_some()));
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn local_upload_cancellation_after_final_write_keeps_closed_stage() {
    let (cancel, cancelled) = oneshot::channel();
    let (session, state, peer) = start(State {
        cancel_after: Some((Boundary::Write, cancel)),
        ..Default::default()
    })
    .await;
    let Err(failure) = session
        .stage_sftp_destination(
            FINAL,
            CONTENT,
            CONTENT.len() as u64,
            options(false),
            Some(cancelled),
        )
        .await
    else {
        panic!("cancelled upload unexpectedly succeeded");
    };
    rejected(
        &failure,
        io::ErrorKind::Interrupted,
        SftpWriterState::Closed,
        CONTENT.len() as u64,
    );
    {
        let state = state.lock().unwrap();
        assert_eq!(state.writes, 1);
        assert_eq!(state.bytes, CONTENT);
        assert_eq!(state.closes, [SftpHandle::from(STAGE_HANDLE)]);
    }
    finish(session, peer).await;
}

struct ReadError;

impl AsyncRead for ReadError {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::task::Poll::Ready(Err(io::Error::other("source EOF check failed")))
    }
}

#[tokio::test]
async fn local_upload_refuses_source_error_after_the_approved_bytes() {
    let (session, state, peer) = start(State::default()).await;
    let reader = CONTENT.chain(ReadError);
    let Err(failure) = session
        .stage_sftp_destination(FINAL, reader, CONTENT.len() as u64, options(false), None)
        .await
    else {
        panic!("upload with a failed EOF check unexpectedly succeeded");
    };
    rejected(
        &failure,
        io::ErrorKind::Other,
        SftpWriterState::Closed,
        CONTENT.len() as u64,
    );
    let SftpMutation::Failed(error) = failure.error else {
        unreachable!()
    };
    assert_eq!(error.to_string(), "source EOF check failed");
    {
        let state = state.lock().unwrap();
        assert_eq!(state.writes, 1);
        assert_eq!(state.bytes, CONTENT);
        assert_eq!(state.closes, [SftpHandle::from(STAGE_HANDLE)]);
    }
    finish(session, peer).await;
}
