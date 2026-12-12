use super::*;

#[tokio::test]
async fn cancelled_rename_is_unknown_even_if_the_server_already_published() {
    let (started, entered) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let (cancel, cancelled) = oneshot::channel();
    let (peer, state, _events) = start([None, Some(Failure::HoldRename(started, held))]).await;
    state.lock().unwrap().destination = b"old".to_vec();
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let stage = session.stage_sftp(STAGE, b"new", None).await.unwrap();
    let (result, ()) = timeout(LIMIT, async {
        tokio::join!(
            stage.commit(FINAL, SftpCommit::Replace, Some(cancelled)),
            async {
                entered.await.unwrap();
                cancel.send(()).unwrap();
            }
        )
    })
    .await
    .unwrap();
    assert!(matches!(
        result,
        Err(SftpMutation::OutcomeUnknown {
            operation: "SFTP replace",
            ..
        })
    ));
    assert_eq!(state.lock().unwrap().destination, b"new");
    let _ = release.send(());
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn staging_publication_requires_its_extension_and_preserves_existing_files() {
    for (behavior, occupied) in [
        (Some(Failure::Publish), false),
        (Some(Failure::Publish), true),
        (None, false),
    ] {
        let supported = behavior.is_some();
        let (peer, state, _events) = start([None, behavior]).await;
        let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        if occupied {
            state.lock().unwrap().destination = b"old".to_vec();
        }
        let stage = session.stage_sftp(STAGE, b"new", None).await.unwrap();
        let result = stage.commit(FINAL, SftpCommit::Publish, None).await;
        {
            let state = state.lock().unwrap();
            assert_eq!(state.writes, b"new");
            match (supported, occupied) {
                (true, false) => {
                    result.unwrap();
                    assert_eq!(state.destination, b"new");
                }
                (true, true) => {
                    assert!(
                        matches!(result, Err(SftpMutation::Failed(error)) if error.kind() == ErrorKind::Other)
                    );
                    assert_eq!(state.destination, b"old");
                }
                (false, _) => {
                    assert!(
                        matches!(result, Err(SftpMutation::Failed(error)) if error.kind() == ErrorKind::Unsupported)
                    );
                    assert!(state.destination.is_empty());
                }
            }
        }
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}
