use super::*;

#[tokio::test]
async fn win32_upload_reviews_an_incompatible_destination_name() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("original");
    fs::write(&source, b"payload").unwrap();
    for win32 in [false, true] {
        let mut remote = remote_tree();
        remote.win32 = win32;
        remote.directory(b"/target");
        let mut plan = upload(&source, Operation::Copy);
        plan.incoming_name = Some(r"a:\report".into());
        let mut reviewed = false;
        let record = run(
            &plan,
            &remote,
            &AtomicBool::new(false),
            |event| match event {
                Event::DestinationName {
                    source: incoming,
                    win32_remote,
                    ..
                } => {
                    assert_eq!(incoming.native_path(), Some(&source));
                    assert!(win32_remote);
                    reviewed = true;
                    Decision::RenameDestination("safe.txt".into())
                }
                Event::ReserveDestination(OperationPath::Sftp(path)) => {
                    assert_eq!(path.as_bytes(), b"/target/safe.txt");
                    Decision::Replace
                }
                _ => Decision::Skip,
            },
        )
        .await;
        assert_eq!(outcomes(&record), [Outcome::Completed]);
        assert_eq!(reviewed, win32);
        let expected: &[u8] = if win32 {
            b"/target/safe.txt"
        } else {
            br"/target/a:\report"
        };
        assert_eq!(
            record.entries[0].destination,
            Some(OperationPath::Sftp(remote_path(expected)))
        );
        assert!(remote.contains(expected));
        assert_eq!(fs::read(&source).unwrap(), b"payload");
    }
}

#[tokio::test]
async fn retry_keeps_a_reviewed_destination_name_after_skipping_a_conflict() {
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("file");
    fs::write(&source, b"payload").unwrap();
    let mut remote = remote_tree();
    remote.win32 = true;
    remote.directory(b"/target");
    let chosen: &[u8] = b"/target/reviewed.txt";
    remote.put(chosen, attributes(0o100644, 23));
    let mut plan = upload(&source, Operation::Copy);
    plan.incoming_name = Some("invalid:name".into());
    let mut conflict_seen = false;

    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::DestinationName { .. } => Decision::RenameDestination("reviewed.txt".into()),
            Event::ReserveDestination(_) => Decision::Replace,
            Event::Conflict { .. } => {
                conflict_seen = true;
                Decision::Skip
            }
            _ => Decision::Skip,
        },
    )
    .await;
    assert!(conflict_seen);
    assert_eq!(outcomes(&record), [Outcome::Skipped]);
    assert_eq!(
        record.entries[0].destination,
        Some(OperationPath::Sftp(remote_path(chosen)))
    );
    remote.entries.borrow_mut().remove(chosen);

    let retry = plan.retry(&record).unwrap();
    let record = run(&retry, &remote, &AtomicBool::new(false), |event| {
        if matches!(
            event,
            Event::DestinationName { .. } | Event::Conflict { .. }
        ) {
            panic!("retry must retain the approved destination name");
        }
        Decision::Skip
    })
    .await;
    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(remote.entries.borrow()[chosen].size, Some(7));
    assert!(!remote.contains(b"/target/invalid:name"));
}

#[tokio::test]
async fn download_name_review_reserves_and_publishes_the_chosen_name() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    let plan = incompatible_download(&remote, local.path());
    let chosen = local.path().join("chosen.txt");
    let unrelated = tempfile::tempdir().unwrap();
    let mut controller = download_controller(&plan, unrelated.path(), local.path());
    let mut reserved = false;
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::DestinationName { source, text, .. } => {
                assert_eq!(source.remote_name(), plan.operands[0].remote_name());
                assert!(crate::operations::destination_name_error(&text, false).is_none());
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
    let requests =
        controller.complete_operation(crate::operations::Update::Finished { id: 1, record });
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].pane, 1);
    assert_eq!(requests[0].path.as_deref(), Some(local.path()));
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

fn download_controller(
    plan: &Plan,
    other: &std::path::Path,
    target: &std::path::Path,
) -> crate::input::Controller {
    let mut app = crate::app::App::with_locations([other.into(), target.into()]);
    for (id, path) in [other, target].into_iter().enumerate() {
        let listing = crate::fs::list(path, &crate::fs::IgnoreContext::isolated(), &false.into());
        assert!(app.complete_listing(id, 1, Ok(listing.unwrap())));
    }
    let mut controller = crate::input::Controller::new(
        app,
        crate::input::Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    controller.register_operation(1, plan.clone(), Options::default(), None);
    controller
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
