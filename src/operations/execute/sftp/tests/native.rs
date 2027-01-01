use super::*;
use crate::operations::backend::SftpPlan;

#[cfg(windows)]
const UPLOAD_TIME: Duration = Duration::from_secs(1_700_000_000);

#[cfg(windows)]
pub(crate) async fn native_compressed_upload(
    ssh: &Session,
    staging: &[u8],
    local_store: &std::path::Path,
) {
    let input = tempfile::tempdir().unwrap();
    let bytes = vec![23; 1024 * 1024];
    let plain = input.path().join("uncompressed-copy");
    prepare_upload(&plain, &bytes, false);
    let control = run_native_upload(
        ssh,
        staging,
        local_store,
        &plain,
        &bytes,
        Operation::Copy,
        false,
    )
    .await;
    for (name, operation, cancel_early) in [
        ("compressed-copy", Operation::Copy, false),
        ("compressed-move", Operation::Move, false),
        ("compressed-cancel", Operation::Move, true),
    ] {
        let source = input.path().join(name);
        prepare_upload(&source, &bytes, true);
        let target = local_store.join(name);
        let record = run_native_upload(
            ssh,
            staging,
            local_store,
            &source,
            &bytes,
            operation,
            cancel_early,
        )
        .await;
        assert_compressed_result(&record, &source, &target, &bytes, operation, cancel_early);
    }
    assert_eq!(outcomes(&control), [Outcome::Completed], "{control:?}");
    assert!(control.entries[0].checksum_verified);
    assert_uploaded_file(&local_store.join("uncompressed-copy"), &bytes);
    assert_eq!(fs::read(&plain).unwrap(), bytes);
}

#[cfg(windows)]
fn assert_compressed_result(
    record: &Record,
    source: &std::path::Path,
    target: &std::path::Path,
    bytes: &[u8],
    operation: Operation,
    cancel_early: bool,
) {
    if cancel_early {
        assert_eq!(outcomes(record), [Outcome::Cancelled], "{record:?}");
        assert_eq!(fs::read(source).unwrap(), bytes);
        assert!(!target.exists());
    } else {
        assert_compressed_upload(record, bytes.len());
        assert_uploaded_file(target, bytes);
        assert_eq!(source.exists(), operation == Operation::Copy);
    }
}

#[cfg(windows)]
fn assert_uploaded_file(target: &std::path::Path, bytes: &[u8]) {
    assert_eq!(
        fs::metadata(target).unwrap().modified().unwrap(),
        std::time::UNIX_EPOCH + UPLOAD_TIME
    );
    assert_eq!(fs::read(target).unwrap(), bytes);
}

#[cfg(windows)]
fn prepare_upload(source: &std::path::Path, bytes: &[u8], compressed: bool) {
    fs::write(source, bytes).unwrap();
    crate::operations::transfer::compact_fixture(source, compressed);
    let time = std::time::UNIX_EPOCH + UPLOAD_TIME;
    fs::File::options()
        .write(true)
        .open(source)
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(time).set_modified(time))
        .unwrap();
}

#[cfg(windows)]
async fn run_native_upload(
    ssh: &Session,
    staging: &[u8],
    local_store: &std::path::Path,
    source: &std::path::Path,
    bytes: &[u8],
    operation: Operation,
    cancel_early: bool,
) -> Record {
    let plan = compressed_upload_plan(source, staging, operation);
    let name = source.file_name().unwrap();
    let target = local_store.join(name);
    let cancel = AtomicBool::new(false);
    let record = execute_with_transport(
        &plan,
        Options { checksum: true },
        &cancel,
        ssh,
        compressed_upload_events(source, &target, bytes, &cancel, cancel_early),
    )
    .await;
    let entry = &record.entries[0];
    println!(
        "Native upload {name:?}: {:?}, {} logical bytes, {}",
        entry.outcome, entry.bytes, entry.detail
    );
    record
}

#[cfg(windows)]
fn compressed_upload_events<'a>(
    source: &'a std::path::Path,
    target: &'a std::path::Path,
    expected: &'a [u8],
    cancel: &'a AtomicBool,
    cancel_early: bool,
) -> impl FnMut(Event) -> Decision + use<'a> {
    move |event| match event {
        Event::ReserveDestination(_) => Decision::Replace,
        Event::Progress {
            stage: Stage::Transferring,
            bytes,
            ..
        } if cancel_early && bytes > 0 => {
            cancel.store(true, Ordering::Relaxed);
            Decision::Skip
        }
        Event::Progress {
            stage: Stage::Removing,
            ..
        } => {
            assert_eq!(fs::read(source).unwrap(), expected);
            assert_eq!(fs::read(target).unwrap(), expected);
            Decision::Skip
        }
        event => no_conflict(event),
    }
}

#[cfg(windows)]
fn assert_compressed_upload(record: &Record, size: usize) {
    assert_eq!(outcomes(record), [Outcome::Completed], "{record:?}");
    let entry = &record.entries[0];
    assert!(entry.checksum_verified);
    assert_eq!(entry.bytes, size as u64);
    assert!(entry.detail.contains("NTFS compression attribute"));
}

#[cfg(windows)]
fn compressed_upload_plan(source: &std::path::Path, staging: &[u8], operation: Operation) -> Plan {
    let mut plan = Plan::mkdir(Default::default());
    plan.operation = operation;
    plan.destination = None;
    plan.operands.push(crate::fs::inspect(source));
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: Some(remote_path(staging)),
        route: SftpRoute::Upload,
        options: Options { checksum: true },
    });
    plan
}

pub(crate) async fn native_case_only_rename(
    ssh: &Session,
    source: &[u8],
    target: &[u8],
) -> EntryResult {
    let source = remote_path(source);
    let target = remote_path(target);
    let parent = source.parent().unwrap();
    let named = ssh.lstat_sftp(source.as_bytes()).await.unwrap();
    let mut plan = Plan::mkdir(Default::default());
    plan.operation = Operation::Rename;
    plan.destination = None;
    plan.incoming_name = Some(std::str::from_utf8(target.filename()).unwrap().into());
    plan.operands.push(Item::remote(&source, named).entry);
    plan.sftp = Some(SftpPlan {
        source: Some(parent.clone()),
        destination: Some(parent),
        route: SftpRoute::Standalone,
        options: Options::default(),
    });
    let mut record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        ssh,
        no_conflict,
    )
    .await;
    assert_eq!(record.entries.len(), 1);
    let result = record.entries.remove(0);
    assert_eq!(
        result.destination.as_ref(),
        Some(&OperationPath::Sftp(target))
    );
    result
}

pub(crate) async fn native_recursive_collision(
    ssh: &Session,
    staging: &[u8],
    local_store: &std::path::Path,
    insensitive: bool,
) {
    assert_volume_download_collision(local_store).await;
    let root = remote_path(staging);
    if insensitive {
        assert_native_ancestor_overlap(ssh, &root, b"A1-Source", b"a1-source").await;
    }
    #[cfg(target_os = "macos")]
    assert_native_ancestor_overlap(ssh, &root, "caf\u{e9}".as_bytes(), "cafe\u{301}".as_bytes())
        .await;
    assert_recursive_remote_collision(ssh, &root, insensitive).await;
}

async fn assert_volume_download_collision(local_store: &std::path::Path) {
    let names = if cfg!(target_os = "macos") {
        ["cafe\u{301}", "caf\u{e9}"]
    } else {
        ["ITEM", "item"]
    };
    println!("Native download collision control: {names:?}, store {local_store:?}");
    super::aliases::native_move_cases(
        local_store,
        names,
        Some(cfg!(any(target_os = "macos", windows))),
    )
    .await;
}

async fn assert_recursive_remote_collision(ssh: &Session, root: &SftpPath, insensitive: bool) {
    let source = root.child(b"r1b-source").unwrap();
    let target = root.child(b"r1b-target").unwrap();
    for path in [&source, &target] {
        mkdir(ssh, path).await;
    }
    let sentinel = target.child(b"branch").unwrap();
    ssh.stage_sftp(sentinel.as_bytes(), b"existing sentinel", None)
        .await
        .unwrap();
    let mut plan = collision_plan(source.clone(), target.clone());
    seed_sources(ssh, &source, &mut plan).await;
    let record = run_collision(ssh, &plan, insensitive).await;
    let second = if insensitive { &source } else { &target }
        .child(b"BRANCH (copy 1)")
        .unwrap();
    assert_collision_bytes(ssh, &target, &sentinel, &second, &record).await;
    if insensitive {
        assert!(
            record
                .entries
                .iter()
                .any(|entry| entry.outcome == Outcome::Skipped
                    && entry.source == OperationPath::Sftp(second.clone())
                    && entry.kind == EntryKind::Directory)
        );
    } else {
        assert!(
            record
                .entries
                .iter()
                .all(|entry| entry.outcome == Outcome::Completed)
        );
    }
    assert_native_keep_both(ssh, &source, &target, insensitive).await;
}

async fn assert_native_keep_both(
    ssh: &Session,
    source: &SftpPath,
    target: &SftpPath,
    insensitive: bool,
) {
    let operand = source.child(b"n03-item").unwrap();
    let aliases = [b"N03-ITEM (copy 1)".as_slice(), b"N03-ITEM (copy 2)"];
    let sentinels = [
        (target.child(b"n03-item").unwrap(), b"original".as_slice()),
        (target.child(aliases[0]).unwrap(), b"alias one"),
        (target.child(aliases[1]).unwrap(), b"alias two"),
        (operand.clone(), b"payload"),
    ];
    for (path, bytes) in &sentinels {
        ssh.stage_sftp(path.as_bytes(), bytes, None).await.unwrap();
    }
    let first = target.child(b"n03-item (copy 1)").unwrap();
    assert_native_alias_lookup(ssh, &first, insensitive).await;
    let chosen = if insensitive {
        target.child(b"n03-item (copy 3)").unwrap()
    } else {
        first
    };
    let mut plan = collision_plan(source.clone(), target.clone());
    plan.operation = Operation::Copy;
    let attrs = ssh.lstat_sftp(operand.as_bytes()).await.unwrap();
    plan.operands.push(Item::remote(&operand, attrs).entry);
    let record = run_collision(ssh, &plan, false).await;
    assert_eq!(outcomes(&record), [Outcome::Completed], "{record:?}");
    assert_eq!(
        record.entries[0].destination.as_ref(),
        Some(&OperationPath::Sftp(chosen.clone()))
    );
    let expected = sentinels
        .into_iter()
        .chain([(chosen, b"payload".as_slice())]);
    for (path, bytes) in expected {
        assert_eq!(
            ssh.read_sftp_range(path.as_bytes(), 0, bytes.len(), None)
                .await
                .unwrap(),
            bytes
        );
    }
    println!(
        "N03 native Keep-both preserved source and occupied names; lookup insensitive={insensitive}"
    );
}

async fn assert_native_alias_lookup(ssh: &Session, alias: &SftpPath, insensitive: bool) {
    let observed = ssh.lstat_sftp(alias.as_bytes()).await;
    if insensitive {
        assert_eq!(observed.unwrap().size, Some(b"alias one".len() as u64));
    } else {
        assert_eq!(observed.unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}

async fn assert_native_ancestor_overlap(ssh: &Session, root: &SftpPath, name: &[u8], alias: &[u8]) {
    let source = root.child(name).unwrap();
    let target = root.child(alias).unwrap();
    mkdir(ssh, &source).await;
    let leaf = source.child(b"marker").unwrap();
    let alias_leaf = target.child(b"marker").unwrap();
    let payload = b"A1 aliased ancestor sentinel";
    ssh.stage_sftp(leaf.as_bytes(), payload, None)
        .await
        .unwrap();
    assert_eq!(
        ssh.read_sftp_range(alias_leaf.as_bytes(), 0, payload.len(), None)
            .await
            .unwrap(),
        payload
    );
    let mut plan = collision_plan(root.clone(), target);
    plan.operands
        .push(Item::remote(&source, ssh.lstat_sftp(source.as_bytes()).await.unwrap()).entry);
    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        ssh,
        no_conflict,
    )
    .await;
    assert_eq!(outcomes(&record), [Outcome::Changed], "{record:?}");
    assert!(!record.entries[0].destination_committed);
    assert_eq!(
        ssh.lstat_sftp(source.child(name).unwrap().as_bytes())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        ssh.read_sftp_range(leaf.as_bytes(), 0, payload.len(), None)
            .await
            .unwrap(),
        payload
    );
}

async fn seed_sources(ssh: &Session, source: &SftpPath, plan: &mut Plan) {
    for (dir, bytes) in [
        (b"branch".as_slice(), b"first payload".as_slice()),
        (b"BRANCH (copy 1)".as_slice(), b"second payload".as_slice()),
    ] {
        let parent = source.child(dir).unwrap();
        mkdir(ssh, &parent).await;
        ssh.stage_sftp(parent.child(b"leaf").unwrap().as_bytes(), bytes, None)
            .await
            .unwrap();
        let attrs = ssh.lstat_sftp(parent.as_bytes()).await.unwrap();
        plan.operands.push(Item::remote(&parent, attrs).entry);
    }
}

fn collision_plan(source: SftpPath, target: SftpPath) -> Plan {
    let mut plan = Plan::mkdir(Default::default());
    plan.operation = Operation::Move;
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: Some(source),
        destination: Some(target),
        route: SftpRoute::SameEndpointStream,
        options: Options::default(),
    });
    plan
}

async fn mkdir(ssh: &Session, path: &SftpPath) {
    ssh.mkdir_sftp_operation(path.as_bytes(), None, None)
        .await
        .unwrap();
}

async fn run_collision(ssh: &Session, plan: &Plan, insensitive: bool) -> Record {
    let mut conflicts = Vec::new();
    let record = execute_with_transport(
        plan,
        Options::default(),
        &AtomicBool::new(false),
        ssh,
        |event| match event {
            Event::Conflict {
                replace_available, ..
            } => {
                conflicts.push(replace_available);
                if replace_available {
                    Decision::KeepBoth
                } else {
                    Decision::Skip
                }
            }
            Event::ReserveDestination(_) => Decision::Replace,
            _ => Decision::Skip,
        },
    )
    .await;
    let expected: &[bool] = if insensitive { &[true, false] } else { &[true] };
    assert_eq!(conflicts, expected, "{:?}", record.entries);
    record
}

async fn assert_collision_bytes(
    ssh: &Session,
    target: &SftpPath,
    sentinel: &SftpPath,
    second: &SftpPath,
    record: &Record,
) {
    let published = target.child(b"branch (copy 1)").unwrap();
    let first_leaf = published.child(b"leaf").unwrap();
    let second_leaf = second.child(b"leaf").unwrap();
    for (path, bytes) in [
        (sentinel, b"existing sentinel".as_slice()),
        (&first_leaf, b"first payload".as_slice()),
        (&second_leaf, b"second payload".as_slice()),
    ] {
        assert_eq!(
            ssh.read_sftp_range(path.as_bytes(), 0, bytes.len(), None)
                .await
                .unwrap(),
            bytes
        );
    }
    assert!(
        record
            .entries
            .iter()
            .any(|entry| entry.destination_committed
                && entry.created_directory
                && entry.destination.as_ref() == Some(&OperationPath::Sftp(published.clone())))
    );
}
