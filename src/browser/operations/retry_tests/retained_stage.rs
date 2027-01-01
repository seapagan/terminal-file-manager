use super::{
    super::tests::{acknowledge, install_listing},
    *,
};
use crate::operations::{
    Decision, JobState, OperationPath, Recovery, SftpApproval, SftpRecoveryPhase,
};
use std::{fs, path::Path};

mod admission;
mod wire;
use wire::Wire;

const ROOT: &[u8] = b"/target/pack";
const NESTED: &[u8] = b"/target/pack/nested (copy 1)";

#[test]
fn jobs_retries_recursive_upload_around_each_retained_verified_stage() {
    let (root, mut controller, mut queue, _) = fixture();
    let mut pool = Pool::new(Default::default()).unwrap();
    let wire = Wire::default();
    let (pack, source_mode) = seed_files(root.path(), &wire);
    let runtime = pool.operation_runtime().unwrap();
    let (session, peer) = runtime.block_on(test_sftp::connect_at(wire.clone(), "fixture@retry"));
    pool.install_ssh(1, session);
    let lease = pool.operation_lease(1).unwrap();
    let approval = upload(&mut controller, &pool, &pack, "/target");
    test_sftp::refuse_publication_after(&lease, 1);
    register_sftp(&mut controller, &mut queue, approval, None).unwrap();
    let parent = acknowledge(&mut controller, &mut queue, Decision::KeepBoth);
    let (first_stage, completed, _) = prior_attempt(&controller, &wire, parent);
    assert!(!completed.is_empty());

    test_sftp::refuse_publication_after(&lease, 0);
    let child = retry_from_jobs(&mut controller, &mut queue, &pool);
    let (second_stage, published, pending) = prior_attempt(&controller, &wire, child);
    assert!(
        published.is_empty(),
        "a completed child was transferred again"
    );
    assert_ne!(first_stage, second_stage);
    assert_eq!(
        controller.app.operations.history.last().unwrap().retry_of,
        Some(parent)
    );
    let saved = wire.snapshot();
    retry_after_alias_refusal(
        &mut controller,
        &mut queue,
        &pool,
        &wire,
        child,
        &pending,
        &first_stage,
    );
    assert_destinations(&wire, &pack, source_mode);
    for path in [&first_stage, &second_stage, &completed] {
        assert_eq!(wire.entry(path).as_ref(), saved.get(path), "{path:?}");
    }
    for stage in [&first_stage, &second_stage] {
        assert_retained_claim(&mut controller, &mut queue, &pool, root.path(), stage);
        assert_eq!(wire.entry(stage).as_ref(), saved.get(stage));
    }
    drop(queue);
    drop(lease);
    pool.shutdown_ssh().unwrap();
    runtime.block_on(peer).unwrap();
}

fn assert_destinations(wire: &Wire, pack: &Path, source_mode: u32) {
    assert_eq!(wire.entry(ROOT).unwrap().mode, 0o040751);
    assert_eq!(wire.entry(NESTED).unwrap().mode, source_mode);
    assert_eq!(
        wire.entry(b"/target/pack/nested").unwrap().data,
        b"keep-both collision"
    );
    let source = &pack.join("nested");
    for name in ["one", "two"] {
        let path = [NESTED, b"/", name.as_bytes()].concat();
        assert_eq!(
            wire.entry(&path).unwrap().data,
            fs::read(source.join(name)).unwrap()
        );
    }
}

fn seed_files(root: &Path, wire: &Wire) -> (std::path::PathBuf, u32) {
    let (pack, mode) = seed_tree(root, wire);
    fs::write(pack.join("nested/one"), b"payload one").unwrap();
    fs::write(pack.join("nested/two"), b"longer payload two").unwrap();
    (pack, mode)
}

fn seed_tree(root: &Path, wire: &Wire) -> (std::path::PathBuf, u32) {
    let pack = root.join("pack");
    let nested = pack.join("nested");
    fs::create_dir_all(&nested).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o751)).unwrap();
    }
    for path in [b"/".as_slice(), b"/target", ROOT] {
        wire.seed(path, 0o040751, b"");
    }
    wire.seed(b"/target/pack/nested", 0o100600, b"keep-both collision");
    let mode = crate::fs::inspect(&nested)
        .mode
        .map_or(0o700, |mode| mode & 0o777)
        | 0o040000;
    (pack, mode)
}

#[cfg(unix)]
#[test]
fn jobs_retries_recursive_upload_with_a_retained_verified_link() {
    let (root, mut controller, mut queue, _) = fixture();
    let mut pool = Pool::new(Default::default()).unwrap();
    let wire = Wire::default();
    let (pack, source_mode) = seed_tree(root.path(), &wire);
    let source = pack.join("nested/link");
    let link_target = "../missing target";
    std::os::unix::fs::symlink(link_target, &source).unwrap();
    let runtime = pool.operation_runtime().unwrap();
    let (session, peer) = runtime.block_on(test_sftp::connect_at(wire.clone(), "fixture@retry"));
    pool.install_ssh(1, session);
    let approval = upload(&mut controller, &pool, &pack, "/target");
    test_sftp::refuse_publication_after(&pool.operation_lease(1).unwrap(), 0);
    register_sftp(&mut controller, &mut queue, approval, None).unwrap();
    let parent = acknowledge(&mut controller, &mut queue, Decision::KeepBoth);
    let stage = retained_verified_link(&controller);
    let original = wire.entry(&stage).unwrap();
    assert_eq!(original.data, link_target.as_bytes());
    assert_eq!(wire.entry(NESTED).unwrap().mode, 0o040700);
    let destination = [NESTED, b"/link"].concat();
    assert!(wire.entry(&destination).is_none());

    let child = retry_from_jobs(&mut controller, &mut queue, &pool);
    assert_completed(&controller, child, parent);
    let published = wire.entry(&destination).unwrap();
    assert_eq!(published.mode, 0o120777);
    assert_eq!(published.data, link_target.as_bytes());
    assert_eq!(wire.entry(NESTED).unwrap().mode, source_mode);
    assert_eq!(fs::read_link(&source).unwrap(), Path::new(link_target));
    assert_retained_claim(&mut controller, &mut queue, &pool, root.path(), &stage);
    assert_eq!(wire.entry(&stage).unwrap(), original);
    drop(queue);
    pool.shutdown_ssh().unwrap();
    runtime.block_on(peer).unwrap();
}

#[cfg(unix)]
fn retained_verified_link(controller: &Controller) -> Vec<u8> {
    let job = controller.app.operations.history.last().unwrap();
    assert!(job.can_retry());
    let record = job.record.as_ref().unwrap();
    let link = record
        .entries
        .iter()
        .find(|entry| entry.kind == EntryKind::Link)
        .unwrap();
    assert_eq!(link.outcome, Outcome::Failed);
    assert!(!link.destination_committed);
    let evidence = link.recovery.as_ref().and_then(Recovery::sftp).unwrap();
    assert_verified_stage(evidence);
    assert_eq!(evidence.writer, crate::ssh::SftpWriterState::LinkCreated);
    let Some(OperationPath::Sftp(stage)) = &evidence.stage else {
        panic!("missing retained link stage: {record:?}");
    };
    stage.as_bytes().to_vec()
}

fn upload(
    controller: &mut Controller,
    pool: &Pool,
    source: &Path,
    destination: &str,
) -> SftpApproval {
    upload_operation(controller, pool, source, destination, Operation::Copy)
}

fn upload_operation(
    controller: &mut Controller,
    pool: &Pool,
    source: &Path,
    destination: &str,
    operation: Operation,
) -> SftpApproval {
    install_listing(controller, source.parent().unwrap());
    controller.app.panes[0].entries = vec![crate::fs::inspect(source)];
    controller.app.panes[0].show_hidden = true;
    controller.app.panes[0].refilter();
    controller.app.panes[0].select_all();
    let lease = pool.operation_lease(1).unwrap();
    controller.app.install_sftp(
        1,
        destination.into(),
        std::iter::empty(),
        lease.endpoint().unwrap(),
        lease.filesystem_identity(),
    );
    Plan::capture_sftp_transfer(
        &controller.app,
        pool,
        0,
        1,
        operation,
        SftpRoute::Upload,
        Options::default(),
    )
    .unwrap()
}

fn prior_attempt(
    controller: &Controller,
    wire: &Wire,
    id: u64,
) -> (Vec<u8>, Vec<u8>, std::path::PathBuf) {
    let job = controller
        .app
        .operations
        .history
        .iter()
        .find(|job| job.id == id)
        .unwrap();
    assert!(job.can_retry());
    let record = job.record.as_ref().unwrap();
    let failed = record
        .entries
        .iter()
        .find(|entry| entry.kind == EntryKind::File && entry.outcome == Outcome::Failed)
        .unwrap();
    let evidence = failed.recovery.as_ref().and_then(Recovery::sftp).unwrap();
    let Some(OperationPath::Sftp(stage)) = &evidence.stage else {
        panic!("missing stage: {record:?}");
    };
    assert_verified_stage(evidence);
    let data = fs::read(failed.source.as_local().unwrap()).unwrap();
    assert_eq!(wire.entry(stage.as_bytes()).unwrap().data, data);
    let completed = record
        .entries
        .iter()
        .find_map(|entry| match &entry.destination {
            Some(OperationPath::Sftp(path))
                if entry.kind == EntryKind::File && entry.outcome.successful() =>
            {
                Some(path.as_bytes().to_vec())
            }
            _ => None,
        })
        .unwrap_or_default();
    (
        stage.as_bytes().to_vec(),
        completed,
        failed.source.as_local().unwrap().to_owned(),
    )
}

fn assert_verified_stage(evidence: &crate::operations::SftpRecovery) {
    assert_eq!(evidence.phase, SftpRecoveryPhase::Publication);
    assert_eq!(
        evidence.last_acknowledged,
        Some(SftpRecoveryPhase::StageVerified)
    );
    assert_eq!(
        evidence.receipt.issues,
        [(
            crate::ssh::SftpRequest::Publish,
            crate::ssh::SftpRequestIssue::NotSubmitted
        )]
    );
}

fn retry_after_alias_refusal(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: &Pool,
    wire: &Wire,
    parent: u64,
    pending: &Path,
    stage: &[u8],
) {
    assert_eq!(wire.entry(NESTED).unwrap().mode, 0o040700);
    let before = wire.snapshot();
    let rejected = refuse_stage_alias(controller, queue, pool, parent, pending, stage);
    assert_eq!(wire.snapshot(), before);
    controller
        .app
        .operations
        .outbox
        .push(Intent::Retry(rejected));
    submit_with_pool(controller, queue, pool);
    let finished = acknowledge(controller, queue, Decision::Cancel);
    assert_completed(controller, finished, rejected);
}

fn refuse_stage_alias(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: &Pool,
    parent: u64,
    pending: &Path,
    stage: &[u8],
) -> u64 {
    let suffix = stage.rsplit(|byte| *byte == b'/').next().unwrap();
    let name = std::str::from_utf8(suffix).unwrap().to_ascii_uppercase();
    let alias = pending.with_file_name(name);
    fs::rename(pending, &alias).unwrap();
    controller.app.operations.outbox.push(Intent::Retry(parent));
    submit_with_pool(controller, queue, pool);
    let done = acknowledge(controller, queue, Decision::Replace);
    let job = controller.app.operations.history.last().unwrap();
    assert_eq!(job.id, done);
    assert_eq!(job.retry_of, Some(parent));
    let record = job.record.as_ref().unwrap();
    assert!(
        record.entries.iter().any(|entry| {
            entry.outcome == Outcome::Changed && entry.detail.contains("inspect the original job")
        }),
        "{record:?}"
    );
    fs::rename(alias, pending).unwrap();
    done
}

fn assert_completed(controller: &Controller, finished: u64, parent: u64) {
    let job = controller.app.operations.history.last().unwrap();
    assert_eq!(job.id, finished);
    assert_eq!(job.retry_of, Some(parent));
    assert_eq!(job.plan.approved_sftp_route().unwrap().0, SftpRoute::Upload);
    assert_eq!(job.state, JobState::Completed, "{:?}", job.record);
    assert_eq!(job.record.as_ref().unwrap().completed_files(), 1);
}

fn assert_retained_claim(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: &Pool,
    root: &Path,
    stage: &[u8],
) {
    let suffix = stage.rsplit(|byte| *byte == b'/').next().unwrap();
    let source = root.join(std::str::from_utf8(suffix).unwrap());
    fs::write(&source, b"must not target retained stage").unwrap();
    let approval = upload(
        controller,
        pool,
        &source,
        std::str::from_utf8(NESTED).unwrap(),
    );
    let blocked = queue.submit_sftp(approval).unwrap();
    let unrelated = root.join(format!("unrelated-{blocked}"));
    let independent = queue
        .submit(Plan::mkdir(unrelated.clone()), Options::default())
        .unwrap();
    assert_eq!(
        acknowledge(controller, queue, Decision::Cancel),
        independent
    );
    assert!(unrelated.is_dir());
    queue.cancel(blocked);
    let Some(Update::Finished { id, record }) = queue.next(Duration::from_secs(5)) else {
        panic!("stage-targeting job started or did not acknowledge cancellation");
    };
    assert_eq!(id, blocked);
    assert_eq!(record.entries[0].outcome, Outcome::Cancelled);
    assert_eq!(
        record.entries[0].detail,
        "Queued job cancelled; no mutations submitted"
    );
}

fn retry_from_jobs(controller: &mut Controller, queue: &mut Queue, pool: &Pool) -> u64 {
    key(controller, KeyCode::F(9));
    key(controller, KeyCode::Char('r'));
    submit_with_pool(controller, queue, pool);
    acknowledge(controller, queue, Decision::Cancel)
}
