use super::*;
use crate::operations::backend::SftpPlan;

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

pub(crate) async fn native_recursive_collision(ssh: &Session, staging: &[u8], insensitive: bool) {
    let root = remote_path(staging);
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
