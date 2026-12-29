use super::*;
use crate::operations::{OperationPath, SftpApproval};
use std::{collections::HashSet, sync::atomic::AtomicUsize};

#[derive(Default)]
pub(super) struct Traffic {
    opens: Arc<AtomicUsize>,
    pub(super) init: AtomicUsize,
    pub(super) lstat: AtomicUsize,
    pub(super) readdir: AtomicUsize,
    alias_stage: AtomicBool,
    stage_error: Option<StatusCode>,
    stage_lookups: AtomicUsize,
    pub(super) attempts: Mutex<Vec<Vec<u8>>>,
}

impl Traffic {
    pub(super) fn occupied(&self, name: &[u8]) -> Result<bool, StatusReply> {
        if name.starts_with(b"/Archive/.tfm-stage-") {
            self.stage_lookups.fetch_add(1, Ordering::Relaxed);
            if let Some(error) = self.stage_error {
                return Err(error.into());
            }
            return Ok(self.alias_stage.load(Ordering::Relaxed));
        }
        Ok(name.starts_with(b"/Archive/h-") || name.starts_with(b"/Archive/r-"))
    }

    fn counts(&self) -> [usize; 4] {
        [&*self.opens, &self.init, &self.lstat, &self.readdir].map(|n| n.load(Ordering::Relaxed))
    }

    fn take(&self) -> [usize; 4] {
        [&*self.opens, &self.init, &self.lstat, &self.readdir].map(|n| n.swap(0, Ordering::Relaxed))
    }
}

fn selection(session: &Session, prefix: &str, n: usize) -> Plan {
    let mut plan = permission_plan(session, format!("{prefix}0").as_bytes(), attrs(0o100644));
    for i in 1..n {
        let path = format!("{prefix}{i}");
        plan.operands.push(Entry::from_sftp_metadata(
            path.as_bytes().into(),
            path.rsplit('/').next().unwrap().as_bytes().into(),
            attrs(0o100644),
            0,
        ));
    }
    plan
}

#[tokio::test]
async fn independent_claims_scale_by_branch_and_unique_names() {
    for n in [32, 1024] {
        let wire = Namespace {
            count: n,
            ..Default::default()
        };
        let traffic = wire.traffic.clone();
        let (session, peer) = test_sftp::connect_counting_opens(wire, traffic.opens.clone()).await;
        assert_eq!(session.usable_session_slots(), 1);
        let ssh = Arc::new(session);
        let session = ssh.clone();
        tokio::task::spawn_blocking(move || {
            let pool = attached(session.clone());
            let mut driver = Driver::new();
            let held = selection(&session, "/Archive/h-", n);
            assert!(driver.coordinator.acquire(99, &held).unwrap());
            driver.coordinator.quarantine(99);
            assert!(!driver.coordinator.acquire(98, &held).unwrap());
            assert_eq!(traffic.take(), [0; 4]);
            let scopes = 2 + 3 * n.div_ceil(512);
            for (prefix, expected) in [
                ("/Input/r-", [2, 2, 1, 2]),
                ("/Archive/r-", [2, 2, 2, 2]),
                ("/Archive/v-", [scopes, scopes, 2 + 3 * n, 2]),
            ] {
                let plan = selection(&session, prefix, n);
                submit(&mut driver, plan, &pool);
                let job = driver.submissions.recv().unwrap();
                qualify(&mut driver, job, n, prefix);
                let counts = traffic.take();
                println!("{n} + {n} {prefix}: OPEN/INIT/LSTAT/READDIR {counts:?}");
                assert_eq!(counts, expected);
            }
        })
        .await
        .unwrap();
        test_sftp::finish(Arc::try_unwrap(ssh).ok().unwrap(), peer).await;
    }
}

fn qualify(driver: &mut Driver, job: Submission, n: usize, prefix: &str) {
    let Admission::Inspect(check) = driver
        .coordinator
        .acquire_pending(job.id, &job.plan, &mut None, &Evidence::default())
        .unwrap()
    else {
        panic!("expected qualification")
    };
    assert_eq!(check.scopes.len(), 1);
    assert_eq!(check.scopes[0].held.len(), n);
    assert_eq!(check.scopes[0].requested.len(), n);
    let visits = check.scopes[0].visits.clone();
    let evidence = job.qualify_reservation(check).unwrap();
    let observed = visits.load(Ordering::Relaxed);
    println!(
        "{n} + {n} {prefix}: {observed} component visits, {} owner stamps",
        evidence.owner_count()
    );
    assert_eq!(
        observed,
        if prefix.starts_with("/Input") {
            2 * n
        } else {
            4 * n
        }
    );
    assert_eq!(evidence.owner_count(), 1);
    assert!(matches!(
        driver
            .coordinator
            .acquire_pending(job.id, &job.plan, &mut None, &evidence)
            .unwrap(),
        Admission::Granted
    ));
    driver.coordinator.release(job.id);
}

#[tokio::test]
async fn nonliteral_occupied_spelling_separates_from_vacancy_even_without_listing() {
    for listing_error in [
        None,
        Some(StatusCode::PermissionDenied),
        Some(StatusCode::ConnectionLost),
    ] {
        let wire = Namespace {
            listing_error,
            ..Default::default()
        };
        let (session, peer) = test_sftp::connect(wire).await;
        let ssh = Arc::new(session);
        let session = ssh.clone();
        tokio::task::spawn_blocking(move || {
            let pool = attached(session.clone());
            let mut driver = Driver::new();
            let held = permission_plan(&session, b"/Archive/report", attrs(0o100644));
            assert!(driver.coordinator.acquire(99, &held).unwrap());
            driver.coordinator.quarantine(99);
            let mut incoming = permission_plan(&session, b"/Archive/notes", attrs(0o100644));
            incoming.operation = Operation::Mkdir;
            incoming.operands.clear();
            incoming.incoming_name = Some("notes".into());
            let approval = incoming.sftp.as_mut().unwrap();
            approval.destination = approval.source.clone();
            submit(&mut driver, incoming, &pool);
            let mut job = driver.submissions.recv().unwrap();
            let result = admit(&mut job, &mut driver.coordinator);
            if listing_error == Some(StatusCode::ConnectionLost) {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
                assert!(error.to_string().contains("SFTP directory listing"));
                assert!(job.blocker.is_none());
            } else {
                result.unwrap();
            }
        })
        .await
        .unwrap();
        test_sftp::finish(Arc::try_unwrap(ssh).ok().unwrap(), peer).await;
    }
}

fn admit(job: &mut Submission, coordinator: &mut Coordinator) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !job.admit(coordinator, true)? {
        assert!(
            job.blocker.is_none() && Instant::now() < deadline,
            "unexpected scheduler wait"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!job.qualifying());
    Ok(())
}

#[tokio::test]
async fn blocked_observation_does_not_hold_up_release_local_work_or_cancellation() {
    let (gate, entered, release) = test_sftp::gate();
    let wire = Namespace::default();
    *wire.listing_gate.lock().unwrap() = Some(gate);
    let (session, peer) = test_sftp::connect(wire).await;
    let ssh = Arc::new(session);
    let session = ssh.clone();
    let (mut driver, pool) = tokio::task::spawn_blocking(move || {
        let pool = attached(session.clone());
        let mut driver = Driver::new();
        let held = permission_plan(&session, FINAL, attrs(0o100644));
        assert!(driver.coordinator.acquire(99, &held).unwrap());
        let contender = permission_plan(&session, ALIAS, attrs(0o100644));
        for _ in 0..4 {
            submit(&mut driver, contender.clone(), &pool);
        }
        driver.pump();
        assert_eq!(
            driver.pending.iter().filter(|job| job.qualifying()).count(),
            2
        );
        (driver, pool)
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    tokio::task::spawn_blocking(move || {
        let dir = tempfile::tempdir().unwrap();
        let next = driver
            .queue
            .submit(Plan::mkdir(dir.path().join("local")), Options::default())
            .unwrap();
        driver.pump();
        assert_eq!(driver.finish(next).entries[0].outcome, Outcome::Completed);
        cancel_contenders(&mut driver, &[2, 3, 4]);
        driver.coordinator.release(99);
        let mut job = driver.pending.pop_front().unwrap();
        assert!(job.admit(&mut driver.coordinator, true).unwrap());
        assert!(!job.qualifying());
        drop(pool);
    })
    .await
    .unwrap();
    let _ = release.send(());
    test_sftp::finish(Arc::try_unwrap(ssh).ok().unwrap(), peer).await;
}

#[tokio::test]
async fn repeated_private_upload_reservations_share_one_decision_only_when_contended() {
    for n in [8, 64] {
        let baseline = upload_run(n, false, false).await;
        let competing = upload_run(n, true, false).await;
        let extra: [usize; 4] = std::array::from_fn(|i| competing[i] - baseline[i]);
        println!(
            "{n} exclusive stage attempts: ordinary worker {baseline:?}, reservation delta {extra:?}"
        );
        assert_eq!(extra, [5, 5, 2 + 3 * n, 2]);
    }
}

#[tokio::test]
async fn ambiguous_batch_refuses_every_stage_without_repeating_qualification() {
    let counts = upload_run(32, true, true).await;
    assert_eq!(counts[3], 2, "only one listing including EOF");
}

#[tokio::test]
async fn denied_stage_lookup_fails_the_batch_without_repeating_qualification() {
    let counts = upload_case(32, true, false, Some(StatusCode::PermissionDenied)).await;
    // Each entry still checks the destination and its parents (2 scopes, 3 LSTATs).
    // One failed qualification adds guards, listing, held names and stage lookups.
    assert_eq!(counts, [68, 68, 162, 2]);
}

#[tokio::test]
async fn lost_connection_during_stage_qualification_stops_later_operands() {
    let counts = upload_case(8, true, false, Some(StatusCode::ConnectionLost)).await;
    assert_eq!(counts, [6, 6, 21, 2]);
}

async fn upload_run(n: usize, competing: bool, ambiguous: bool) -> [usize; 4] {
    upload_case(n, competing, ambiguous, None).await
}

fn upload_peer(n: usize, stage_error: Option<StatusCode>) -> Namespace {
    Namespace {
        count: n,
        traffic: Arc::new(Traffic {
            stage_error,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn upload_case(
    n: usize,
    competing: bool,
    ambiguous: bool,
    stage_error: Option<StatusCode>,
) -> [usize; 4] {
    let wire = upload_peer(n, stage_error);
    let traffic = wire.traffic.clone();
    let (session, peer) = test_sftp::connect_counting_opens(wire, traffic.opens.clone()).await;
    let ssh = Arc::new(session);
    let session = ssh.clone();
    let counts = tokio::task::spawn_blocking(move || {
        let pool = attached(session.clone());
        let mut driver = Driver::new();
        let held = selection(&session, "/Archive/h-", n);
        if competing {
            assert!(driver.coordinator.acquire(99, &held).unwrap());
            driver.coordinator.quarantine(99);
        }
        let dir = tempfile::tempdir().unwrap();
        submit_upload(&mut driver, &pool, dir.path(), held.sftp.unwrap().source, n);
        let mut job = driver.submissions.recv().unwrap();
        admit(&mut job, &mut driver.coordinator).unwrap();
        let admission = traffic.take();
        println!("{n} uploads competing={competing} admission {admission:?}");
        assert_eq!(
            admission,
            if competing {
                [5, 5, 2 + 3 * n, 2]
            } else {
                [0; 4]
            }
        );
        traffic.alias_stage.store(ambiguous, Ordering::Relaxed);
        run_uploads(&mut driver, job, &traffic, n, competing);
        traffic.take()
    })
    .await
    .unwrap();
    test_sftp::finish(Arc::try_unwrap(ssh).ok().unwrap(), peer).await;
    counts
}

fn submit_upload(
    driver: &mut Driver,
    pool: &Pool,
    dir: &std::path::Path,
    root: Option<SftpPath>,
    n: usize,
) {
    let files = (0..n)
        .map(|i| {
            let path = dir.join(format!("v-{i}"));
            std::fs::write(&path, b"payload").unwrap();
            path
        })
        .collect();
    let mut plan = Plan::paths(Operation::Copy, files, Some(dir.into())).unwrap();
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: root,
        route: SftpRoute::Upload,
        options: Options::default(),
    });
    driver
        .queue
        .submit_sftp(SftpApproval {
            plan,
            leases: pool.operation_leases(),
            runtime: pool.operation_runtime().unwrap(),
        })
        .unwrap();
}

fn start_upload(driver: &mut Driver, job: Submission) -> u64 {
    let id = job.id;
    start(
        job,
        &mut driver.active,
        &mut driver.coordinator,
        &driver.events,
        &driver.updates,
    );
    id
}

fn run_uploads(driver: &mut Driver, job: Submission, traffic: &Traffic, n: usize, competing: bool) {
    let id = start_upload(driver, job);
    let mut reserved = HashSet::new();
    let mut messages = 0;
    loop {
        let event = driver
            .messages
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        if let Message::Update(Update::Finished { record, .. }) = &event {
            if let Some(error) = traffic.stage_error {
                assert_lookup_failure(record, traffic, error, messages, n);
            } else {
                assert_eq!(messages, if competing { 3 } else { n });
                assert_attempts(record, traffic, n, reserved);
            }
            deliver(driver, event);
            break;
        }
        let Message::ReserveDestination {
            id: owner,
            path: OperationPath::Sftp(path),
            siblings,
            ..
        } = &event
        else {
            panic!("expected stage reservation")
        };
        assert_eq!(*owner, id);
        messages += 1;
        reserved.insert(path.as_bytes().to_vec());
        reserved.extend(siblings.iter().map(|p| p.as_bytes().to_vec()));
        deliver(driver, event);
    }
}

fn assert_lookup_failure(
    record: &Record,
    traffic: &Traffic,
    error: StatusCode,
    messages: usize,
    n: usize,
) {
    let lookups = traffic.stage_lookups.load(Ordering::Relaxed);
    println!(
        "{n} uploads {error}: after admission OPEN/INIT/LSTAT/READDIR {:?}, {lookups} private LSTATs, {messages} reservation messages",
        traffic.counts()
    );
    assert_eq!(record.entries.len(), n);
    assert!(traffic.attempts.lock().unwrap().is_empty());
    assert!(!record.unresolved() && !record.retains_operands());
    for (index, entry) in record.entries.iter().enumerate() {
        assert_eq!(entry.outcome, Outcome::Failed, "{entry:?}");
        assert!(entry.recovery.is_none() && !entry.destination_committed);
        if error == StatusCode::ConnectionLost && index > 0 {
            assert!(
                entry.detail.contains("Remaining entries paused"),
                "{entry:?}"
            );
        } else {
            assert_eq!(entry.detail, format!("SFTP LSTAT failed: {error}"));
        }
    }
    assert_eq!(lookups, n, "qualify the batch only once");
    // A namespace error returns for an atomic snapshot check. Connection loss stops directly.
    let recheck = usize::from(error != StatusCode::ConnectionLost);
    assert_eq!(messages, 2 + recheck);
}

fn assert_attempts(record: &Record, traffic: &Traffic, n: usize, reserved: HashSet<Vec<u8>>) {
    let attempts = traffic.attempts.lock().unwrap();
    assert_eq!(record.entries.len(), n);
    assert_eq!(reserved.len(), n);
    if traffic.alias_stage.load(Ordering::Relaxed) {
        assert!(attempts.is_empty());
        assert!(
            record
                .entries
                .iter()
                .all(|entry| entry.outcome == Outcome::Changed),
            "{record:?}"
        );
    } else {
        assert!(
            record
                .entries
                .iter()
                .all(|entry| entry.outcome == Outcome::Failed),
            "{record:?}"
        );
        assert_eq!(attempts.len(), n);
        assert_eq!(attempts.iter().cloned().collect::<HashSet<_>>(), reserved);
    }
}

fn deliver(driver: &mut Driver, event: Message) {
    receive(
        event,
        &mut driver.active,
        &mut driver.coordinator,
        &driver.updates,
    );
}

#[tokio::test]
async fn released_owner_makes_a_failed_stage_observation_obsolete() {
    let wire = upload_peer(2, Some(StatusCode::PermissionDenied));
    let (gate, entered, release) = test_sftp::gate();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let ssh = Arc::new(session);
    let session = ssh.clone();
    let traffic = wire.traffic.clone();
    let (mut driver, pool, dir, id) = tokio::task::spawn_blocking(move || {
        let pool = attached(session.clone());
        let mut driver = Driver::new();
        let held = selection(&session, "/Archive/h-", 2);
        assert!(driver.coordinator.acquire(99, &held).unwrap());
        let dir = tempfile::tempdir().unwrap();
        submit_upload(&mut driver, &pool, dir.path(), held.sftp.unwrap().source, 2);
        let mut job = driver.submissions.recv().unwrap();
        admit(&mut job, &mut driver.coordinator).unwrap();
        *wire.listing_gate.lock().unwrap() = Some(gate);
        let id = start_upload(&mut driver, job);
        // The first request discovers contention; the expanded request starts observation.
        for _ in 0..2 {
            deliver_reservation(&mut driver);
        }
        (driver, pool, dir, id)
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    tokio::task::spawn_blocking(move || {
        driver.coordinator.release(99);
        release.send(()).unwrap();
        deliver_reservation(&mut driver);
        let record = driver.finish(id);
        assert_eq!(traffic.stage_lookups.load(Ordering::Relaxed), 2);
        // The peer denies exclusive creation, but both stages must reach it.
        assert_eq!(traffic.attempts.lock().unwrap().len(), 2, "{record:?}");
        drop((pool, dir));
    })
    .await
    .unwrap();
    test_sftp::finish(Arc::try_unwrap(ssh).ok().unwrap(), peer).await;
}

fn deliver_reservation(driver: &mut Driver) {
    let timeout = Duration::from_secs(5);
    let event = driver.messages.recv_timeout(timeout).unwrap();
    assert!(matches!(event, Message::ReserveDestination { .. }));
    deliver(driver, event);
}
