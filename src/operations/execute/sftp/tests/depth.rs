use super::*;

fn deep_tree() -> (Remote, Vec<u8>, Vec<u8>) {
    let remote = Remote::default();
    remote.directory(b"/");
    remote.directory(b"/source");
    let mut path = b"/source/tree".to_vec();
    remote.directory(&path);
    for _ in 0..127 {
        path.extend_from_slice(b"/d");
        remote.directory(&path);
    }
    let first = [path.as_slice(), b"/file-a"].concat();
    let second = [path.as_slice(), b"/file-b"].concat();
    for (name, bytes) in [
        (&first, b"first-A".as_slice()),
        (&second, b"other-B".as_slice()),
    ] {
        remote.put(name, attributes(0o100644, bytes.len() as u64));
        remote
            .payloads
            .borrow_mut()
            .insert(name.clone(), bytes.to_vec());
    }

    (remote, first, second)
}

#[tokio::test]
async fn same_endpoint_copy_traverses_to_depth_128_and_preserves_sources() {
    let (remote, first, second) = deep_tree();
    remote.directory(b"/target");
    let plan = fixture::same_endpoint(
        &remote,
        &[b"tree"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed; 130]);
    assert_eq!(
        record
            .entries
            .iter()
            .filter(|entry| entry.created_directory)
            .count(),
        128
    );
    assert_eq!(*remote.copy_routes.borrow(), [false, false]);
    for source in [first, second] {
        let relative = source.strip_prefix(b"/source/").unwrap();
        let destination = [b"/target/".as_slice(), relative].concat();
        assert!(remote.contains(&source));
        assert!(remote.contains(&destination));
    }
    assert!(remote.renames.borrow().is_empty());
    assert!(remote.removals.borrow().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn recursive_download_reaches_the_supported_depth_without_retaining_sources() {
    let local = tempfile::tempdir().unwrap();
    let (remote, first, second) = deep_tree();
    let plan = download(&remote, local.path(), &[b"tree"]);
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
    assert_eq!(record.entries.len(), 130);
    assert!(
        record
            .entries
            .iter()
            .all(|entry| entry.outcome == Outcome::Completed)
    );
    let destination = local.path().join("tree").join("d/".repeat(127));
    assert_eq!(fs::read(destination.join("file-a")).unwrap(), b"first-A");
    assert_eq!(fs::read(destination.join("file-b")).unwrap(), b"other-B");
    assert!(!remote.contains(b"/source/tree"));
    assert!(remote.payloads.borrow().is_empty());
    let removals = remote.removals.borrow();
    assert_eq!(removals.len(), 130);
    assert_eq!(&removals[..2], &[first, second]);
    assert_eq!(removals.last().unwrap(), b"/source/tree");
}
