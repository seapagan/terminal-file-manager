use super::*;
use crate::{
    fs::Entry,
    operations::{Operation, OperationPath, SftpPath, SftpRoute, backend::SftpPlan},
    ssh::{Session, test_sftp},
};

#[test]
fn admission_slot_stays_occupied_until_cancelled_work_is_acknowledged() {
    let root = tempfile::tempdir().unwrap();
    let cancelled = root.path().join("cancelled");
    let replacement = root.path().join("replacement");
    let mut driver = Driver::new();
    driver.queue.admission_limit = 1;
    let id = driver
        .queue
        .submit(Plan::mkdir(cancelled.clone()), Options::default())
        .unwrap();
    assert_full(&mut driver, &replacement);

    driver.queue.cancel(id);
    driver.pump();
    assert_full(&mut driver, &replacement);
    let Some(Update::Finished {
        id: stopped,
        record,
    }) = driver.queue.next(Duration::ZERO)
    else {
        panic!("expected cancellation acknowledgement");
    };
    assert_eq!(stopped, id);
    assert_eq!(record.entries[0].outcome, Outcome::Cancelled);
    assert!(!cancelled.exists() && !replacement.exists());

    let next = driver
        .queue
        .submit(Plan::mkdir(replacement.clone()), Options::default())
        .unwrap();
    driver.pump();
    assert_eq!(driver.finish(next).entries[0].outcome, Outcome::Completed);
    assert!(replacement.is_dir());
}

fn assert_full(driver: &mut Driver, replacement: &std::path::Path) {
    let failure = driver
        .queue
        .submit(Plan::mkdir(replacement.to_owned()), Options::default())
        .unwrap_err();
    assert_eq!(failure.to_string(), "Operation queue full (1 jobs)");
    assert_eq!(driver.queue.tokens.len(), 1);
}

#[test]
fn blocked_native_tree_does_not_rescan_while_unrelated_work_and_cancel_are_serviced() {
    use crate::operations::locks::DIRECTORY_SCANS;

    let root = tempfile::tempdir().unwrap();
    let tree = root.path().join("tree");
    let held = tree.join("held");
    let output = root.path().join("output");
    std::fs::create_dir(&tree).unwrap();
    std::fs::create_dir(&output).unwrap();
    std::fs::write(&held, b"held").unwrap();
    let reader = Plan::paths(Operation::Copy, vec![held], Some(output)).unwrap();
    let delete = Plan::paths(Operation::Delete, vec![tree], None).unwrap();
    let mut driver = Driver::new();
    assert!(driver.coordinator.acquire(99, &reader).unwrap());
    let id = driver
        .queue
        .submit(delete.clone(), Options::default())
        .unwrap();
    let initial = DIRECTORY_SCANS.with(std::cell::Cell::get);

    for _ in 0..3 {
        driver.pump();
        assert_eq!(driver.pending.len(), 1);
    }
    let mkdir = Plan::mkdir(root.path().join("independent"));
    let next = driver.queue.submit(mkdir, Options::default()).unwrap();
    driver.pump();
    assert_eq!(driver.finish(next).entries[0].outcome, Outcome::Completed);
    driver.queue.cancel(id);
    driver.pump();
    let Some(Update::Finished { record, .. }) = driver.queue.next(Duration::ZERO) else {
        panic!("expected queued cancellation");
    };
    assert_eq!(record.entries[0].outcome, Outcome::Cancelled);
    assert_eq!(DIRECTORY_SCANS.with(std::cell::Cell::get), initial);

    driver.coordinator.release(99);
    assert!(driver.coordinator.acquire(id, &delete).unwrap());
    assert_eq!(DIRECTORY_SCANS.with(std::cell::Cell::get), initial + 1);
}

#[test]
fn held_hard_link_conflict_only_rechecks_inventory_after_release() {
    use crate::operations::locks::DIRECTORY_SCANS;

    let root = tempfile::tempdir().unwrap();
    let tree = root.path().join("tree");
    let held = root.path().join("held");
    let output = root.path().join("output");
    std::fs::create_dir(&tree).unwrap();
    std::fs::create_dir(&output).unwrap();
    std::fs::write(&held, b"held").unwrap();
    std::fs::hard_link(&held, tree.join("alias")).unwrap();
    let reader = Plan::paths(Operation::Copy, vec![held.clone()], Some(output)).unwrap();
    let delete = Plan::paths(Operation::Delete, vec![tree], None).unwrap();
    let mut driver = Driver::new();
    assert!(driver.coordinator.acquire(99, &reader).unwrap());
    let id = driver.queue.preview(delete).unwrap();
    let scans = || DIRECTORY_SCANS.with(std::cell::Cell::get);
    let initial = scans();

    driver.pump();
    assert_eq!(scans(), initial + 1);
    let independent = root.path().join("independent");
    let next = driver
        .queue
        .submit(Plan::mkdir(independent.clone()), Options::default())
        .unwrap();
    for _ in 0..4 {
        driver.pump();
        assert_eq!(driver.pending.len(), 1);
    }
    assert_eq!(driver.finish(next).entries[0].outcome, Outcome::Completed);
    driver.pump();
    assert_eq!(scans(), initial + 1);

    driver.coordinator.release(99);
    driver.pump();
    assert_eq!(scans(), initial + 2);
    assert!(
        matches!(driver.queue.next(Duration::ZERO), Some(Update::Started { id: started }) if started == id)
    );
    let event = driver
        .messages
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(matches!(event, Message::Update(Update::Preview { id: ready, .. }) if ready == id));
    assert_eq!(std::fs::read(&held).unwrap(), b"held");
    assert!(independent.is_dir());
}

#[test]
fn stopping_the_coordinator_cancels_pending_work_before_claim_acquisition() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("must-not-start");
    let mut driver = Driver::new();
    let id = driver
        .queue
        .submit(Plan::mkdir(path.clone()), Options::default())
        .unwrap();
    driver.pending.extend(driver.submissions.try_iter());
    pump(
        &mut driver.pending,
        &mut driver.active,
        &mut driver.coordinator,
        &driver.events,
        &driver.updates,
        true,
    );

    let Some(Update::Finished {
        id: stopped,
        record,
    }) = driver.queue.next(Duration::ZERO)
    else {
        panic!("shutdown must acknowledge pending work without starting it");
    };
    assert_eq!(stopped, id);
    assert_eq!(record.entries[0].outcome, Outcome::Cancelled);
    assert_eq!(driver.coordinator.active(), 0);
    assert!(driver.active.is_empty());
    assert!(!path.exists());
}

#[derive(Clone)]
struct NoSftp;

impl russh_sftp::server::Handler for NoSftp {
    type Error = russh_sftp::server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("a standalone mutation must not reach SFTP on the closed lease");
    }
}

#[tokio::test]
async fn standalone_execution_reports_a_closed_approved_lease_before_any_mutation() {
    let (session, peer) = test_sftp::connect(NoSftp).await;
    let session = Arc::new(session);
    let (plan, source) = permission_plan(&session);
    let (mut driver, pool, id) = queued_standalone(plan, Arc::clone(&session)).await;
    peer.handle()
        .disconnect(
            russh::Disconnect::ByApplication,
            "fixture closed".into(),
            String::new(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !session.is_closed() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("client observes the approved lease closing");

    let record = tokio::task::spawn_blocking(move || {
        driver.pump();
        let result = driver.finish(id);
        assert_eq!(driver.coordinator.active(), 0);
        drop(pool);
        result
    })
    .await
    .unwrap();
    assert_eq!(record.entries.len(), 1);
    let entry = &record.entries[0];
    assert_eq!(entry.source, OperationPath::Sftp(source));
    assert_eq!(entry.outcome, Outcome::Failed);
    assert_eq!(
        entry.detail,
        "Approved SSH connection closed before execution"
    );
    assert!(entry.recovery.is_none());
}

async fn queued_standalone(
    plan: Plan,
    session: Arc<Session>,
) -> (Driver, crate::workers::Pool, u64) {
    tokio::task::spawn_blocking(move || {
        let mut pool = crate::workers::Pool::new(Default::default()).unwrap();
        pool.attach_sftp(session);
        let approval = plan.approve_sftp_mutation(&pool).unwrap();
        let mut driver = Driver::new();
        let id = driver.queue.submit_sftp(approval).unwrap();
        (driver, pool, id)
    })
    .await
    .unwrap()
}

fn permission_plan(session: &Session) -> (Plan, SftpPath) {
    let root = SftpPath::new(
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
        b"/parent",
    )
    .unwrap();
    let source = root.child(b"file-\xff").unwrap();
    let mut plan = Plan::mkdir(Default::default());
    plan.operation = Operation::Permissions(0o600);
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: Some(root),
        destination: None,
        route: SftpRoute::Standalone,
        options: Options::default(),
    });
    plan.operands.push(Entry::from_sftp_metadata(
        source.as_bytes().into(),
        source.filename().into(),
        russh_sftp::protocol::FileAttributes {
            permissions: Some(0o100644),
            ..Default::default()
        },
        0,
    ));
    (plan, source)
}

#[tokio::test]
async fn approved_trash_lease_does_not_authorize_execution_without_preview() {
    let (session, peer) = test_sftp::connect(NoSftp).await;
    let (mut plan, _) = permission_plan(&session);
    plan.operation = Operation::Trash;
    let session = Arc::new(session);
    let shared = Arc::clone(&session);
    tokio::task::spawn_blocking(move || {
        let mut pool = crate::workers::Pool::new(Default::default()).unwrap();
        pool.attach_sftp(shared);
        let unpreviewed = plan.clone().approve_sftp_mutation(&pool).unwrap();
        let mut driver = Driver::new();
        let error = driver.queue.submit_sftp(unpreviewed).unwrap_err();
        assert!(error.to_string().contains("confirm an SSH Trash preview"));
        assert!(driver.submissions.try_recv().is_err());
        let preview = plan.approve_sftp_mutation(&pool).unwrap();
        let id = driver.queue.preview_sftp(preview).unwrap();
        let submission = driver.submissions.try_recv().unwrap();
        assert_eq!(submission.id, id);
        assert!(submission.preview);
        assert!(submission.plan.preview.is_none());
        assert!(driver.coordinator.acquire(id, &submission.plan).unwrap());
        acknowledge_unavailable_trash(&mut driver, id, &submission.plan);
    })
    .await
    .unwrap();
    test_sftp::finish(Arc::try_unwrap(session).ok().unwrap(), peer).await;
}

fn acknowledge_unavailable_trash(driver: &mut Driver, id: u64, plan: &Plan) {
    let reason = "Remote Trash qualification unavailable".to_owned();
    receive(
        Message::Update(Update::TrashUnavailable {
            id,
            reason: reason.clone(),
        }),
        &mut driver.active,
        &mut driver.coordinator,
        &driver.updates,
    );
    assert!(
        matches!(driver.queue.next(Duration::ZERO), Some(Update::TrashUnavailable {
        id: finished, reason: reported,
    }) if finished == id && reported == reason)
    );
    assert!(!driver.queue.tokens.contains_key(&id));
    assert_eq!(driver.coordinator.active(), 0);
    assert!(driver.coordinator.acquire(id, plan).unwrap());
}
