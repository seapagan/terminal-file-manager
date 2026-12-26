use super::*;

#[tokio::test]
async fn source_mountpoints_and_subtree_volume_mounts_are_unavailable() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let mountpoint = remote(&session, b"/dev/shm");
    let error = qualify_fixture(&session, &mountpoint, &environment())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("source is a mountpoint"));

    let mut exec = environment();
    exec.view.mounts = [ROOT, b"20 10 0:27 /subtree /dev/shm rw - tmpfs shm rw\n"].concat();
    peer.0.lock().unwrap().mounts = exec.view.mounts.clone();
    let source = remote(&session, VOLUME_LINK);
    let error = qualify_fixture(&session, &source, &exec).await.unwrap_err();
    assert!(error.to_string().contains("ambiguous subtree"));
    assert!(peer.mutation_requests().is_empty());
    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn trash_store_mounted_on_a_different_filesystem_is_unavailable() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let mut exec = environment();
    exec.view
        .mounts
        .extend_from_slice(b"30 10 0:88 / /home/u/.local/share/Trash rw - tmpfs other rw\n");
    peer.0.lock().unwrap().mounts = exec.view.mounts.clone();
    let source = remote(&session, SOURCE);
    let error = qualify_fixture(&session, &source, &exec).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("store and source use different mounts")
    );
    assert!(peer.mutation_requests().is_empty());
    test_sftp::finish(session, endpoint).await;
}

const SHARED_INFO: &[u8] = b"/dev/shm/.Trash/1000/info";

#[tokio::test]
async fn volume_falls_back_from_unsafe_shared_subtree_and_prefers_it_when_safe() {
    let peer = fixture();
    for (path, mode, uid) in [
        (b"/dev/shm/.Trash".as_slice(), 0o41777, 0),
        (b"/dev/shm/.Trash/1000", 0o40700, 1000),
        (b"/dev/shm/.Trash/1000/files", 0o40700, 1000),
        (SHARED_INFO, 0o120777, 1000),
        (b"/dev/shm/.Trash-1000", 0o40700, 1000),
        (b"/dev/shm/.Trash-1000/files", 0o40700, 1000),
        (b"/dev/shm/.Trash-1000/info", 0o40700, 1000),
    ] {
        peer.0
            .lock()
            .unwrap()
            .entries
            .insert(path.into(), attrs(mode, uid));
    }
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let source = remote(&session, VOLUME_LINK);
    let env = environment();
    let fallback = qualify_fixture(&session, &source, &env).await.unwrap();
    assert_eq!(fallback.root.as_bytes(), b"/dev/shm/.Trash-1000");
    assert_eq!(fallback.original, b"link-\xff");
    assert!(fallback.missing.is_empty());

    {
        let mut state = peer.0.lock().unwrap();
        state
            .entries
            .insert(SHARED_INFO.into(), attrs(0o40700, 1000));
        state
            .entries
            .insert(b"/dev/shm/.Trash".to_vec(), attrs(0o41773, 0));
    }
    fallback
        .revalidate(&session, &source, &AtomicBool::new(false))
        .await
        .unwrap();
    let preferred = qualify_fixture(&session, &source, &env).await.unwrap();
    assert_eq!(preferred.root.as_bytes(), b"/dev/shm/.Trash/1000");
    assert!(peer.mutation_requests().is_empty());
    test_sftp::finish(session, endpoint).await;
}
