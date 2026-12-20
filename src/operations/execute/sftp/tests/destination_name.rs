use super::*;

#[tokio::test]
async fn download_name_review_reserves_and_publishes_the_chosen_name() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    let plan = incompatible_download(&remote, local.path());
    let chosen = local.path().join("chosen.txt");
    let mut reserved = false;
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::DestinationName { source, text, .. } => {
                assert_eq!(source.remote_name(), plan.operands[0].remote_name());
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
    assert_eq!(
        *remote.removals.borrow(),
        [plan.operands[0].remote_path().unwrap().to_vec()]
    );
}

#[tokio::test]
async fn declined_destination_names_leave_the_source_and_publish_nothing() {
    use Decision::{Cancel, RenameDestination, Skip};
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    let plan = incompatible_download(&remote, local.path());
    for (answer, expected, reservations) in [
        (Skip, Outcome::Skipped, 0),
        (Cancel, Outcome::Cancelled, 0),
        (RenameDestination("../invalid".into()), Outcome::Failed, 0),
        (
            RenameDestination("already-claimed".into()),
            Outcome::Changed,
            1,
        ),
    ] {
        let mut reserved = 0;
        let record = run(
            &plan,
            &remote,
            &AtomicBool::new(false),
            |event| match event {
                Event::DestinationName { .. } => answer.clone(),
                Event::ReserveDestination(path) => {
                    assert_eq!(
                        path.as_local(),
                        Some(local.path().join("already-claimed").as_path())
                    );
                    reserved += 1;
                    Decision::Cancel
                }
                _ => panic!("unexpected transfer event"),
            },
        )
        .await;
        assert_eq!(outcomes(&record), [expected]);
        assert_eq!(reserved, reservations);
        assert!(remote.contains(plan.operands[0].remote_path().unwrap()));
        assert!(remote.removals.borrow().is_empty());
        assert!(remote.publications.borrow().is_empty());
        assert_eq!(fs::read_dir(local.path()).unwrap().count(), 0);
    }
}

fn incompatible_download(remote: &Remote, root: &std::path::Path) -> Plan {
    let name = if cfg!(windows) {
        b"NUL.txt".as_slice()
    } else {
        b"item"
    };
    remote.put(
        &[b"/source/".as_slice(), name].concat(),
        attributes(0o100644, 7),
    );
    let mut plan = download(remote, root, &[name]);
    if !cfg!(windows) {
        plan.incoming_name = Some("bad\0name".into());
    }
    assert!(plan.operation_target(&plan.operands[0]).is_err());
    plan
}
