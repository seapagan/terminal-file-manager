use super::*;

const ORIGINAL: &[u8] = b"/target/approved/nested";
const RETAINED: &[u8] = b"/target/approved/nested (copy 1)";
const FINISHED: &[u8] = b"/target/approved/nested (copy 1)/file";
const REMAINING: &[u8] = b"/target/approved/nested (copy 1)/later";

async fn partial_copy() -> (Remote, Plan, Record) {
    let remote = remote_tree();
    remote.directory(b"/target");
    remote.put(b"/target/approved", attributes(0o40711, 0));
    remote.put(ORIGINAL, attributes(0o100644, 42));
    remote.put(b"/source/tree/nested", attributes(0o40750, 0));
    remote.put(b"/source/tree/nested/later", attributes(0o100644, 13));
    let blocked = b"/source/tree/nested/later".to_vec();
    remote
        .stat_faults
        .borrow_mut()
        .insert(blocked.clone(), io::ErrorKind::PermissionDenied);
    let mut plan = fixture::same_endpoint(
        &remote,
        &[b"tree"],
        Operation::Copy,
        SftpRoute::SameEndpointStream,
    );
    plan.incoming_name = Some("approved".into());
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::Conflict { .. } => Decision::KeepBoth,
            Event::ReserveDestination(path) => {
                assert_eq!(path, OperationPath::Sftp(remote_path(RETAINED)));
                Decision::Replace
            }
            _ => Decision::Skip,
        },
    )
    .await;
    assert!(remote.contains(FINISHED), "{record:?}");
    assert!(!remote.contains(REMAINING));
    assert_eq!(remote.entries.borrow()[RETAINED].permissions, Some(0o40700));
    assert_eq!(record.entries.last().unwrap().outcome, Outcome::Changed);
    remote.stat_faults.borrow_mut().remove(&blocked);
    remote.copy_routes.borrow_mut().clear();
    (remote, plan, record)
}

#[tokio::test]
async fn retry_completes_the_original_keep_both_tree_and_defers_only_owned_metadata() {
    let (remote, plan, record) = partial_copy().await;
    let retry = plan.retry(&record).unwrap();
    remote.stat_faults.borrow_mut().insert(
        b"/source/tree/nested/file".to_vec(),
        io::ErrorKind::PermissionDenied,
    );
    let record = run(&retry, &remote, &AtomicBool::new(false), no_conflict).await;
    assert_eq!(outcomes(&record), [Outcome::Completed; 3]);
    assert_eq!(*remote.copy_routes.borrow(), [true]);
    let entries = remote.entries.borrow();
    assert_eq!(entries[FINISHED].size, Some(7));
    assert_eq!(entries[REMAINING].size, Some(13));
    assert_eq!(entries[ORIGINAL].size, Some(42));
    assert_eq!(entries[RETAINED].permissions, Some(0o40750));
    assert_eq!(
        entries[b"/target/approved".as_slice()].permissions,
        Some(0o40711)
    );
    assert!(!entries.contains_key(b"/target/tree".as_slice()));
}

#[tokio::test]
async fn missing_or_replaced_keep_both_directory_requires_review_before_resuming() {
    for replacement in [None, Some(attributes(0o40755, 0))] {
        let (remote, plan, record) = partial_copy().await;
        remote.entries.borrow_mut().remove(RETAINED);
        remote.entries.borrow_mut().remove(FINISHED);
        if let Some(replacement) = replacement {
            remote.put(RETAINED, replacement);
        }
        let retry = plan.retry(&record).unwrap();
        let record = run(&retry, &remote, &AtomicBool::new(false), no_conflict).await;
        assert!(
            record
                .entries
                .iter()
                .any(|entry| entry.detail.contains("review the destination"))
        );
        assert!(remote.copy_routes.borrow().is_empty());
        assert!(!remote.contains(REMAINING));
        assert!(!remote.contains(b"/target/approved/nested (copy 2)"));
        assert!(remote.contains(b"/source/tree/nested/later"));
    }
}
#[tokio::test]
async fn retry_of_partial_upload_finishes_the_original_keep_both_directory() {
    let local = tempfile::tempdir().unwrap();
    let tree = local.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("file"), b"complete").unwrap();
    fs::write(tree.join("later"), b"remaining").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&tree, fs::Permissions::from_mode(0o750)).unwrap();
    }

    let remote = Remote::default();
    remote.directory(b"/");
    remote.directory(b"/target");
    remote.put(b"/target/tree", attributes(0o100644, 42));
    let retained = b"/target/tree (copy 1)".as_slice();
    let finished = b"/target/tree (copy 1)/file";
    let remaining = b"/target/tree (copy 1)/later".as_slice();
    remote
        .stat_faults
        .borrow_mut()
        .insert(remaining.into(), io::ErrorKind::PermissionDenied);

    let plan = upload(&tree, Operation::Copy);
    let cancel = AtomicBool::new(false);
    let first = run(&plan, &remote, &cancel, |event| match event {
        Event::Conflict { .. } => Decision::KeepBoth,
        Event::ReserveDestination(_) => Decision::Replace,
        _ => Decision::Skip,
    })
    .await;
    assert_eq!(first.entries.last().unwrap().outcome, Outcome::Changed);
    assert!(remote.contains(finished) && !remote.contains(remaining));
    assert_eq!(remote.entries.borrow()[retained].permissions, Some(0o40700));
    remote.stat_faults.borrow_mut().remove(remaining);

    let retry = plan.retry(&first).unwrap();
    let second = run(&retry, &remote, &cancel, no_conflict).await;
    assert_eq!(outcomes(&second), [Outcome::Completed; 2]);
    assert_eq!(
        *remote.publications.borrow(),
        [finished.as_slice(), remaining].map(|path| { OperationPath::Sftp(remote_path(path)) })
    );
    let entries = remote.entries.borrow();
    assert_eq!(entries[b"/target/tree".as_slice()].size, Some(42));
    assert_eq!(entries[remaining].size, Some(9));
    #[cfg(unix)]
    assert_eq!(entries[retained].permissions, Some(0o40750));
}
