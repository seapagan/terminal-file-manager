use super::*;

#[cfg(unix)]
#[tokio::test]
async fn incomplete_upload_keeps_created_directory_private_and_unmoved_children() {
    use std::os::unix::fs::PermissionsExt as _;

    let local = tempfile::tempdir().unwrap();
    let tree = local.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::set_permissions(&tree, fs::Permissions::from_mode(0o750)).unwrap();
    fs::write(tree.join("file"), b"complete me").unwrap();
    nix::unistd::mkfifo(&tree.join("fifo"), nix::sys::stat::Mode::S_IRUSR).unwrap();
    let remote = remote_tree();
    remote.directory(b"/target");

    let record = run(
        &upload(&tree, Operation::Move),
        &remote,
        &AtomicBool::new(false),
        no_conflict,
    )
    .await;
    assert_eq!(record.entries.last().unwrap().outcome, Outcome::Changed);
    assert_eq!(
        remote.entries.borrow()[b"/target/tree".as_slice()].permissions,
        Some(0o40700)
    );
    assert!(remote.contains(b"/target/tree/file"));
    assert!(!remote.contains(b"/target/tree/fifo"));
    assert!(!tree.join("file").exists());
    assert!(tree.join("fifo").exists());
}

#[tokio::test]
async fn cancellation_during_final_remote_validation_retains_native_source() {
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("file");
    fs::write(&source, b"payload").unwrap();
    let remote = remote_tree();
    remote.directory(b"/target");
    let plan = upload(&source, Operation::Move);
    let cancel = AtomicBool::new(false);
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let job = run(&plan, &remote, &cancel, |event| {
        assert!(matches!(
            event,
            Event::SftpProgress {
                stage: Stage::Removing,
                ..
            }
        ));
        remote
            .stat_barrier
            .replace(Some((b"/target/file", barrier.clone())));
        Decision::Skip
    });
    let cancel_during_validation = async {
        barrier.wait().await;
        cancel.store(true, Ordering::Relaxed);
        barrier.wait().await;
    };
    let (record, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(job, cancel_during_validation)
    })
    .await
    .expect("the committed destination must reach final validation");

    assert_eq!(outcomes(&record), [Outcome::CopiedSourceRetained]);
    assert_eq!(fs::read(source).unwrap(), b"payload");
    assert_eq!(
        remote.entries.borrow()[b"/target/file".as_slice()].size,
        Some(7)
    );
}

#[tokio::test]
async fn approved_remote_owner_change_blocks_transfer_and_standalone_chmod() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    let path = b"/source/file";
    let mut before = attributes(0o100644, 7);
    before.uid = Some(1000);
    before.gid = Some(1000);
    remote.put(path, before.clone());
    let transfer = download(&remote, local.path(), &[b"file"]);
    let mut chmod = fixture::same_endpoint(
        &remote,
        &[b"file"],
        Operation::Permissions(0o600),
        SftpRoute::Standalone,
    );
    chmod.sftp.as_mut().unwrap().destination = None;
    for (uid, gid) in [
        (Some(1001), Some(1000)),
        (Some(1000), Some(1001)),
        (None, None),
    ] {
        let after = FileAttributes {
            uid,
            gid,
            ..before.clone()
        };
        remote.put(path, after);
        for plan in [&transfer, &chmod] {
            let record = run(plan, &remote, &AtomicBool::new(false), no_conflict).await;
            assert_eq!(outcomes(&record), [Outcome::Changed]);
        }
        assert!(!local.path().join("file").exists());
        assert_eq!(
            remote.entries.borrow()[path.as_slice()].permissions,
            before.permissions
        );
        assert!(remote.removals.borrow().is_empty());
    }
}
