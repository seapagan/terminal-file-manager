use super::*;

#[tokio::test]
async fn occupied_remote_aliases_use_fresh_differences_or_raw_names() {
    for (published, output_probe_denied, listing_denied, replace_available) in [
        ("carried", false, true, true),
        ("published", true, false, true),
        ("published", true, true, false),
    ] {
        check_occupied_remote_alias(
            published,
            output_probe_denied,
            listing_denied,
            replace_available,
        )
        .await;
    }
}

async fn check_occupied_remote_alias(
    published: &str,
    output_probe_denied: bool,
    listing_denied: bool,
    replace_available: bool,
) {
    let mut remote = remote_tree();
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join(if published == "published" {
        "README"
    } else {
        "readme"
    });
    fs::write(&source, b"incoming").unwrap();
    seed_remote_aliases(&mut remote, published, output_probe_denied, listing_denied);
    let mut plan = upload(&source, Operation::Move);
    plan.committed_destinations
        .insert(OperationPath::Sftp(remote_path(
            format!("/target/{published}").as_bytes(),
        )));
    let mut options = Vec::new();
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        let Event::Conflict {
            replace_available, ..
        } = event
        else {
            panic!("unexpected {event:?}");
        };
        options.push(replace_available);
        Decision::Skip
    })
    .await;
    assert_eq!(outcomes(&record), [Outcome::Skipped], "{record:?}");
    assert_eq!(options, [replace_available]);
    assert!(remote.publications.borrow().is_empty());
    assert_eq!(fs::read(source).unwrap(), b"incoming");
    assert_eq!(
        remote.entries.borrow()[b"/target/README".as_slice()].size,
        Some(13)
    );
}

fn seed_remote_aliases(
    remote: &mut Remote,
    published: &str,
    output_probe_denied: bool,
    listing_denied: bool,
) {
    remote.directory(b"/target");
    remote.put(b"/target/README", attributes(0o100644, 13));
    remote.put(
        b"/target/published",
        attributes(0o100644, if published == "carried" { 7 } else { 13 }),
    );
    remote
        .aliases
        .insert(b"/target/readme".to_vec(), b"/target/README".to_vec());
    remote
        .aliases
        .insert(b"/target/carried".to_vec(), b"/target/published".to_vec());
    if output_probe_denied {
        remote.stat_faults.borrow_mut().insert(
            b"/target/published".to_vec(),
            io::ErrorKind::PermissionDenied,
        );
    }
    if listing_denied {
        remote.list_fault.set(Some(io::ErrorKind::PermissionDenied));
    }
}

#[tokio::test]
async fn later_and_over_budget_publications_keep_an_equal_alias_protected() {
    for count in [5, 8] {
        check_late_output_alias(count).await;
    }
}

async fn check_late_output_alias(count: usize) {
    let mut remote = remote_tree();
    remote.directory(b"/target");
    remote.list_fault.set(Some(io::ErrorKind::PermissionDenied));
    let local = tempfile::tempdir().unwrap();
    let sources = seed_ordered_sources(local.path(), count);
    let alias = local.path().join("alias");
    fs::write(&alias, b"must survive").unwrap();
    let last = format!("/target/owned-{}", count - 1);
    remote
        .aliases
        .insert(b"/target/alias".to_vec(), last.as_bytes().into());
    let mut plan = upload(&sources[0], Operation::Move);
    plan.operands = sources
        .iter()
        .chain([&alias])
        .map(|path| crate::fs::inspect(path))
        .collect();
    let mut conflict = None;
    let record = run(
        &plan,
        &remote,
        &AtomicBool::new(false),
        |event| match event {
            Event::Conflict {
                replace_available,
                newer_available,
                ..
            } => {
                assert!(
                    conflict
                        .replace((replace_available, newer_available))
                        .is_none()
                );
                Decision::Skip
            }
            Event::Progress { .. } => Decision::Skip,
            _ => panic!("unexpected {event:?}"),
        },
    )
    .await;
    assert_eq!(conflict, Some((false, false)), "{record:?}");
    assert_eq!(record.entries.last().unwrap().outcome, Outcome::Skipped);
    assert_eq!(remote.publications.borrow().len(), count);
    let published_size = remote.entries.borrow()[last.as_bytes()].size;
    assert_eq!(published_size, Some(count as u64));
    assert!(sources.iter().all(|path| !path.exists()));
    assert_eq!(fs::read(alias).unwrap(), b"must survive");
}

fn seed_ordered_sources(parent: &std::path::Path, count: usize) -> Vec<std::path::PathBuf> {
    (0..count)
        .map(|i| {
            let file = parent.join(format!("owned-{i}"));
            fs::write(&file, vec![b'a'; i + 1]).unwrap();
            file
        })
        .collect()
}

#[tokio::test]
async fn cached_skip_all_retains_occupied_alias_sources_without_provenance_io() {
    let remote = remote_tree();
    let local = tempfile::tempdir().unwrap();
    let first = local.path().join("first");
    let second = local.path().join("second");
    fs::write(&first, b"first source").unwrap();
    fs::write(&second, b"second source").unwrap();
    remote.directory(b"/target");
    remote.put(b"/target/first", attributes(0o100644, 9));
    remote.put(b"/target/second", attributes(0o100644, 7));
    remote.put(b"/target/previous", attributes(0o100644, 7));
    let mut plan = upload(&first, Operation::Move);
    plan.operands.push(crate::fs::inspect(&second));
    plan.committed_destinations
        .insert(OperationPath::Sftp(remote_path(b"/target/previous")));
    let mut conflicts = 0;
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(
            event,
            Event::Conflict {
                replace_available: true,
                ..
            }
        ));
        conflicts += 1;
        remote
            .stat_faults
            .borrow_mut()
            .insert(b"/target/previous".to_vec(), io::ErrorKind::TimedOut);
        Decision::All(Box::new(Decision::Skip))
    })
    .await;
    assert_eq!(conflicts, 1);
    assert_eq!(outcomes(&record), [Outcome::Skipped; 2]);
    assert_eq!(fs::read(first).unwrap(), b"first source");
    assert_eq!(fs::read(second).unwrap(), b"second source");
    assert!(remote.publications.borrow().is_empty());
}
