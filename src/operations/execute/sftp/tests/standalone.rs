use super::*;
use std::sync::Arc;

#[tokio::test]
async fn standalone_creation_records_the_exact_path_without_touching_existing_entries() {
    for (operation, mode, created_directory) in [
        (Operation::CreateFile, 0o100600, false),
        (Operation::Mkdir, 0o40755, true),
    ] {
        let remote = remote_tree();
        remote.directory(b"/target");
        remote.put(b"/target/sentinel", attributes(0o100644, 23));
        let mut plan =
            fixture::same_endpoint(&remote, &[b"tree"], operation, SftpRoute::Standalone);
        plan.operands.clear();
        plan.incoming_name = Some("new".into());
        let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

        assert_eq!(outcomes(&record), [Outcome::Completed]);
        let result = &record.entries[0];
        assert_eq!(
            result.destination,
            Some(OperationPath::Sftp(remote_path(b"/target/new")))
        );
        assert_eq!(result.created_directory, created_directory);
        assert_eq!(
            remote.entries.borrow()[b"/target/new".as_slice()].permissions,
            Some(mode)
        );
        assert_eq!(
            remote.entries.borrow()[b"/target/sentinel".as_slice()].size,
            Some(23)
        );

        let repeated = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
        assert_eq!(outcomes(&repeated), [Outcome::Changed]);
        assert!(remote.contains(b"/target/new"));
    }
}

#[tokio::test]
async fn unstarted_creation_reports_the_approved_path_and_kind() {
    let remote = remote_tree();
    for (operation, kind) in [
        (Operation::CreateFile, EntryKind::File),
        (Operation::Mkdir, EntryKind::Directory),
    ] {
        let mut plan =
            fixture::same_endpoint(&remote, &[b"tree"], operation, SftpRoute::Standalone);
        plan.operands.clear();
        plan.incoming_name = Some("new".into());
        let cancelled = run(&plan, &remote, &AtomicBool::new(true), no_conflict).await;
        let rejected = queue::unsuccessful(&plan, Outcome::Failed, "Connection closed");
        for (record, outcome) in [(cancelled, Outcome::Cancelled), (rejected, Outcome::Failed)] {
            let [entry] = record.entries.as_slice() else {
                panic!("expected one creation")
            };
            assert_eq!(entry.kind, kind);
            assert_eq!(entry.outcome, outcome);
            assert_eq!(
                entry.source,
                OperationPath::Sftp(remote_path(b"/target/new"))
            );
            assert_eq!(entry.destination.as_ref(), Some(&entry.source));
        }
        assert!(!remote.contains(b"/target/new"));
    }
}

#[tokio::test]
async fn standalone_chmod_verifies_scope_and_preserves_file_contents() {
    let remote = remote_tree();
    let source = b"/source/file";
    remote.put(source, attributes(0o100000, 42));
    let mut plan = fixture::same_endpoint(
        &remote,
        &[b"file"],
        Operation::Permissions(0o640),
        SftpRoute::Standalone,
    );
    plan.sftp.as_mut().unwrap().destination = None;
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    let attrs = remote.entries.borrow()[source.as_slice()].clone();
    assert_eq!(attrs.permissions, Some(0o100640));
    assert_eq!(attrs.size, Some(42));
    assert!(remote.removals.borrow().is_empty());

    let repeated = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
    assert_eq!(outcomes(&repeated), [Outcome::Changed]);
}

#[tokio::test]
async fn standalone_rename_uses_normal_conflict_policy_and_preserves_skipped_source() {
    let mut remote = remote_tree();
    remote.put(b"/source/file", attributes(0o100644, 23));
    let target = b"/source/renamed".as_slice();
    remote.put(target, attributes(0o100644, 42));
    remote.payloads.get_mut().insert(target.into(), vec![1; 42]);
    let mut plan = fixture::same_endpoint(
        &remote,
        &[b"file"],
        Operation::Rename,
        SftpRoute::Standalone,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/source"));
    plan.incoming_name = Some("renamed".into());

    let skipped = run(&plan, &remote, &AtomicBool::new(false), |event| {
        let Event::Conflict {
            paths: Some(paths), ..
        } = event
        else {
            panic!("expected endpoint-qualified conflict");
        };
        assert_eq!(
            *paths,
            [
                OperationPath::Sftp(remote_path(b"/source/file")),
                OperationPath::Sftp(remote_path(target)),
            ]
        );
        Decision::Skip
    })
    .await;
    assert_eq!(outcomes(&skipped), [Outcome::Skipped]);
    assert!(remote.contains(b"/source/file"));
    assert!(remote.renames.borrow().is_empty());
    assert_eq!(remote.payloads.borrow()[target], [1; 42]);

    let replaced = run(&plan, &remote, &AtomicBool::new(false), |_| {
        Decision::Replace
    })
    .await;
    assert_eq!(outcomes(&replaced), [Outcome::Completed]);
    assert_eq!(remote.entries.borrow()[target].size, Some(23));
    assert!(!remote.payloads.borrow().contains_key(target));
    assert!(!remote.contains(b"/source/file"));
}

async fn deletion_plan(remote: &Remote, cancel: &AtomicBool) -> Plan {
    let mut plan =
        fixture::same_endpoint(remote, &[b"tree"], Operation::Delete, SftpRoute::Standalone);
    plan.sftp.as_mut().unwrap().destination = None;
    plan.preview = Some(
        crate::operations::Preview::capture_sftp(&plan, remote, cancel)
            .await
            .unwrap(),
    );
    plan
}

#[tokio::test]
async fn deletion_records_exact_approved_order_and_leaves_symlink_target() {
    let remote = remote_tree();
    remote.put(b"/source/sentinel", attributes(0o100644, 42));
    let symlink = b"/source/tree/link";
    remote.put(symlink, attributes(0o120777, 11));
    remote
        .links
        .borrow_mut()
        .insert(symlink.to_vec(), b"../sentinel".as_slice().into());
    let cancel = AtomicBool::new(false);
    let plan = deletion_plan(&remote, &cancel).await;

    let record = run(&plan, &remote, &cancel, no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed; 4]);
    assert_eq!(
        (record.completed_files(), record.completed_directories()),
        (2, 2)
    );
    assert_eq!(
        *remote.removals.borrow(),
        [
            symlink.as_slice(),
            b"/source/tree/nested/file",
            b"/source/tree/nested",
            b"/source/tree",
        ]
    );
    assert!(remote.contains(b"/source/sentinel"));
}

#[tokio::test]
async fn deletion_counts_an_empty_directory_but_not_its_retained_parent() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut remote = remote_tree();
    remote
        .entries
        .borrow_mut()
        .remove(b"/source/tree/nested/file".as_slice());
    remote.cancel_at_remove = Some(Arc::clone(&cancel));
    let plan = deletion_plan(&remote, &cancel).await;
    let record = run(&plan, &remote, &cancel, no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed, Outcome::Cancelled]);
    assert_eq!(
        (record.completed_files(), record.completed_directories()),
        (0, 1)
    );
    assert!(!remote.contains(b"/source/tree/nested"));
    assert!(remote.contains(b"/source/tree"));
}

#[tokio::test]
async fn deletion_refuses_a_changed_inventory_and_a_missing_preview() {
    let remote = remote_tree();
    let cancel = AtomicBool::new(false);
    let mut plan = deletion_plan(&remote, &cancel).await;
    remote.put(b"/source/tree/new", attributes(0o100644, 0));

    let changed = run(&plan, &remote, &cancel, no_conflict).await;
    assert_eq!(outcomes(&changed), [Outcome::Changed]);
    assert!(remote.removals.borrow().is_empty());

    plan.preview = None;
    let unapproved = run(&plan, &remote, &cancel, no_conflict).await;
    assert_eq!(outcomes(&unapproved), [Outcome::Failed]);
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn deletion_preflights_all_roots_before_removing_the_first() {
    for kind in [
        io::ErrorKind::BrokenPipe,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::NotFound,
    ] {
        let remote = remote_tree();
        remote.put(b"/source/first", attributes(0o100644, 3));
        remote.put(b"/source/second", attributes(0o100644, 6));
        let mut plan = fixture::same_endpoint(
            &remote,
            &[b"first", b"second"],
            Operation::Delete,
            SftpRoute::Standalone,
        );
        plan.sftp.as_mut().unwrap().destination = None;
        let cancel = AtomicBool::new(false);
        plan.preview = Some(
            crate::operations::Preview::capture_sftp(&plan, &remote, &cancel)
                .await
                .unwrap(),
        );
        remote
            .stat_faults
            .borrow_mut()
            .insert(b"/source/second".to_vec(), kind);

        let record = run(&plan, &remote, &cancel, no_conflict).await;
        let expected = if kind == io::ErrorKind::NotFound {
            Outcome::Changed
        } else {
            Outcome::Failed
        };
        assert_eq!(outcomes(&record), [expected; 2]);
        assert!(remote.removals.borrow().is_empty());
        assert!(remote.contains(b"/source/first"));
        assert!(remote.contains(b"/source/second"));
    }
}

#[tokio::test]
async fn deletion_preserves_the_parent_and_exact_child_recovery_after_a_lost_reply() {
    let remote = remote_tree();
    let cancel = AtomicBool::new(false);
    let plan = deletion_plan(&remote, &cancel).await;
    remote.lose_remove_reply.set(true);

    let record = run(&plan, &remote, &cancel, no_conflict).await;

    assert_eq!(
        outcomes(&record),
        [Outcome::OutcomeUnknown, Outcome::Failed]
    );
    let child = &record.entries[0];
    let child_path = b"/source/tree/nested/file";
    assert_eq!(child.source, OperationPath::Sftp(remote_path(child_path)));
    let Some(Recovery::Sftp(evidence)) = child.recovery.as_ref() else {
        panic!("Missing recovery evidence for the unacknowledged deletion");
    };
    assert_eq!(evidence.phase, SftpRecoveryPhase::PermanentDeletion);
    assert_eq!(evidence.last_acknowledged, None);
    assert_eq!(*remote.removals.borrow(), [child_path.as_slice()]);
    assert!(remote.contains(b"/source/tree/nested"));
    assert!(remote.contains(b"/source/tree"));
}

#[tokio::test]
async fn mkdir_with_lost_acknowledgement_keeps_the_directory_and_recovery_path() {
    let remote = remote_tree();
    remote.directory(b"/target");
    remote.lose_mkdir_reply.set(true);
    let mut plan =
        fixture::same_endpoint(&remote, &[b"tree"], Operation::Mkdir, SftpRoute::Standalone);
    plan.operands.clear();
    plan.incoming_name = Some("new".into());

    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::OutcomeUnknown]);
    let entry = &record.entries[0];
    let created_path = b"/target/new";
    assert_eq!(entry.source, OperationPath::Sftp(remote_path(created_path)));
    assert!(!entry.created_directory);
    let Some(Recovery::Sftp(evidence)) = entry.recovery.as_ref() else {
        panic!("Missing recovery evidence for the unacknowledged directory creation");
    };
    assert_eq!(evidence.phase, SftpRecoveryPhase::DirectoryCreation);
    assert_eq!(evidence.last_acknowledged, None);
    assert!(remote.contains(created_path));
}

#[tokio::test]
async fn deletion_cancellation_after_a_child_acknowledgement_retries_the_remaining_subtree() {
    let (remote, mut retry) = cancel_deletion_after_child().await;
    let cancel = AtomicBool::new(false);
    retry.preview = Some(
        crate::operations::Preview::capture_sftp(&retry, &remote, &cancel)
            .await
            .unwrap(),
    );

    let record = run(&retry, &remote, &cancel, no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed, Outcome::Completed]);
    assert_eq!(
        *remote.removals.borrow(),
        [
            b"/source/tree/nested/file".as_slice(),
            b"/source/tree/nested",
            b"/source/tree",
        ]
    );
    assert!(!remote.contains(b"/source/tree"));
}

#[tokio::test]
async fn deletion_retry_refuses_a_recreated_path_from_the_completed_attempt() {
    let (remote, retry) = cancel_deletion_after_child().await;
    let child = b"/source/tree/nested/file";
    remote.put(child, attributes(0o100600, 31));

    let error = crate::operations::Preview::capture_sftp(&retry, &remote, &AtomicBool::new(false))
        .await
        .expect_err("retry requires a new operation for the recreated path");

    assert_eq!(error.outcome, Outcome::Changed);
    assert!(error.detail.contains("Previously deleted"));
    assert_eq!(*remote.removals.borrow(), [child.as_slice()]);
    assert_eq!(remote.entries.borrow()[child.as_slice()].size, Some(31));
}

async fn cancel_deletion_after_child() -> (Remote, Plan) {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut remote = remote_tree();
    remote.cancel_at_remove = Some(Arc::clone(&cancel));
    let plan = deletion_plan(&remote, &cancel).await;
    let record = run(&plan, &remote, &cancel, no_conflict).await;
    assert_eq!(
        outcomes(&record),
        [Outcome::Completed, Outcome::Cancelled, Outcome::Cancelled]
    );
    assert!(remote.contains(b"/source/tree/nested"));
    remote.cancel_at_remove = None;
    (remote, plan.retry(&record).unwrap())
}

#[tokio::test]
async fn standalone_rename_refuses_directory_replacement() {
    let remote = remote_tree();
    remote.directory(b"/source/other");
    remote.put(b"/source/other/sentinel", attributes(0o100644, 42));
    let mut plan = fixture::same_endpoint(
        &remote,
        &[b"tree"],
        Operation::Rename,
        SftpRoute::Standalone,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/source"));
    plan.incoming_name = Some("other".into());

    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(event, Event::Conflict { .. }));
        Decision::Replace
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert!(remote.renames.borrow().is_empty());
    assert!(remote.contains(b"/source/other/sentinel"));
    assert!(remote.contains(b"/source/tree/nested/file"));
}

#[tokio::test]
async fn mkdir_reports_acknowledged_creation_with_unverified_directory() {
    let remote = remote_tree();
    remote.directory(b"/target");
    remote.replace_created_dir.set(true);
    let mut plan =
        fixture::same_endpoint(&remote, &[b"tree"], Operation::Mkdir, SftpRoute::Standalone);
    plan.operands.clear();
    plan.incoming_name = Some("new".into());

    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Changed]);
    let entry = &record.entries[0];
    assert!(entry.created_directory && entry.destination_committed);
    let Some(Recovery::Sftp(evidence)) = &entry.recovery else {
        panic!("Expected recovery evidence after acknowledged MKDIR");
    };
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::DirectoryCreation)
    );
    assert_eq!(
        remote.entries.borrow()[b"/target/new".as_slice()].size,
        Some(31)
    );
    assert_eq!(evidence.receipt.last_acknowledged, Some(SftpRequest::Mkdir));
    assert_eq!(
        evidence.receipt.issues,
        [(
            SftpRequest::InspectDirectory,
            crate::ssh::SftpRequestIssue::ObservationFailed
        ),]
    );
    assert!(plan.retry_eligibility(&record).is_err());
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn recursive_mkdir_preserves_acknowledged_creation_when_inspection_does_not_match() {
    let remote = remote_tree();
    remote.directory(b"/target");
    remote.replace_created_dir.set(true);
    let plan = fixture::same_endpoint(
        &remote,
        &[b"tree"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Changed]);
    let entry = &record.entries[0];
    assert!(entry.created_directory && entry.destination_committed);
    let Some(Recovery::Sftp(evidence)) = &entry.recovery else {
        panic!("Expected receipt for acknowledged recursive creation");
    };
    assert_eq!(evidence.receipt.last_acknowledged, Some(SftpRequest::Mkdir));
    assert_eq!(
        evidence.receipt.issues,
        [(
            SftpRequest::InspectDirectory,
            crate::ssh::SftpRequestIssue::ObservationFailed
        ),]
    );
    assert!(remote.contains(b"/source/tree/nested/file"));
    assert!(!remote.contains(b"/target/tree/nested"));
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn chmod_recovery_distinguishes_a_lost_reply_from_failed_readback() {
    for (operation, acknowledged) in [
        (SftpRequest::Fsetstat, None),
        (
            SftpRequest::InspectPermissions,
            Some(SftpRecoveryPhase::PermissionChange),
        ),
    ] {
        let remote = remote_tree();
        remote.put(b"/source/file", attributes(0o100640, 42));
        remote.lose_chmod_evidence.set(Some(operation));
        let mut plan = fixture::same_endpoint(
            &remote,
            &[b"file"],
            Operation::Permissions(0o600),
            SftpRoute::Standalone,
        );
        plan.sftp.as_mut().unwrap().destination = None;

        let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

        assert_eq!(outcomes(&record), [Outcome::OutcomeUnknown]);
        let entry = &record.entries[0];
        let Some(Recovery::Sftp(evidence)) = &entry.recovery else {
            panic!("Expected recovery evidence for chmod");
        };
        assert_eq!(evidence.phase, SftpRecoveryPhase::PermissionChange);
        assert_eq!(evidence.last_acknowledged, acknowledged);
        assert_eq!(
            entry.source,
            OperationPath::Sftp(remote_path(b"/source/file"))
        );
        assert!(remote.removals.borrow().is_empty());
    }
}

#[tokio::test]
async fn standalone_rename_reviews_a_late_collision_and_preserves_its_contents() {
    let remote = remote_tree();
    remote.put(b"/source/file", attributes(0o100644, 23));
    remote.rename_fault.set(Some(RenameFault::LateCollision));
    let mut plan = fixture::same_endpoint(
        &remote,
        &[b"file"],
        Operation::Rename,
        SftpRoute::Standalone,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/source"));
    plan.incoming_name = Some("renamed".into());
    let alternate = OperationPath::Sftp(remote_path(b"/source/renamed (copy 1)"));

    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::Conflict { destination, .. } => {
                assert_eq!(destination.size, Some(42));
                Decision::KeepBoth
            }
            Event::ReserveDestination(path) => {
                assert_eq!(path, alternate);
                Decision::Replace
            }
            _ => Decision::Skip,
        },
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(record.entries[0].destination, Some(alternate));
    assert_eq!(
        remote.entries.borrow()[b"/source/renamed".as_slice()].size,
        Some(42)
    );
    assert_eq!(
        remote.entries.borrow()[b"/source/renamed (copy 1)".as_slice()].size,
        Some(23)
    );
    assert!(!remote.contains(b"/source/file"));
}
