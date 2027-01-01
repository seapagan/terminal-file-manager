use super::*;

#[tokio::test]
async fn replace_all_leaves_earlier_publication_and_keeps_both() {
    assert_cached_policy_protects_output(false, Decision::Replace).await;
    assert_cached_policy_protects_output(true, Decision::Newer).await;
}

async fn assert_cached_policy_protects_output(insensitive: bool, policy: Decision) {
    let mut remote = file_tree();
    remote.case_insensitive = insensitive;
    let name: &[u8] = if insensitive {
        b"FILE (copy 1)"
    } else {
        b"file (copy 1)"
    };
    let incoming = [b"/source/".as_slice(), name].concat();
    remote.put(b"/source/cache", attributes(0o100644, 11));
    remote.put(
        &incoming,
        FileAttributes {
            mtime: Some(44),
            ..attributes(0o100644, 42)
        },
    );
    remote.put(b"/target/file", attributes(0o100644, 99));
    remote.put(
        b"/target/cache",
        FileAttributes {
            mtime: Some(40),
            ..attributes(0o100644, 1)
        },
    );
    let plan = plan_for(
        &remote,
        &[b"file", b"cache", name],
        Operation::Move,
        SftpRoute::SameEndpointStream,
    );
    let record = run_cached_policy(&plan, &remote, policy).await;
    assert_eq!(outcomes(&record), [Outcome::Completed; 3]);
    assert_move_destinations(&remote, &record, name).await;
    assert_eq!(
        remote.stat(b"/target/file", None).await.unwrap().size,
        Some(99)
    );
    assert!(!remote.contains(b"/source/file"));
    assert!(!remote.contains(&incoming));
}

async fn run_cached_policy(plan: &Plan, remote: &Remote, policy: Decision) -> Record {
    let mut reviews = Vec::new();
    let record = run(plan, remote, &AtomicBool::new(false), |event| match event {
        Event::Conflict {
            replace_available,
            source,
            ..
        } => {
            reviews.push(replace_available);
            if source.remote_name() == Some(b"cache") {
                Decision::All(Box::new(policy.clone()))
            } else {
                Decision::KeepBoth
            }
        }
        Event::ReserveDestination(_) => Decision::Replace,
        _ => Decision::Skip,
    })
    .await;
    assert_eq!(reviews, [true, true, false]);
    record
}

async fn assert_move_destinations(remote: &Remote, record: &Record, last: &[u8]) {
    let renamed = [b"/target/".as_slice(), last, b" (copy 1)"].concat();
    for (entry, (name, size)) in record.entries.iter().zip([
        (b"/target/file (copy 1)".as_slice(), 7),
        (b"/target/cache".as_slice(), 11),
        (&renamed, 42),
    ]) {
        assert!(entry.destination_committed);
        assert_eq!(
            entry.destination.as_ref(),
            Some(&OperationPath::Sftp(remote_path(name)))
        );
        assert_eq!(remote.stat(name, None).await.unwrap().size, Some(size));
    }
}

#[tokio::test]
async fn native_move_with_checksum_cannot_rename_or_switch_routes() {
    let remote = file_tree();
    let options = Options { checksum: true };
    let mut plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    plan.sftp.as_mut().unwrap().options = options;
    let record = execute_with_transport(&plan, options, &AtomicBool::new(false), &remote, |_| {
        panic!("unexpected worker event")
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert!(record.entries[0].detail.contains("Independent SHA-256"));
    assert!(remote.contains(b"/source/file"));
    assert!(!remote.contains(b"/target/file"));
    assert_no_mutations(&remote);
}

#[tokio::test]
async fn native_move_refuses_to_replace_a_directory_with_a_file() {
    let remote = file_tree();
    remote.directory(b"/target/file");
    remote.put(b"/target/file/sentinel", attributes(0o100644, 12));
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        let Event::Conflict {
            source,
            destination,
            newer_available,
            ..
        } = event
        else {
            panic!("expected a type conflict");
        };
        assert_eq!(source.kind, EntryKind::File);
        assert!(destination.may_recurse());
        assert!(!newer_available);
        Decision::Replace
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert!(
        record.entries[0]
            .detail
            .contains("File/directory replacement unsupported")
    );
    assert!(remote.contains(b"/target/file/sentinel"));
    assert!(remote.contains(b"/source/file"));
    assert_no_mutations(&remote);
}

#[tokio::test]
async fn late_native_rename_collision_can_be_reviewed_and_skipped() {
    let remote = file_tree();
    remote.rename_fault.set(Some(RenameFault::LateCollision));
    let plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let mut conflicts = 0;
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        let Event::Conflict { destination, .. } = event else {
            panic!("expected a fresh conflict");
        };
        conflicts += 1;
        assert_eq!(destination.size, Some(42));
        Decision::Skip
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Skipped]);
    assert_eq!(conflicts, 1);
    assert_eq!(remote.renames.borrow().len(), 1);
    assert_eq!(
        remote.entries.borrow()[b"/target/file".as_slice()].size,
        Some(42)
    );
    assert!(remote.contains(b"/source/file"));
    assert!(remote.copy_routes.borrow().is_empty());
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn source_inspection_failure_after_rename_ack_preserves_uncertainty() {
    let remote = file_tree();
    remote.put(b"/source/next", attributes(0o100644, 12));
    let plan = plan_for(
        &remote,
        &[b"file", b"next"],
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
        remote
            .stat_faults
            .borrow_mut()
            .insert(b"/source/file".into(), io::ErrorKind::ConnectionReset);
        Decision::Skip
    })
    .await;

    assert_eq!(
        outcomes(&record),
        [Outcome::OutcomeUnknown, Outcome::Failed]
    );
    let Some(Recovery::Sftp(evidence)) = &record.entries[0].recovery else {
        panic!("missing rename recovery");
    };
    assert_eq!(evidence.phase, SftpRecoveryPhase::NativeRename);
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::NativeRename)
    );
    assert!(evidence.stage.is_none());
    assert!(
        record.entries[0]
            .detail
            .contains("acknowledged but its result could not be verified")
    );
    assert_eq!(remote.renames.borrow().len(), 1);
    assert!(remote.contains(b"/target/file"));
    assert!(remote.contains(b"/source/next"));
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn native_merge_retains_uninspectable_child_and_moves_independent_sibling() {
    let remote = remote_tree();
    remote.directory(b"/target");
    remote.directory(b"/target/tree");
    remote.put(b"/source/tree/blocked", attributes(0o100644, 25));
    remote.directory(b"/source/tree/.");
    remote.directory(b"/source/tree/..");
    remote.stat_faults.borrow_mut().insert(
        b"/source/tree/blocked".into(),
        io::ErrorKind::PermissionDenied,
    );
    let plan = plan_for(
        &remote,
        &[b"tree"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(
        outcomes(&record),
        [Outcome::Failed, Outcome::Completed, Outcome::Changed]
    );
    assert_eq!(
        record.entries[0].source,
        OperationPath::Sftp(remote_path(b"/source/tree/blocked"))
    );
    assert!(
        record.entries[2]
            .detail
            .contains("source directory retained")
    );
    assert!(remote.contains(b"/source/tree/blocked"));
    assert!(!remote.contains(b"/target/tree/blocked"));
    assert!(remote.contains(b"/target/tree/nested/file"));
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn cancellation_after_streamed_commit_retains_source_and_stops_later_roots() {
    let remote = file_tree();
    remote.put(b"/source/next", attributes(0o100644, 12));
    let cancel = AtomicBool::new(false);
    let plan = plan_for(
        &remote,
        &[b"file", b"next"],
        Operation::Move,
        SftpRoute::SameEndpointStream,
    );
    let record = run(&plan, &remote, &cancel, |event| {
        assert!(matches!(
            event,
            Event::Progress {
                stage: Stage::Removing,
                ..
            }
        ));
        assert!(remote.contains(b"/target/file"));
        cancel.store(true, Ordering::Relaxed);
        Decision::Skip
    })
    .await;

    assert_eq!(
        outcomes(&record),
        [Outcome::CopiedSourceRetained, Outcome::Cancelled]
    );
    assert_eq!(*remote.copy_routes.borrow(), [true]);
    assert!(remote.contains(b"/source/file"));
    assert!(remote.contains(b"/source/next"));
    assert!(!remote.contains(b"/target/next"));
    assert!(remote.removals.borrow().is_empty());
    assert!(remote.renames.borrow().is_empty());
}

#[tokio::test]
async fn native_move_preserves_raw_symlink_target_without_following_it() {
    let remote = file_tree();
    let target = SftpString::from(b"../dangling-\xff".as_slice());
    remote.put(
        b"/source/link",
        attributes(0o120777, target.as_bytes().len() as u64),
    );
    remote
        .links
        .borrow_mut()
        .insert(b"/source/link".into(), target.clone());
    let plan = plan_for(
        &remote,
        &[b"link"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(record.entries[0].kind, EntryKind::Link);
    assert_eq!(
        remote.links.borrow().get(b"/target/link".as_slice()),
        Some(&target)
    );
    assert!(!remote.contains(b"/source/link"));
    assert!(remote.removals.borrow().is_empty());
    assert!(remote.copy_routes.borrow().is_empty());
}

fn assert_no_mutations(remote: &Remote) {
    assert!(remote.renames.borrow().is_empty());
    assert!(remote.copy_routes.borrow().is_empty());
    assert!(remote.publications.borrow().is_empty());
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn same_path_is_rejected_before_a_conflict_prompt() {
    let remote = file_tree();
    let mut plan = plan_for(
        &remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/source"));
    let record = run(&plan, &remote, &AtomicBool::new(false), |_| {
        panic!("same-path operation must not open a conflict prompt")
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert!(
        record.entries[0]
            .detail
            .contains("source and destination overlap")
    );
    assert!(remote.contains(b"/source/file"));
    assert_no_mutations(&remote);
}

#[tokio::test]
async fn remote_routes_without_an_approved_connection_keep_exact_paths() {
    let remote = file_tree();
    for route in [
        SftpRoute::SameEndpoint,
        SftpRoute::SameEndpointStream,
        SftpRoute::Relay,
    ] {
        let plan = plan_for(&remote, &[b"file"], Operation::Move, route);
        let record = execute(
            &plan,
            Options::default(),
            &AtomicBool::new(false),
            &[],
            |_| panic!("no work may start without an approved route and connection"),
        )
        .await;
        assert_eq!(outcomes(&record), [Outcome::Failed]);
        assert_eq!(
            record.entries[0].source,
            OperationPath::Sftp(remote_path(b"/source/file"))
        );
        assert_eq!(
            record.entries[0].destination,
            Some(OperationPath::Sftp(remote_path(b"/target/file")))
        );
        assert!(
            record.entries[0]
                .detail
                .contains("route or connection unavailable")
        );
        assert!(record.entries[0].recovery.is_none());
    }
}

#[tokio::test]
async fn lost_directory_create_reply_stops_traversal_and_keeps_both_paths() {
    let remote = file_tree();
    remote.lose_mkdir_reply.set(true);
    let plan = plan_for(
        &remote,
        &[b"tree", b"file"],
        Operation::Copy,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(
        outcomes(&record),
        [Outcome::OutcomeUnknown, Outcome::Failed]
    );
    let first = &record.entries[0];
    let Some(Recovery::Sftp(evidence)) = &first.recovery else {
        panic!("missing directory creation recovery");
    };
    assert_eq!(evidence.phase, SftpRecoveryPhase::DirectoryCreation);
    assert_eq!(evidence.last_acknowledged, None);
    assert!(!first.created_directory);
    assert!(remote.contains(b"/source/tree/nested/file"));
    assert!(remote.contains(b"/target/tree"));
    assert!(!remote.contains(b"/target/tree/nested"));
    assert!(!remote.contains(b"/target/file"));
    assert_no_mutations(&remote);
}

#[tokio::test]
async fn transport_loss_inspecting_a_listed_child_stops_its_siblings() {
    let remote = file_tree();
    remote.directory(b"/target/tree");
    remote.put(b"/source/tree/blocked", attributes(0o100644, 25));
    remote.stat_faults.borrow_mut().insert(
        b"/source/tree/blocked".into(),
        io::ErrorKind::ConnectionReset,
    );
    let plan = plan_for(
        &remote,
        &[b"tree"],
        Operation::Move,
        SftpRoute::SameEndpoint,
    );
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Failed, Outcome::Changed]);
    assert_eq!(
        record.entries[0].source,
        OperationPath::Sftp(remote_path(b"/source/tree/blocked"))
    );
    assert!(remote.contains(b"/source/tree/nested/file"));
    assert!(!remote.contains(b"/target/tree/nested"));
    assert_no_mutations(&remote);
}

#[tokio::test]
async fn copy_refuses_file_directory_replacement_in_either_direction() {
    for source_directory in [false, true] {
        let remote = file_tree();
        let name: &[u8] = if source_directory {
            remote.put(b"/target/tree", attributes(0o100644, 42));
            b"tree"
        } else {
            remote.directory(b"/target/file");
            remote.put(b"/target/file/sentinel", attributes(0o100644, 42));
            b"file"
        };
        let plan = plan_for(&remote, &[name], Operation::Copy, SftpRoute::SameEndpoint);
        let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
            assert!(matches!(
                event,
                Event::Conflict {
                    replace_available: true,
                    newer_available: false,
                    ..
                }
            ));
            Decision::Replace
        })
        .await;

        assert_eq!(outcomes(&record), [Outcome::Failed]);
        assert!(record.entries[0].detail.contains("replacement unsupported"));
        assert!(remote.contains(b"/source/tree/nested/file"));
        let sentinel: &[u8] = if source_directory {
            b"/target/tree"
        } else {
            b"/target/file/sentinel"
        };
        assert_eq!(remote.entries.borrow()[sentinel].size, Some(42));
        assert_no_mutations(&remote);
    }
}

#[path = "guards.rs"]
mod guards;
