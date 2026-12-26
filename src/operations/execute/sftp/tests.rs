use super::*;

mod aliases;
#[cfg(unix)]
mod depth;
mod destination_name;
use std::io::Write;

mod fixture;
use fixture::*;
mod native;
mod retry;
#[cfg(windows)]
pub(crate) use native::native_compressed_upload;
pub(crate) use native::{native_case_only_rename, native_recursive_collision};
mod same_endpoint;
mod transfer_boundaries;
mod trash;

#[tokio::test]
async fn recursive_download_removes_children_before_their_parents() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    #[cfg(unix)]
    let default_mode = {
        let reference = local.path().join("ordinary-directory");
        fs::create_dir(&reference).unwrap();
        let mode = crate::fs::inspect(&reference).mode.unwrap() & 0o777;
        fs::remove_dir(reference).unwrap();
        mode
    };
    remote.put(b"/source/tree", attributes(0o40700, 0));
    remote.put(b"/source/tree/nested", attributes(0o40550, 0));
    let plan = download(&remote, local.path(), &[b"tree"]);
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed; 3]);
    assert_eq!(
        fs::read(local.path().join("tree/nested/file")).unwrap(),
        b"payload"
    );
    assert!(
        record.entries[1..]
            .iter()
            .all(|entry| entry.created_directory)
    );
    #[cfg(unix)]
    for directory in ["tree", "tree/nested"] {
        assert_eq!(
            crate::fs::inspect(&local.path().join(directory))
                .mode
                .unwrap()
                & 0o777,
            default_mode
        );
    }
    assert!(
        record.entries[1..]
            .iter()
            .all(|entry| entry.detail.is_empty())
    );
    assert_eq!(
        *remote.removals.borrow(),
        [
            b"/source/tree/nested/file".to_vec(),
            b"/source/tree/nested".to_vec(),
            b"/source/tree".to_vec()
        ]
    );
}

#[tokio::test]
async fn recursive_upload_creates_remote_directories_and_removes_native_sources() {
    let local = tempfile::tempdir().unwrap();
    let tree = local.path().join("tree");
    fs::create_dir_all(tree.join("nested")).unwrap();
    fs::write(tree.join("nested/file"), b"payload").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&tree, fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(tree.join("nested"), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let remote = Remote::default();
    remote.directory(b"/");
    remote.directory(b"/target");
    let plan = upload(&tree, Operation::Move);
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed; 3]);
    assert!(remote.contains(b"/target/tree/nested/file"));
    #[cfg(unix)]
    {
        let entries = remote.entries.borrow();
        assert_eq!(
            entries[b"/target/tree".as_slice()].permissions,
            Some(0o40750)
        );
        assert_eq!(
            entries[b"/target/tree/nested".as_slice()].permissions,
            Some(0o40700)
        );
    }
    assert!(!tree.exists());
}

#[tokio::test]
async fn retry_of_partial_download_skips_committed_leaf_when_merging_again() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/tree/skipped", attributes(0o100644, 7));
    let tree = local.path().join("tree");
    fs::create_dir(&tree).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&tree, fs::Permissions::from_mode(0o710)).unwrap();
    }
    fs::write(tree.join("skipped"), b"sentinel").unwrap();
    let mut plan = download(&remote, local.path(), &[b"tree"]);
    plan.operation = Operation::Copy;
    let cancel = AtomicBool::new(false);

    let first = run(&plan, &remote, &cancel, |_| Decision::Skip).await;
    assert_eq!(
        outcomes(&first),
        [
            Outcome::Completed,
            Outcome::Completed,
            Outcome::Skipped,
            Outcome::Changed
        ]
    );
    assert_eq!(fs::read(tree.join("skipped")).unwrap(), b"sentinel");
    assert!(!first.entries.last().unwrap().created_directory);
    let retry = plan.retry(&first).unwrap();
    let second = run(&retry, &remote, &cancel, |_| Decision::Replace).await;

    assert_eq!(outcomes(&second), [Outcome::Completed; 2]);
    assert_eq!(fs::read(tree.join("skipped")).unwrap(), b"payload");
    #[cfg(unix)]
    assert_eq!(crate::fs::inspect(&tree).mode.unwrap() & 0o777, 0o710);
    assert_eq!(
        *remote.publications.borrow(),
        [
            OperationPath::Local(tree.join("nested/file")),
            OperationPath::Local(tree.join("skipped")),
        ]
    );
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn a_late_collision_goes_back_to_conflict_review_and_keeps_both() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/file", attributes(0o100644, 7));
    remote.collide_once.set(true);
    let plan = download(&remote, local.path(), &[b"file"]);
    let alternate = OperationPath::Local(local.path().join("file (copy 1)"));
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::Conflict { .. } => Decision::KeepBoth,
            Event::ReserveDestination(path) => {
                assert_eq!(path, alternate);
                Decision::Replace
            }
            _ => Decision::Skip,
        },
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(record.entries[0].destination.as_ref(), Some(&alternate));
    assert_eq!(record.entries[0].bytes, 7);
    assert_eq!(fs::read(local.path().join("file")).unwrap(), b"contender");
    assert_eq!(fs::read(alternate.as_local().unwrap()).unwrap(), b"payload");
    assert!(!remote.contains(b"/source/file"));
}

#[tokio::test]
async fn source_changed_during_conflict_review_is_never_published() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/file", attributes(0o100644, 7));
    let target = local.path().join("file");
    fs::write(&target, b"sentinel").unwrap();
    let plan = download(&remote, local.path(), &[b"file"]);

    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(event, Event::Conflict { .. }));
        remote.put(b"/source/file", attributes(0o100644, 20));
        Decision::Replace
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Changed]);
    assert!(
        record.entries[0]
            .detail
            .contains("SFTP source changed since approval")
    );
    assert_eq!(fs::read(target).unwrap(), b"sentinel");
    assert!(remote.publications.borrow().is_empty());
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn changed_committed_destination_retains_the_move_source() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/file", attributes(0o100644, 7));
    let target = local.path().join("file");
    let plan = download(&remote, local.path(), &[b"file"]);

    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(
            event,
            Event::Progress {
                stage: Stage::Removing,
                ..
            }
        ));
        fs::write(&target, b"externally changed").unwrap();
        Decision::Skip
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::CopiedSourceRetained]);
    assert_eq!(record.entries[0].bytes, 7);
    assert!(record.entries[0].recovery.is_none());
    assert_eq!(fs::read(target).unwrap(), b"externally changed");
    assert!(remote.contains(b"/source/file"));
    assert!(remote.removals.borrow().is_empty());
    assert!(plan.retry(&record).is_err());
}

#[tokio::test]
async fn cancel_conflict_stops_later_roots_before_publication() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/first", attributes(0o100644, 7));
    remote.put(b"/source/second", attributes(0o100644, 7));
    let plan = download(&remote, local.path(), &[b"first", b"second"]);
    let cancel = AtomicBool::new(false);
    fs::write(local.path().join("first"), b"sentinel").unwrap();

    let record = run(&plan, &remote, &cancel, |event| {
        assert!(matches!(event, Event::Conflict { .. }));
        Decision::Cancel
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Cancelled; 2]);
    assert!(cancel.load(Ordering::Relaxed));
    assert!(remote.publications.borrow().is_empty());
    assert!(remote.removals.borrow().is_empty());
    assert_eq!(fs::read(local.path().join("first")).unwrap(), b"sentinel");
}

#[tokio::test]
async fn cancellation_during_removal_waits_for_successful_acknowledgement() {
    let local = tempfile::tempdir().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut remote = remote_tree();
    remote.cancel_at_remove = Some(Arc::clone(&cancel));
    remote.put(b"/source/first", attributes(0o100644, 7));
    remote.put(b"/source/second", attributes(0o100644, 7));
    let plan = download(&remote, local.path(), &[b"first", b"second"]);

    let record = tokio::time::timeout(
        Duration::from_secs(2),
        run(&plan, &remote, &cancel, no_conflict),
    )
    .await
    .expect("sent removal must drain after cancellation");

    assert_eq!(outcomes(&record), [Outcome::Completed, Outcome::Cancelled]);
    assert!(!remote.contains(b"/source/first"));
    assert!(remote.contains(b"/source/second"));
    assert_eq!(fs::read(local.path().join("first")).unwrap(), b"payload");
    assert!(!local.path().join("second").exists());
}

#[tokio::test]
async fn lost_removal_reply_records_publication_and_blocks_retry() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.lose_remove_reply.set(true);
    remote.put(b"/source/first", attributes(0o100644, 7));
    remote.put(b"/source/second", attributes(0o100644, 7));
    let plan = download(&remote, local.path(), &[b"first", b"second"]);
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(
        outcomes(&record),
        [Outcome::OutcomeUnknown, Outcome::Failed]
    );
    let recovery = match record.entries[0].recovery.as_ref().unwrap() {
        Recovery::Sftp(recovery) => recovery,
        other => panic!("unexpected recovery: {other:?}"),
    };
    assert_eq!(recovery.phase, SftpRecoveryPhase::SourceRemoval);
    assert_eq!(
        recovery.last_acknowledged,
        Some(SftpRecoveryPhase::Publication)
    );
    assert_eq!(recovery.writer, SftpWriterState::Absent);
    assert_eq!(recovery.acknowledged_bytes, 7);
    assert_eq!(fs::read(local.path().join("first")).unwrap(), b"payload");
    assert!(!remote.contains(b"/source/first"));
    assert!(remote.contains(b"/source/second"));
    assert!(!local.path().join("second").exists());
    assert!(
        plan.retry(&record)
            .unwrap_err()
            .to_string()
            .contains("reconcile before retry")
    );
}

#[tokio::test]
async fn keep_both_upload_skips_occupied_names_and_honours_a_denied_claim() {
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("file");
    fs::write(&source, b"payload").unwrap();
    let remote = Remote::default();
    remote.directory(b"/");
    remote.directory(b"/target");
    remote.put(b"/target/file", attributes(0o100644, 25));
    remote.put(b"/target/file (copy 1)", attributes(0o100644, 31));
    let plan = upload(&source, Operation::Move);

    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::Conflict { .. } => Decision::KeepBoth,
            Event::ReserveDestination(path) => {
                assert_eq!(
                    path,
                    OperationPath::Sftp(remote_path(b"/target/file (copy 2)"))
                );
                Decision::Skip
            }
            _ => panic!("unexpected event: {event:?}"),
        },
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::Changed]);
    assert!(record.entries[0].detail.contains("claimed by another job"));
    assert!(remote.publications.borrow().is_empty());
    assert!(!remote.contains(b"/target/file (copy 2)"));
    assert_eq!(fs::read(source).unwrap(), b"payload");
}

#[tokio::test]
async fn newer_for_all_uses_each_sources_age() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/older", attributes(0o100644, 7));
    let mut newer = attributes(0o100644, 7);
    newer.mtime = Some(44);
    remote.put(b"/source/newer", newer);
    for name in ["older", "newer"] {
        let file = fs::File::create(local.path().join(name)).unwrap();
        (&file).write_all(b"sentinel").unwrap();
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(43))
            .unwrap();
    }
    let plan = download(&remote, local.path(), &[b"older", b"newer"]);
    let mut conflicts = 0;
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        if let Event::Conflict {
            newer_available, ..
        } = event
        {
            assert!(newer_available);
            conflicts += 1;
            return Decision::All(Box::new(Decision::Newer));
        }
        Decision::Skip
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Skipped, Outcome::Completed]);
    assert_eq!(conflicts, 1);
    assert_eq!(fs::read(local.path().join("older")).unwrap(), b"sentinel");
    assert_eq!(fs::read(local.path().join("newer")).unwrap(), b"payload");
    assert!(remote.contains(b"/source/older"));
    assert!(!remote.contains(b"/source/newer"));
}

#[tokio::test]
async fn missing_approved_connection_preserves_the_exact_unstarted_operand() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    let plan = download(&remote, local.path(), &[b"tree"]);
    let record = execute(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &[],
        |_| {
            panic!("no transfer should start without the approved lease");
        },
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::Failed]);
    assert_eq!(
        record.entries[0].source,
        OperationPath::Sftp(remote_path(b"/source/tree"))
    );
    assert!(record.entries[0].detail.contains("connection unavailable"));
    assert!(!local.path().join("tree").exists());
}

#[tokio::test]
async fn changed_source_after_upload_retains_both_the_new_source_and_committed_copy() {
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("file");
    fs::write(&source, b"payload").unwrap();
    let remote = Remote::default();
    remote.directory(b"/");
    remote.directory(b"/target");
    let plan = upload(&source, Operation::Move);

    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(
            event,
            Event::Progress {
                stage: Stage::Removing,
                ..
            }
        ));
        fs::write(&source, b"externally changed source").unwrap();
        Decision::Skip
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::CopiedSourceRetained]);
    assert_eq!(record.entries[0].bytes, 7);
    assert!(record.entries[0].recovery.is_none());
    assert_eq!(fs::read(source).unwrap(), b"externally changed source");
    assert_eq!(
        remote.entries.borrow()[b"/target/file".as_slice()].size,
        Some(7)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn move_revalidates_committed_symlink_bytes_before_removing_native_source() {
    for change in [false, true] {
        let local = tempfile::tempdir().unwrap();
        let source = local.path().join("link");
        std::os::unix::fs::symlink("./missing", &source).unwrap();
        let remote = Remote::default();
        remote.directory(b"/");
        remote.directory(b"/target");
        let plan = upload(&source, Operation::Move);
        let destination = b"/target/link".as_slice();

        let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
            assert!(matches!(
                event,
                Event::Progress {
                    stage: Stage::Removing,
                    ..
                }
            ));
            if change {
                // The substitute fits the same size and all reported attributes.
                remote
                    .links
                    .borrow_mut()
                    .insert(destination.into(), b"./foreign".as_slice().into());
            }
            Decision::Skip
        })
        .await;

        assert!(remote.contains(destination));
        if change {
            assert_eq!(outcomes(&record), [Outcome::CopiedSourceRetained]);
            assert!(record.entries[0].detail.contains("symlink target changed"));
            assert_eq!(
                fs::read_link(&source).unwrap(),
                std::path::Path::new("./missing")
            );
        } else {
            assert_eq!(outcomes(&record), [Outcome::Completed]);
            assert_eq!(
                fs::symlink_metadata(&source).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
    }
}

mod relay;

mod standalone;

#[tokio::test]
async fn uncertain_removal_inside_a_download_retains_siblings_and_the_parent() {
    let local = tempfile::tempdir().unwrap();
    let remote = remote_tree();
    remote.put(b"/source/tree/nested/second", attributes(0o100644, 7));
    remote.lose_remove_reply.set(true);
    let plan = download(&remote, local.path(), &[b"tree"]);

    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(
        outcomes(&record),
        [Outcome::OutcomeUnknown, Outcome::Changed, Outcome::Changed]
    );
    assert_eq!(
        *remote.removals.borrow(),
        [b"/source/tree/nested/file".as_slice()]
    );
    assert!(remote.contains(b"/source/tree/nested/second"));
    assert!(remote.contains(b"/source/tree/nested"));
    let nested = local.path().join("tree/nested");
    assert_eq!(fs::read(nested.join("file")).unwrap(), b"payload");
    assert!(!nested.join("second").exists());
    assert!(plan.retry(&record).is_err());
}

pub(super) fn recovery_destination() -> SftpPath {
    remote_path(b"/target/published")
}
