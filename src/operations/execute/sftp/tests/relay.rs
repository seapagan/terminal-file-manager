use super::*;

#[tokio::test]
async fn relay_move_dispatches_same_raw_name_to_the_owned_endpoint() {
    let source = remote_tree();
    let destination = Remote::default();
    destination.directory(b"/");
    destination.directory(b"/source");
    source.put(b"/source/file", attributes(0o100644, 23));
    let mut plan = fixture::same_endpoint(&source, &[b"file"], Operation::Move, SftpRoute::Relay);
    set_relay_target(&mut plan);

    let record = execute_with_pair(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &source,
        Some(&destination),
        no_conflict,
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(record.bytes(), 23);
    assert!(!source.contains(b"/source/file"));
    assert!(destination.contains(b"/source/file"));
    assert_eq!(*destination.copy_routes.borrow(), [true]);
    assert!(source.copy_routes.borrow().is_empty());
    assert_eq!(
        source.removals.borrow().as_slice(),
        [b"/source/file".to_vec()]
    );
    assert!(destination.removals.borrow().is_empty());
}

#[tokio::test]
async fn changed_committed_relay_target_blocks_source_removal() {
    let source = remote_tree();
    let destination = Remote::default();
    destination.directory(b"/");
    destination.directory(b"/source");
    source.put(b"/source/file", attributes(0o100644, 23));
    let mut plan = fixture::same_endpoint(&source, &[b"file"], Operation::Move, SftpRoute::Relay);
    set_relay_target(&mut plan);

    let record = execute_with_pair(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &source,
        Some(&destination),
        |event| {
            if matches!(
                event,
                Event::SftpProgress {
                    stage: Stage::Committed,
                    ..
                }
            ) {
                destination.put(b"/source/file", attributes(0o100644, 99));
            }
            no_conflict(event)
        },
    )
    .await;

    assert_eq!(outcomes(&record), [Outcome::CopiedSourceRetained]);
    assert!(source.contains(b"/source/file"));
    assert!(source.removals.borrow().is_empty());
    assert_eq!(
        destination.entries.borrow()[b"/source/file".as_slice()].size,
        Some(99)
    );
}

fn set_relay_target(plan: &mut Plan) {
    plan.sftp.as_mut().unwrap().destination = Some(
        SftpPath::new(
            crate::ssh::endpoint::Endpoint::parse("fixture@other").unwrap(),
            crate::ssh::FilesystemIdentity {
                host_key: russh::keys::ssh_key::Fingerprint::Sha256([10; 32]),
                authentication: crate::ssh::Authentication::Password,
            },
            b"/source",
        )
        .unwrap(),
    );
}
