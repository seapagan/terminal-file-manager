use super::*;

#[tokio::test]
async fn discovered_directories_preserve_raw_bytes_and_accept_redundant_components() {
    let peer = fixture();
    {
        let mut state = peer.0.lock().unwrap();
        for path in [b"/home/u-\xfe".as_slice(), b"/home/u-\xfe/data-\xfd"] {
            state.entries.insert(path.into(), attrs(0o40700, 1000));
        }
    }
    let (session, endpoint) = test_sftp::connect(peer).await;
    let source = remote(&session, SOURCE);
    let mut env = environment();
    env.home = b"/home//./u-\xfe/".into();
    env.data = b"/home/u-\xfe//./data-\xfd///".into();
    let store = qualify_fixture(&session, &source, &env).await.unwrap();
    assert_eq!(store.root.as_bytes(), b"/home/u-\xfe/data-\xfd/Trash");
    assert_eq!(store.original, SOURCE);
    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn discovered_directory_parent_components_and_overlong_paths_are_unsupported() {
    let (session, endpoint) = connect_fixture().await;
    let source = remote(&session, SOURCE);
    let mut env = environment();
    for (path, reason) in [
        (b"/home/u/../u/".to_vec(), "cannot contain '..'"),
        (b"/d".repeat(2048), "exceeds the Linux path limit"),
    ] {
        env.data = path;
        let error = qualify_fixture(&session, &source, &env).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(error.to_string().contains(reason));
    }
    test_sftp::finish(session, endpoint).await;
}
