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
async fn invalid_discovered_data_directories_are_unsupported() {
    let (session, endpoint) = connect_fixture().await;
    let source = remote(&session, SOURCE);
    let mut env = environment();
    for (path, reason) in [
        (
            b"relative/data".to_vec(),
            "requires an absolute home and data directory",
        ),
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

#[tokio::test]
async fn external_xdg_store_requires_existing_owned_data_and_does_not_overlap_source() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let source = remote(&session, SOURCE);
    let mut env = environment();
    env.data = b"/data".into();
    let missing = qualify_fixture(&session, &source, &env).await.unwrap_err();
    assert!(missing.to_string().contains("directory is missing"));

    peer.0
        .lock()
        .unwrap()
        .entries
        .insert(b"/data".into(), attrs(0o40700, 1000));
    let store = qualify_fixture(&session, &source, &env).await.unwrap();
    assert_eq!(store.root.as_bytes(), b"/data/Trash");
    assert_eq!(store.missing.len(), 3);

    let data = remote(&session, b"/data");
    let overlap = qualify_fixture(&session, &data, &env).await.unwrap_err();
    assert!(overlap.to_string().contains("store overlaps the source"));
    assert!(peer.mutation_requests().is_empty());
    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn home_without_absolute_owned_directory_evidence_is_unavailable() {
    let (session, endpoint) = connect_fixture().await;
    let source = remote(&session, SOURCE);
    let mut env = environment();
    for (home, reason) in [
        (b"relative".as_slice(), "requires an absolute home"),
        (b"//./", "ownership or permissions are unsafe"),
    ] {
        env.home = home.into();
        let error = qualify_fixture(&session, &source, &env).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(error.to_string().contains(reason), "{error}");
    }
    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn home_trash_requires_reported_store_ownership_and_private_permissions() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let source = remote(&session, SOURCE);
    let exec = environment();
    let store = qualify_fixture(&session, &source, &exec).await.unwrap();
    peer.setup(&store);
    let mut no_owner = attrs(0o40700, 1000);
    no_owner.uid = None;
    no_owner.gid = None;
    for (attributes, reason) in [
        (no_owner, "ownership or mode is unavailable"),
        (attrs(0o40750, 1000), "ownership or permissions are unsafe"),
    ] {
        peer.0
            .lock()
            .unwrap()
            .entries
            .insert(store.info.as_bytes().into(), attributes);
        let error = qualify_fixture(&session, &source, &exec).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(error.to_string().contains(reason), "{error}");
    }
    assert!(peer.mutation_requests().is_empty());
    test_sftp::finish(session, endpoint).await;
}
