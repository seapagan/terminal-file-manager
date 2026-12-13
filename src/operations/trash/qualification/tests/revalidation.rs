use super::*;

#[tokio::test]
async fn reused_exec_environment_still_checks_each_sftp_root_and_cancellation() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let environment = environment();
    qualify_fixture(&session, &remote(&session, SOURCE), &environment)
        .await
        .unwrap();
    let volume = remote(&session, VOLUME_LINK);
    qualify_fixture(&session, &volume, &environment)
        .await
        .unwrap();

    peer.0.lock().unwrap().mounts[ROOT.len()] = b'9';
    let changed = qualify_fixture(&session, &volume, &environment)
        .await
        .unwrap_err();
    assert_eq!(changed.kind(), io::ErrorKind::Unsupported);
    let cancelled = qualify(&session, &volume, &environment, &AtomicBool::new(true))
        .await
        .unwrap_err();
    assert_eq!(cancelled.kind(), io::ErrorKind::Interrupted);
    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn revalidation_ignores_unrelated_mounts_and_refuses_changed_root() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let source = remote(&session, SOURCE);
    let store = qualify_fixture(&session, &source, &environment())
        .await
        .unwrap();
    peer.setup(&store);
    peer.0.lock().unwrap().mounts.extend_from_slice(UNRELATED);
    verify_on_channel(&session, &store).await.unwrap();
    peer.0.lock().unwrap().mounts[0] = b'9';
    assert!(
        store
            .revalidate(&session, &source, &AtomicBool::new(false))
            .await
            .is_err()
    );
    test_sftp::finish(session, endpoint).await;
}

async fn verify_on_channel(session: &Session, store: &Store) -> io::Result<()> {
    session
        .trash_read(&AtomicBool::new(false), async |raw| {
            store.verify_raw(raw).await
        })
        .await
}
