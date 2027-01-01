use super::*;

#[tokio::test]
async fn same_endpoint_move_refuses_changed_source_and_ancestor_before_mutation() {
    for (changed_path, kind, size, expected) in [
        (
            b"/source/file".as_slice(),
            0o100644,
            999,
            "Remote source changed since approval",
        ),
        (
            b"/source".as_slice(),
            0o120777,
            1,
            "Remote transfer ancestor is no longer a directory",
        ),
    ] {
        let remote = file_tree();
        let plan = plan_for(
            &remote,
            &[b"file"],
            Operation::Move,
            SftpRoute::SameEndpoint,
        );
        remote.put(changed_path, attributes(kind, size));

        let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

        assert_eq!(outcomes(&record), [Outcome::Changed]);
        assert!(record.entries[0].detail.contains(expected), "{record:?}");
        assert!(remote.contains(b"/source/file"));
        assert!(!remote.contains(b"/target/file"));
        assert_no_mutations(&remote);
    }
}

#[tokio::test]
async fn same_endpoint_copy_refuses_a_special_file_before_conflict_or_staging() {
    let remote = file_tree();
    remote.put(b"/source/pipe", attributes(0o010644, 0));
    let plan = plan_for(
        &remote,
        &[b"pipe"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );

    let record = run(&plan, &remote, &AtomicBool::new(false), |_| {
        panic!("special file should be rejected before any event")
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert_eq!(record.entries[0].kind, EntryKind::Fifo);
    assert!(record.entries[0].detail.contains("Unsupported special"));
    assert!(remote.contains(b"/source/pipe"));
    assert!(!remote.contains(b"/target/pipe"));
    assert_no_mutations(&remote);
}

#[tokio::test]
async fn keep_both_stops_when_the_last_remote_candidate_is_occupied() {
    let remote = file_tree();
    remote.put(b"/target/file", attributes(0o100644, 99));
    for number in 1..=10_000 {
        remote.put(
            format!("/target/file (copy {number})").as_bytes(),
            attributes(0o100644, 99),
        );
    }
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(event, Event::Conflict { .. }));
        Decision::KeepBoth
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert!(
        record.entries[0]
            .detail
            .contains("Keep-both namespace exhausted")
    );
    assert!(remote.contains(b"/source/file"));
    assert!(!remote.contains(b"/target/file (copy 10001)"));
    assert_no_mutations(&remote);
}

#[tokio::test]
async fn keep_both_uses_exact_candidates_when_directory_listing_is_denied() {
    let remote = file_tree();
    remote.put(b"/target/file", attributes(0o100644, 99));
    remote.put(b"/target/file (copy 1)", attributes(0o100644, 88));
    remote.list_fault.set(Some(io::ErrorKind::PermissionDenied));
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::Conflict { .. } => Decision::KeepBoth,
            Event::ReserveDestination(_) => Decision::Replace,
            _ => Decision::Skip,
        },
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::Completed], "{record:?}");
    assert!(remote.contains(b"/target/file"));
    assert!(remote.contains(b"/target/file (copy 1)"));
    assert!(remote.contains(b"/target/file (copy 2)"));
}

#[tokio::test]
async fn depth_boundary_rejects_the_next_child_without_transfer() {
    let remote = file_tree();
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );
    let source_path = remote_path(b"/source/file");
    let source = Item::remote(
        &source_path,
        remote.stat(source_path.as_bytes(), None).await.unwrap(),
    );
    let destination = OperationPath::Sftp(remote_path(b"/target/file"));
    let mut result = EntryResult::new(source.path.clone(), source.entry.kind);
    let mut worker = Worker {
        endpoints: Endpoints {
            source: &remote,
            destination: None,
        },
        options: Options::default(),
        cancel: &AtomicBool::new(false),
        notify: &mut no_conflict,
        plan: &plan,
        mounts: Mounts::capture(Operation::Copy).unwrap(),
        policies: Vec::new(),
        stages: Default::default(),
        committed_destinations: Default::default(),
        record: Record::default(),
        halted: false,
    };

    let failure = worker
        .transfer(&source, &destination, 129, &mut result)
        .await
        .unwrap_err();

    assert_eq!(failure.outcome, Outcome::Failed);
    assert!(failure.detail.contains("Maximum recursion depth"));
    assert!(remote.contains(b"/source/file"));
    assert!(!remote.contains(b"/target/file"));
    assert_no_mutations(&remote);

    worker
        .transfer(&source, &destination, 128, &mut result)
        .await
        .unwrap();
    assert_eq!(*remote.copy_routes.borrow(), [false]);
    assert!(remote.contains(b"/target/file"));
}
