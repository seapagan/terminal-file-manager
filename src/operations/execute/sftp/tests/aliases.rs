use super::*;

const COMPOSED: &str = "caf\u{e9}";
const DECOMPOSED: &str = "cafe\u{301}";
const FIRST_TIME: u32 = 1_700_000_000;
const SECOND_TIME: u32 = FIRST_TIME + 120;

#[tokio::test]
async fn selected_directory_alias_blocks_the_whole_selection_before_mutation() {
    for names in [
        [b"Pack".as_slice(), b"report.txt"],
        [b"report.txt".as_slice(), b"Pack"],
    ] {
        for occupied in [false, true] {
            verify_selected_directory_alias(&names, occupied, true).await;
        }
    }
    verify_selected_directory_alias(&[b"report.txt", b"Pack"], false, false).await;
}

async fn verify_selected_directory_alias(names: &[&[u8]], occupied: bool, aliases: bool) {
    let mut remote = remote_tree();
    remote.directory(b"/source/Pack");
    if aliases {
        remote
            .aliases
            .insert(b"/source/pack".to_vec(), b"/source/Pack".to_vec());
    } else {
        remote.directory(b"/source/pack");
    }
    remote.put(b"/source/report.txt", attributes(0o100644, 7));
    if occupied {
        remote.put(b"/source/Pack/report.txt", attributes(0o100644, 23));
        remote.aliases.insert(
            b"/source/pack/report.txt".to_vec(),
            b"/source/Pack/report.txt".to_vec(),
        );
    }
    let mut plan = same_endpoint(
        &remote,
        names,
        Operation::Move,
        SftpRoute::SameEndpointStream,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/source/pack"));
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
    if aliases {
        assert_eq!(outcomes(&record), [Outcome::Changed; 2], "{record:?}");
        assert!(remote.contains(b"/source/report.txt"));
        assert!(remote.contains(b"/source/Pack"));
        assert!(!remote.contains(b"/source/pack/Pack"));
        assert_eq!(remote.contains(b"/source/Pack/report.txt"), occupied);
        assert!(remote.copy_routes.borrow().is_empty());
        assert!(remote.removals.borrow().is_empty());
    } else {
        assert_eq!(outcomes(&record), [Outcome::Completed; 2], "{record:?}");
        assert!(remote.contains(b"/source/pack/report.txt"));
        assert!(remote.contains(b"/source/pack/Pack"));
    }
}

#[tokio::test]
async fn a_vacant_descendant_of_an_aliased_source_is_refused() {
    let mut remote = remote_tree();
    let source = format!("/source/{COMPOSED}");
    let alias = format!("/source/{DECOMPOSED}");
    remote.directory(source.as_bytes());
    remote
        .aliases
        .insert(alias.as_bytes().into(), source.as_bytes().into());
    let plan = aliased_ancestor_plan(&remote, alias.as_bytes());
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
    assert_eq!(outcomes(&record), [Outcome::Changed], "{record:?}");
    assert!(remote.contains(source.as_bytes()));
    assert!(!remote.contains(format!("{alias}/{COMPOSED}").as_bytes()));
    assert!(remote.removals.borrow().is_empty());
}

fn aliased_ancestor_plan(remote: &Remote, destination: &[u8]) -> Plan {
    let mut plan = same_endpoint(
        remote,
        &[COMPOSED.as_bytes()],
        Operation::Move,
        SftpRoute::SameEndpointStream,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(destination));
    plan
}

#[tokio::test]
async fn retry_checks_remote_sources_against_retained_stage_ancestors() {
    for aliases in [true, false] {
        let mut remote = remote_tree();
        remote.directory(b"/target");
        let source = format!("/source/{COMPOSED}");
        let alternate = format!("/source/{DECOMPOSED}");
        remote.directory(source.as_bytes());
        remote.put(
            format!("{source}/payload").as_bytes(),
            attributes(0o100644, 7),
        );
        let stage = format!("{alternate}/stage");
        let actual = if aliases {
            let actual = format!("{source}/stage");
            remote
                .aliases
                .insert(stage.as_bytes().into(), actual.as_bytes().into());
            actual
        } else {
            remote.directory(alternate.as_bytes());
            stage.clone()
        };
        remote.put(actual.as_bytes(), attributes(0o100600, 13));
        let mut plan = aliased_ancestor_plan(&remote, b"/target");
        plan.retrying = true;
        plan.retry_stages.insert(remote_path(stage.as_bytes()));
        let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
        assert_eq!(remote.entries.borrow()[actual.as_bytes()].size, Some(13));
        if aliases {
            assert_eq!(outcomes(&record), [Outcome::Changed]);
            assert!(remote.copy_routes.borrow().is_empty());
            assert!(remote.removals.borrow().is_empty());
        } else {
            assert_eq!(outcomes(&record), [Outcome::Completed; 2], "{record:?}");
        }
    }
}

#[tokio::test]
async fn retry_refuses_a_vacant_child_under_an_aliased_retained_stage_directory() {
    let mut remote = remote_tree();
    remote.case_insensitive = true;
    remote.directory(b"/target");
    remote.directory(b"/target/stage");
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("incoming");
    fs::write(&source, b"keep this payload").unwrap();
    let mut plan = upload(&source, Operation::Move);
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(b"/target/STAGE"));
    plan.retrying = true;
    plan.retry_stages.insert(remote_path(b"/target/stage"));

    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
    assert_eq!(outcomes(&record), [Outcome::Changed], "{record:?}");
    assert!(record.entries[0].detail.contains("/target/stage"));
    assert_eq!(fs::read(&source).unwrap(), b"keep this payload");
    assert!(remote.publications.borrow().is_empty());
    assert!(!remote.contains(b"/target/STAGE/incoming"));
}

#[tokio::test]
async fn retry_protects_a_publication_under_an_alternate_parent_spelling() {
    for listing in [None, Some(io::ErrorKind::PermissionDenied)] {
        assert_retry_publication(listing).await;
    }
}

async fn assert_retry_publication(listing: Option<io::ErrorKind>) {
    let mut remote = remote_tree();
    let registered = format!("/target/{COMPOSED}");
    let alias = format!("/target/{DECOMPOSED}");
    let published = format!("{registered}/file");
    let lookup = format!("{alias}/file");
    remote.directory(b"/target");
    remote.directory(registered.as_bytes());
    remote.put(published.as_bytes(), attributes(0o100644, 7));
    remote.put(b"/source/file", attributes(0o100644, 12));
    remote
        .aliases
        .insert(lookup.as_bytes().into(), published.as_bytes().into());
    remote.list_fault.set(listing);
    let plan = retry_publication_plan(&remote, &alias, &published);
    let mut conflicts = Vec::new();
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        let Event::Conflict {
            replace_available,
            newer_available,
            ..
        } = event
        else {
            panic!("unexpected event {event:?}");
        };
        conflicts.push((replace_available, newer_available));
        Decision::Skip
    })
    .await;
    assert_eq!(outcomes(&record), [Outcome::Skipped]);
    assert_eq!(conflicts, [(false, false)]);
    assert!(remote.copy_routes.borrow().is_empty());
    assert!(remote.removals.borrow().is_empty());
    assert_eq!(remote.entries.borrow()[published.as_bytes()].size, Some(7));
    assert!(remote.contains(b"/source/file"));
}

fn retry_publication_plan(remote: &Remote, alias: &str, published: &str) -> Plan {
    let mut plan = same_endpoint(
        remote,
        &[b"file"],
        Operation::Move,
        SftpRoute::SameEndpointStream,
    );
    plan.sftp.as_mut().unwrap().destination = Some(remote_path(alias.as_bytes()));
    plan.retrying = true;
    plan.committed_destinations
        .insert(OperationPath::Sftp(remote_path(published.as_bytes())));
    plan
}

#[tokio::test]
async fn replacement_rechecks_publication_evidence_after_waiting_for_approval() {
    let remote = remote_tree();
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("file");
    fs::write(&source, b"incoming payload").unwrap();
    remote.directory(b"/target");
    remote.put(b"/target/file", attributes(0o100644, 13));
    remote.put(b"/target/published", attributes(0o100644, 7));
    let mut plan = upload(&source, Operation::Move);
    plan.committed_destinations
        .insert(OperationPath::Sftp(remote_path(b"/target/published")));

    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(
            event,
            Event::Conflict {
                replace_available: true,
                ..
            }
        ));
        remote.put(b"/target/published", attributes(0o100644, 13));
        remote.list_fault.set(Some(io::ErrorKind::PermissionDenied));
        Decision::All(Box::new(Decision::Replace))
    })
    .await;

    assert_eq!(outcomes(&record), [Outcome::Changed]);
    assert!(remote.publications.borrow().is_empty());
    assert_eq!(
        remote.entries.borrow()[b"/target/file".as_slice()].size,
        Some(13)
    );
    assert_eq!(
        remote.entries.borrow()[b"/target/published".as_slice()].size,
        Some(13)
    );
    assert_eq!(fs::read(source).unwrap(), b"incoming payload");
}

#[tokio::test]
async fn recursive_native_move_preserves_distinct_payloads_across_lookup_aliases() {
    let local = tempfile::tempdir().unwrap();
    for names in [["ITEM", "item"], [DECOMPOSED, COMPOSED]] {
        native_move_cases(local.path(), names, None).await;
    }
}

pub(super) async fn native_move_cases(
    parent: &std::path::Path,
    names: [&str; 2],
    expected_alias: Option<bool>,
) {
    for policy in [Decision::Replace, Decision::Newer] {
        for reply in [Decision::Skip, Decision::KeepBoth] {
            native_move(parent, names, expected_alias, policy.clone(), reply).await;
        }
    }
}

#[tokio::test]
async fn a_separately_listed_hardlink_can_enter_ordinary_conflict_review() {
    let local = tempfile::tempdir().unwrap();
    let published = local.path().join("published");
    let distinct = local.path().join("distinct");
    fs::write(&published, b"publication").unwrap();
    fs::hard_link(&published, &distinct).unwrap();
    let remote = remote_tree();
    remote.put(b"/source/distinct", attributes(0o100644, 7));
    let mut plan = download(&remote, local.path(), &[b"distinct"]);
    plan.committed_destinations
        .insert(OperationPath::Local(published.clone()));
    let mut saw_conflict = false;
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        assert!(matches!(
            event,
            Event::Conflict {
                replace_available: true,
                ..
            }
        ));
        saw_conflict = true;
        Decision::Skip
    })
    .await;
    assert!(saw_conflict);
    assert_eq!(outcomes(&record), [Outcome::Skipped]);
    assert_eq!(fs::read(&published).unwrap(), b"publication");
    assert_eq!(fs::read(&distinct).unwrap(), b"publication");
    assert!(remote.removals.borrow().is_empty());
}

async fn native_move(
    parent: &std::path::Path,
    [first, second]: [&str; 2],
    expected_alias: Option<bool>,
    policy: Decision,
    reply: Decision,
) {
    let local = tempfile::tempdir_in(parent).unwrap();
    let target = local.path().join("move");
    fs::create_dir(&target).unwrap();
    let aliases = check_native_lookup(&target, first, second);
    if let Some(expected) = expected_alias {
        assert_eq!(
            aliases, expected,
            "unexpected native lookup semantics for {first:?} and {second:?} on {parent:?}"
        );
    }
    seed_native_controls(&target);

    let remote = native_move_source(first, second);
    let plan = download(&remote, local.path(), &[b"move"]);
    let mut conflicts = Vec::new();
    let record = run(&plan, &remote, &AtomicBool::new(false), |event| {
        native_move_decision(event, &mut conflicts, &policy, &reply)
    })
    .await;
    assert_eq!(
        fs::read(target.join(first)).unwrap(),
        b"first payload",
        "{record:?}"
    );
    assert_eq!(fs::read(target.join("00-seed")).unwrap(), b"seed");
    assert_eq!(
        fs::read(target.join("10-independent")).unwrap(),
        b"new independent payload"
    );
    assert!(!remote.contains(b"/source/move/10-independent"));
    assert_publication_time(&target.join(first));
    assert!(!remote.contains(format!("/source/move/{first}").as_bytes()));
    assert_second_payload(&remote, &target, second, aliases, reply);
    let expected: &[_] = if aliases {
        &[(true, true), (false, false)]
    } else {
        &[(true, true)]
    };
    assert_eq!(conflicts, expected, "{record:?}");
}

fn seed_native_controls(target: &std::path::Path) {
    for name in ["00-seed", "10-independent"] {
        let file = target.join(name);
        fs::write(&file, b"pre-existing older payload").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(60))
            .unwrap();
    }
}

fn assert_publication_time(path: &std::path::Path) {
    let actual = fs::metadata(path).unwrap().modified().unwrap();
    let observed = actual
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(observed, u64::from(FIRST_TIME));
    assert!(u64::from(SECOND_TIME) > observed);
}

fn native_move_decision(
    event: Event,
    conflicts: &mut Vec<(bool, bool)>,
    policy: &Decision,
    reply: &Decision,
) -> Decision {
    match event {
        Event::Conflict {
            replace_available,
            newer_available,
            ..
        } => {
            conflicts.push((replace_available, newer_available));
            if replace_available {
                Decision::All(Box::new(policy.clone()))
            } else {
                reply.clone()
            }
        }
        Event::ReserveDestination(_) => Decision::Replace,
        Event::Progress { .. } => Decision::Skip,
        _ => panic!("unexpected download event {event:?}"),
    }
}

fn check_native_lookup(target: &std::path::Path, first: &str, second: &str) -> bool {
    let marker = b"lookup probe";
    fs::write(target.join(first), marker).unwrap();
    let aliases = match fs::read(target.join(second)) {
        Ok(bytes) => {
            assert_eq!(bytes, marker);
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => panic!("native lookup probe failed: {error}"),
    };
    fs::remove_file(target.join(first)).unwrap();
    aliases
}

fn native_move_source(first: &str, second: &str) -> Remote {
    let remote = remote_tree();
    remote.directory(b"/source/move");
    for (name, bytes, modified) in [
        ("00-seed", b"seed".as_slice(), FIRST_TIME),
        ("10-independent", b"new independent payload", FIRST_TIME),
        (first, b"first payload", FIRST_TIME),
        (second, b"second payload", SECOND_TIME),
    ] {
        let path = format!("/source/move/{name}");
        let mut attrs = attributes(0o100644, bytes.len() as u64);
        attrs.mtime = Some(modified);
        remote.put(path.as_bytes(), attrs);
        remote
            .payloads
            .borrow_mut()
            .insert(path.into_bytes(), bytes.into());
    }
    remote
}

fn assert_second_payload(
    remote: &Remote,
    target: &std::path::Path,
    second: &str,
    aliases: bool,
    reply: Decision,
) {
    let source = format!("/source/move/{second}");
    if aliases && matches!(reply, Decision::Skip) {
        assert!(remote.contains(source.as_bytes()));
        assert_eq!(
            remote.payloads.borrow()[source.as_bytes()],
            b"second payload"
        );
    } else {
        let destination = if aliases {
            format!("{second} (copy 1)")
        } else {
            second.into()
        };
        assert_eq!(
            fs::read(target.join(destination)).unwrap(),
            b"second payload"
        );
        assert!(!remote.contains(source.as_bytes()));
    }
}

mod attributes;
