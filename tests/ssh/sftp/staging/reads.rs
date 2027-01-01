use super::*;

#[tokio::test]
async fn read_primitives_preserve_raw_links_and_continue_after_short_reads() {
    let (peer, state, _events) = start([
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(Failure::Changed),
    ])
    .await;
    *state.lock().unwrap() = State {
        writes: b"abcdefgh".to_vec(),
        closed: true,
        ..Default::default()
    };
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let link = session.inspect_sftp(LINK, None).await.unwrap();
    assert_eq!(link.attributes.file_type(), FileType::Symlink);
    assert_eq!(
        session.lstat_sftp(LINK).await.unwrap().file_type(),
        FileType::Symlink
    );
    assert_eq!(link.link_target.unwrap().as_bytes(), b"raw-\xff");
    assert_eq!(link.canonical.unwrap().as_bytes(), STAGE);
    assert_eq!(
        session.read_link_sftp(LINK).await.unwrap().as_bytes(),
        b"raw-\xff"
    );
    assert_eq!(session.stat_sftp(LINK).await.unwrap().size, Some(8));
    check_reads(&session).await;
    let regular = session.inspect_sftp(STAGE, None).await.unwrap();
    assert!(regular.link_target.is_none());
    let changed = session
        .read_sftp_range(STAGE, 0, 4, None)
        .await
        .unwrap_err();
    assert!(changed.to_string().contains("changed while it was opened"));
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

async fn check_reads(session: &terminal_file_manager::ssh::Session) {
    assert_eq!(
        session.read_sftp_range(STAGE, 2, 20, None).await.unwrap(),
        b"cdefgh"
    );
    assert_eq!(
        session.read_sftp_range(STAGE, 3, 4, None).await.unwrap(),
        b"defg"
    );
    assert_eq!(
        session
            .read_sftp_range(LINK, 0, 4, None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(
        session
            .read_sftp_range(STAGE, u64::MAX, 1, None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
}

#[tokio::test]
async fn read_range_keeps_wire_requests_within_the_requested_range() {
    let (peer, state, _events) =
        start([Some(Failure::SmallReadLimit), Some(Failure::NoLimits)]).await;
    *state.lock().unwrap() = State {
        writes: b"abcdefghijkl".to_vec(),
        closed: true,
        ..Default::default()
    };
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    for limit in [Some(MAX_READ_LEN), None] {
        assert_eq!(
            session.read_sftp_range(STAGE, 2, 7, None).await.unwrap(),
            b"cdefghi"
        );
        let reads = std::mem::take(&mut state.lock().unwrap().reads);
        for (offset, length) in reads {
            assert!(
                offset >= 2 && offset + u64::from(length) <= 9,
                "READ at {offset} for {length} bytes extends outside 2..9"
            );
            assert!(length > 0 && limit.is_none_or(|limit| length <= limit));
        }
    }
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn read_range_rejects_overlong_data_and_requires_acknowledged_close() {
    let (peer, state, _events) = start([Some(Failure::OverlongRead), Some(Failure::Close)]).await;
    *state.lock().unwrap() = State {
        writes: b"data".to_vec(),
        closed: true,
        ..Default::default()
    };
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let error = session
        .read_sftp_range(STAGE, 0, 1, None)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);

    let error = session
        .read_sftp_range(STAGE, 0, 1, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("SFTP file close"));
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn streaming_read_uses_one_handle_and_checks_the_approved_length() {
    let (peer, state, _) = start([Some(Failure::SmallReadLimit), None]).await;
    *state.lock().unwrap() = State {
        writes: b"abcdefgh".to_vec(),
        closed: true,
        ..Default::default()
    };
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let mut bytes = Vec::new();
    session
        .read_sftp_into(STAGE, 8, &mut bytes, None)
        .await
        .unwrap();
    assert_eq!(bytes, b"abcdefgh");
    {
        let state = state.lock().unwrap();
        assert_eq!(state.close_requests, 1);
        assert!(state.reads.len() > 1);
    }
    bytes.clear();
    assert!(
        session
            .read_sftp_into(STAGE, 7, &mut bytes, None)
            .await
            .is_err()
    );
    assert!(bytes.is_empty());
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}
