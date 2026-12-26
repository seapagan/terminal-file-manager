use super::*;

#[tokio::test]
async fn recursive_download_reaches_the_supported_depth_without_retaining_sources() {
    let local = tempfile::tempdir().unwrap();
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
