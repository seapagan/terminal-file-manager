use super::*;

#[tokio::test]
async fn download_name_review_reserves_and_publishes_the_chosen_name() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/NUL.txt", attributes(0o100644, 7));
    let plan = download(&remote, local.path(), &[b"NUL.txt"]);
    let chosen = local.path().join("chosen.txt");
    let mut reserved = false;
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::DestinationName { source, text, .. } => {
                assert_eq!(source.remote_name(), Some(b"NUL.txt".as_slice()));
                assert!(crate::operations::file_name_error(text.as_str().as_ref()).is_none());
                Decision::RenameDestination("chosen.txt".into())
            }
            Event::ReserveDestination(path) => {
                assert_eq!(path.as_local(), Some(chosen.as_path()));
                reserved = true;
                Decision::Replace
            }
            _ => Decision::Skip,
        },
    )
    .await;
    assert!(reserved);
    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(fs::read(&chosen).unwrap(), b"payload");
    assert_eq!(
        record.entries[0].destination.as_ref().unwrap().as_local(),
        Some(chosen.as_path())
    );
    assert_eq!(*remote.removals.borrow(), [b"/source/NUL.txt".to_vec()]);
}
