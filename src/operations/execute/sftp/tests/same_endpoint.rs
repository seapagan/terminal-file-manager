#[path = "boundaries.rs"]
mod boundaries;

use super::{fixture::same_endpoint as plan_for, *};

#[tokio::test]
async fn streamed_move_refuses_source_aliases_before_publication() {
    for incoming_name in ["ITEM", "item"] {
        let mut remote = remote_tree();
        remote.case_insensitive = true;
        remote.put(b"/source/item", attributes(0o100600, 7));
        let mut plan = plan_for(
            &remote,
            &[b"item"],
            Operation::Move,
            SftpRoute::SameEndpointStream,
        );
        plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/SOURCE"));
        plan.incoming_name = Some(incoming_name.into());
        let record = run(&plan, &remote, &AtomicBool::new(false), |_| {
            Decision::Replace
        })
        .await;
        assert_eq!(outcomes(&record), [Outcome::Changed]);
        assert!(remote.contains(b"/source/item"));
        assert!(remote.copy_routes.borrow().is_empty());
        assert!(remote.removals.borrow().is_empty());
    }
}

#[tokio::test]
async fn case_distinct_names_survive_even_when_their_stamps_match() {
    let remote = remote_tree();
    let attrs = attributes(0o100600, 7);
    remote.put(b"/source/item", attrs.clone());
    remote.put(b"/source/ITEM", attrs);
    let mut plan = plan_for(
        &remote,
        &[b"item"],
        Operation::Copy,
        SftpRoute::SameEndpointStream,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/source"));
    plan.incoming_name = Some("ITEM".into());
    let record = run(&plan, &remote, &AtomicBool::new(false), |_| {
        Decision::Replace
    })
    .await;
    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert!(remote.contains(b"/source/item"));
    assert_eq!(*remote.copy_routes.borrow(), [true]);
    assert!(record.entries[0].destination_committed);
    assert_eq!(
        record.entries[0].destination,
        Some(OperationPath::Sftp(remote_path(b"/source/ITEM")))
    );
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn native_move_renames_the_directory_in_one_request() {
    let remote = remote_tree();
    let source = b"/source/tree/nested/file".as_slice();
    let destination = b"/target/tree/nested/file".as_slice();
    let bytes = b"move\0\xff!";
    remote
        .payloads
        .borrow_mut()
        .insert(source.into(), bytes.to_vec());
    remote.directory(b"/target");
    let plan = plan_for(
        &remote,
        &[b"tree"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(
        remote.renames.borrow().as_slice(),
        [(b"/source/tree".to_vec(), b"/target/tree".to_vec())]
    );
    assert!(remote.contains(destination));
    assert!(!remote.contains(b"/source/tree"));
    let payloads = remote.payloads.borrow();
    assert!(!payloads.contains_key(source));
    assert_eq!(payloads[destination], bytes);
    assert!(remote.removals.borrow().is_empty());
    assert_eq!(record.bytes(), 0);
}

#[tokio::test]
async fn native_merge_moves_eligible_children_and_removes_the_empty_source() {
    let remote = remote_tree();
    remote.directory(b"/target");
    remote.directory(b"/target/tree");
    remote.put(b"/target/tree/retained", attributes(0o100644, 12));
    let plan = plan_for(
        &remote,
        &[b"tree"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed; 2]);
    assert_eq!(
        remote.renames.borrow().as_slice(),
        [(
            b"/source/tree/nested".to_vec(),
            b"/target/tree/nested".to_vec()
        )]
    );
    assert!(remote.contains(b"/target/tree/nested/file"));
    assert!(remote.contains(b"/target/tree/retained"));
    assert_eq!(
        remote.removals.borrow().as_slice(),
        [b"/source/tree".to_vec()]
    );
}

#[tokio::test]
async fn rejected_native_move_preserves_both_operands_without_streaming() {
    let remote = file_tree();
    remote.put(b"/target/file", attributes(0o100644, 42));
    remote.rename_fault.set(Some(RenameFault::CrossDevice));
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(event, Event::Conflict { .. }));
        Decision::Replace
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert_eq!(
        remote.entries.borrow()[b"/source/file".as_slice()].size,
        Some(7)
    );
    assert_eq!(
        remote.entries.borrow()[b"/target/file".as_slice()].size,
        Some(42)
    );
    assert!(remote.copy_routes.borrow().is_empty());
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn lost_native_rename_acknowledgement_retains_evidence_and_stops_the_job() {
    let remote = file_tree();
    remote.put(b"/source/next", attributes(0o100644, 12));
    remote.rename_fault.set(Some(RenameFault::LostReply));
    let plan = plan_for(
        &remote,
        &[b"file", b"next"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(record.entries[0].outcome, Outcome::OutcomeUnknown);
    let Some(Recovery::Sftp(evidence)) = &record.entries[0].recovery else {
        panic!("missing SFTP rename evidence")
    };
    assert_eq!(evidence.phase, SftpRecoveryPhase::NativeRename);
    assert_eq!(evidence.last_acknowledged, None);
    assert!(!remote.contains(b"/source/file"));
    assert!(remote.contains(b"/target/file"));
    assert!(remote.contains(b"/source/next"));
    assert_eq!(remote.renames.borrow().len(), 1);
    assert!(remote.copy_routes.borrow().is_empty());
}

#[tokio::test]
async fn acknowledged_same_object_noop_does_not_remove_either_name() {
    let remote = file_tree();
    remote.put(b"/target/file", attributes(0o100644, 7));
    remote.rename_fault.set(Some(RenameFault::SameObject));
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::Conflict { .. } => Decision::Replace,
            Event::Progress {
                stage: Stage::Committed,
                ..
            } => Decision::Skip,
            _ => panic!("unexpected event after native rename"),
        },
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::CopiedSourceRetained]);
    assert!(remote.contains(b"/source/file"));
    assert!(remote.contains(b"/target/file"));
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn changed_destination_after_acknowledged_rename_needs_reconciliation() {
    let remote = file_tree();
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(
            event,
            Event::Progress {
                stage: Stage::Committed,
                ..
            }
        ));
        remote.put(b"/target/file", attributes(0o100644, 109));
        Decision::Skip
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::OutcomeUnknown]);
    let Some(Recovery::Sftp(evidence)) = &record.entries[0].recovery else {
        panic!("missing acknowledged rename evidence")
    };
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::NativeRename)
    );
    assert_eq!(
        remote.entries.borrow()[b"/target/file".as_slice()].size,
        Some(109)
    );
}

#[tokio::test]
async fn unqualified_server_copy_cannot_fall_back_to_streaming() {
    let remote = file_tree();
    remote.copy_unsupported.set(true);
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert_eq!(*remote.copy_routes.borrow(), [false]);
    assert!(remote.contains(b"/source/file"));
    assert!(!remote.contains(b"/target/file"));
}

#[tokio::test]
async fn approved_streamed_move_copies_before_removal() {
    let remote = file_tree();
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpointStream,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(
            event,
            Event::Progress {
                stage: Stage::Removing,
                ..
            }
        ));
        assert!(remote.contains(b"/target/file"));
        assert!(remote.contains(b"/source/file"));
        Decision::Skip
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(*remote.copy_routes.borrow(), [true]);
    assert_eq!(
        remote.removals.borrow().as_slice(),
        [b"/source/file".to_vec()]
    );
    assert!(remote.renames.borrow().is_empty());
}

#[tokio::test]
async fn lexical_overlap_is_refused_before_conflict_or_mutation() {
    let remote = remote_tree();
    let mut plan = plan_for(
        &remote,
        &[b"tree"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/source/tree/nested"));
    let record = run(&plan, &remote, &AtomicBool::new(false), |_| {
        panic!("unexpected conflict")
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert!(record.entries[0].detail.contains("overlap"));
    assert!(!remote.contains(b"/source/tree/nested/tree"));
    assert!(remote.renames.borrow().is_empty());
    assert!(remote.copy_routes.borrow().is_empty());
}

fn file_tree() -> Remote {
    let remote = remote_tree();
    remote.directory(b"/target");
    remote.put(b"/source/file", attributes(0o100644, 7));
    remote
}
