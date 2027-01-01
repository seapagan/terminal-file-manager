use super::*;
use crate::{
    fs::Entry,
    operations::{Operation, SftpPath, SftpRoute, backend::SftpPlan},
    ssh::{Session, test_sftp},
    workers::Pool,
};
use russh_sftp::{
    protocol::{
        Attrs, File, FileAttributes, Handle, Name, SftpHandle, SftpString, Status, StatusCode,
        Version,
    },
    server::{Handler, StatusReply},
};
use std::time::Instant;

mod native;
mod resources;
pub(crate) use native::native_claim_equivalence;
use resources::Traffic;

const OLD: &[u8] = b"/Input/original";
const FINAL: &[u8] = "/Archive/caf\u{e9}".as_bytes();
const ALIAS: &[u8] = "/Archive/cafe\u{301}".as_bytes();

#[derive(Clone, Default)]
struct Namespace {
    published: Arc<AtomicBool>,
    archive_root: bool,
    reply: Arc<Mutex<Option<test_sftp::Gate>>>,
    read: bool,
    count: usize,
    traffic: Arc<Traffic>,
    listing_error: Option<StatusCode>,
    listing_gate: Arc<Mutex<Option<test_sftp::Gate>>>,
}

impl Namespace {
    fn backing_path(&self, path: SftpString) -> SftpString {
        if !self.archive_root {
            return path;
        }
        if path.as_bytes() == b"/" {
            return b"/Archive".as_slice().into();
        }
        [b"/Archive".as_slice(), path.as_bytes()].concat().into()
    }
}

impl Handler for Namespace {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("an aliased contender must not issue a mutation")
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        self.traffic.init.fetch_add(1, Ordering::Relaxed);
        Ok(Version::new())
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        self.traffic.lstat.fetch_add(1, Ordering::Relaxed);
        let published = self.published.load(Ordering::Relaxed);
        let attrs = match self.backing_path(path).as_bytes() {
            b"/" | b"/Archive" | b"/Input" => attrs(0o40755),
            b"/Archive/report" | b"/Archive/Report" => attrs(0o100644),
            name if self.traffic.occupied(name)? => attrs(0o100644),
            OLD if !published => attrs(0o100644),
            FINAL | ALIAS if published => attrs(0o100644),
            _ => return Err(StatusCode::NoSuchFile.into()),
        };
        Ok(Attrs { id, attrs })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let gate = self.listing_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        if let Some(error) = self.listing_error {
            return Err(error.into());
        }
        self.read = false;
        Ok(Handle {
            id,
            handle: self.backing_path(path).into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        self.traffic.readdir.fetch_add(1, Ordering::Relaxed);
        if std::mem::replace(&mut self.read, true) {
            return Err(StatusCode::Eof.into());
        }
        let names: &[&[u8]] = match handle.as_bytes() {
            b"/" => &[b"Archive", b"Input"],
            b"/Archive" if self.published.load(Ordering::Relaxed) => &["caf\u{e9}".as_bytes()],
            b"/Archive" => &[b"Report"],
            _ => panic!("unexpected directory {handle:?}"),
        };
        let mut files: Vec<_> = names.iter().map(|name| File::dummy(*name)).collect();
        if handle.as_bytes() == b"/Archive" {
            for index in 0..self.count {
                files.push(File::dummy(format!("h-{index}")));
                files.push(File::dummy(format!("r-{index}")));
            }
        }
        Ok(Name { id, files })
    }

    async fn open(
        &mut self,
        _: u32,
        path: SftpString,
        flags: russh_sftp::protocol::OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        assert!(flags.contains(russh_sftp::protocol::OpenFlags::EXCLUDE));
        assert!(path.as_bytes().starts_with(b"/Archive/.tfm-stage-"));
        self.traffic
            .attempts
            .lock()
            .unwrap()
            .push(path.as_bytes().to_vec());
        Err(StatusCode::PermissionDenied.into())
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, Self::Error> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    async fn rename(
        &mut self,
        _: u32,
        old: SftpString,
        new: SftpString,
    ) -> Result<Status, Self::Error> {
        assert_eq!(old.as_bytes(), OLD);
        assert_eq!(new.as_bytes(), FINAL);
        assert!(!self.published.swap(true, Ordering::Relaxed));
        let reply = self.reply.lock().unwrap().take().unwrap();
        reply.wait().await;
        Err(StatusCode::ConnectionLost.into())
    }
}

#[tokio::test]
async fn queue_protects_aliased_publication_before_and_after_the_uncertain_reply() {
    let (gate, sent, release) = test_sftp::gate();
    let wire = Namespace::default();
    *wire.reply.lock().unwrap() = Some(gate);
    let (writer, writer_peer) = test_sftp::connect_at(wire.clone(), "fixture@claims").await;
    let (reader, reader_peer) = test_sftp::connect_at(wire.clone(), "fixture@claims").await;
    let writer = Arc::new(writer);
    let reader = Arc::new(reader);
    let (mut driver, owner, owner_pool, contender_pool, contender) =
        start_rename(writer.clone(), reader.clone()).await;
    tokio::time::timeout(Duration::from_secs(5), sent)
        .await
        .unwrap()
        .unwrap();
    tokio::task::spawn_blocking(move || {
        let first = submit(&mut driver, contender.clone(), &contender_pool);
        wait_for_block(&mut driver, first);
        release.send(()).unwrap();
        let record = driver.finish(owner);
        assert_eq!(record.entries[0].outcome, Outcome::OutcomeUnknown);
        let second = submit(&mut driver, contender, &contender_pool);
        wait_for_block(&mut driver, second);
        assert_eq!(driver.coordinator.active(), 0);
        assert_reservation_blocked(&mut driver, second);
        cancel_contenders(&mut driver, &[first, second]);
        drop(owner_pool);
    })
    .await
    .unwrap();
    assert!(wire.published.load(Ordering::Relaxed));
    test_sftp::finish(Arc::try_unwrap(writer).ok().unwrap(), writer_peer).await;
    test_sftp::finish(Arc::try_unwrap(reader).ok().unwrap(), reader_peer).await;
}

async fn start_rename(
    writer: Arc<Session>,
    reader: Arc<Session>,
) -> (Driver, u64, Pool, Pool, Plan) {
    let mut original = permission_plan(&writer, OLD, attrs(0o100644));
    original.operation = Operation::Rename;
    original.incoming_name = Some("caf\u{e9}".into());
    let contender = permission_plan(&reader, ALIAS, attrs(0o100644));
    original.sftp.as_mut().unwrap().destination = contender.sftp.as_ref().unwrap().source.clone();
    tokio::task::spawn_blocking(move || {
        let pool = attached(writer);
        let mut driver = Driver::new();
        let owner = submit(&mut driver, original, &pool);
        driver.pump();
        (driver, owner, pool, attached(reader), contender)
    })
    .await
    .unwrap()
}

fn assert_reservation_blocked(driver: &mut Driver, pending: u64) {
    let directory = tempfile::tempdir().unwrap();
    let local = Plan::mkdir(directory.path().join("unrelated"));
    let owner = 99;
    assert!(driver.coordinator.acquire(owner, &local).unwrap());
    let job = driver.pending.iter().find(|job| job.id == pending).unwrap();
    let crate::operations::OperationPath::Sftp(path) =
        job.plan.operation_source(&job.plan.operands[0]).unwrap()
    else {
        panic!("expected a remote reservation");
    };
    let vacant = path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .child(b"independent")
        .unwrap();
    assert!(matches!(
        qualified_reservation(
            driver,
            owner,
            pending,
            &crate::operations::OperationPath::Sftp(path)
        ),
        Admission::Waiting
    ));
    assert!(matches!(
        qualified_reservation(
            driver,
            owner,
            pending,
            &crate::operations::OperationPath::Sftp(vacant)
        ),
        Admission::Granted
    ));
    driver.coordinator.release(owner);
}

fn qualified_reservation(
    driver: &mut Driver,
    owner: u64,
    pending: u64,
    path: &crate::operations::OperationPath,
) -> Admission {
    let Admission::Inspect(pairs) = reserve(driver, owner, path, Evidence::default()) else {
        panic!("later reservation must qualify the namespace");
    };
    let job = driver.pending.iter().find(|job| job.id == pending).unwrap();
    let evidence = job.qualify_reservation(pairs).unwrap();
    reserve(driver, owner, path, evidence)
}

fn reserve(
    driver: &mut Driver,
    id: u64,
    path: &crate::operations::OperationPath,
    evidence: Evidence,
) -> Admission {
    let (accepted, reply) = mpsc::sync_channel(1);
    receive(
        Message::ReserveDestination {
            id,
            path: path.clone(),
            siblings: Arc::default(),
            evidence,
            accepted,
        },
        &mut driver.active,
        &mut driver.coordinator,
        &driver.updates,
    );
    reply.recv().unwrap().unwrap()
}

fn attrs(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        size: Some(8),
        ..Default::default()
    }
}

fn permission_plan(session: &Session, raw: &[u8], attrs: FileAttributes) -> Plan {
    let path = SftpPath::new(
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
        raw,
    )
    .unwrap();
    let mut plan = Plan::mkdir(Default::default());
    plan.operation = Operation::Permissions(0o600);
    plan.destination = None;
    plan.operands.push(Entry::from_sftp_metadata(
        raw.into(),
        path.filename().into(),
        attrs,
        0,
    ));
    plan.sftp = Some(SftpPlan {
        source: path.parent(),
        destination: None,
        route: SftpRoute::Standalone,
        options: Options::default(),
    });
    plan
}

fn attached(session: Arc<Session>) -> Pool {
    let mut pool = Pool::new(Default::default()).unwrap();
    pool.attach_sftp(session);
    pool
}

fn submit(driver: &mut Driver, plan: Plan, pool: &Pool) -> u64 {
    driver
        .queue
        .submit_sftp(plan.approve_sftp_mutation(pool).unwrap())
        .unwrap()
}

fn wait_for_block(driver: &mut Driver, target: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        driver.pump();
        assert!(
            !driver.active.contains_key(&target),
            "aliased claimant started"
        );
        if driver
            .pending
            .iter()
            .any(|job| job.id == target && job.blocker.is_some())
        {
            return;
        }
        assert!(Instant::now() < deadline, "claim qualification stalled");
        thread::sleep(Duration::from_millis(5));
    }
}

fn cancel_contenders(driver: &mut Driver, ids: &[u64]) {
    for &id in ids {
        driver.queue.cancel(id);
    }
    driver.pump();
    for &expected in ids {
        let Some(Update::Finished { id, record }) = driver.queue.next(Duration::ZERO) else {
            panic!("queued contender must acknowledge cancellation");
        };
        assert_eq!(id, expected);
        assert_eq!(record.entries[0].outcome, Outcome::Cancelled);
    }
}

#[tokio::test]
async fn different_accounts_cannot_disprove_overlap_through_a_restricted_root() {
    let wire = Namespace::default();
    wire.published.store(true, Ordering::Relaxed);
    let (owner, first) = test_sftp::connect_at(wire.clone(), "owner@host").await;
    let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (requester, second) = test_sftp::connect_counting_opens(
        Namespace {
            archive_root: true,
            ..wire
        },
        opens.clone(),
    )
    .await;
    let local = FINAL.strip_prefix(b"/Archive").unwrap();
    let original = permission_plan(&owner, FINAL, owner.lstat_sftp(FINAL).await.unwrap());
    let incoming = permission_plan(
        &requester,
        local,
        requester.lstat_sftp(local).await.unwrap(),
    );
    assert_eq!(
        requester.lstat_sftp(b"/Archive").await.unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    opens.store(0, Ordering::Relaxed);
    let requester = Arc::new(requester);
    let session = requester.clone();
    tokio::task::spawn_blocking(move || {
        let pool = attached(session);
        let mut driver = Driver::new();
        assert!(driver.coordinator.acquire(99, &original).unwrap());
        let target = incoming.operation_source(&incoming.operands[0]).unwrap();
        let id = submit(&mut driver, incoming, &pool);
        wait_for_block(&mut driver, id);
        driver.coordinator.quarantine(99);
        driver.pump();
        assert!(!driver.pending[0].qualifying());
        assert_restricted_reservation(&mut driver, &target);
        assert_eq!(opens.load(Ordering::Relaxed), 0);
        cancel_contenders(&mut driver, &[id]);
    })
    .await
    .unwrap();
    test_sftp::finish(owner, first).await;
    test_sftp::finish(Arc::try_unwrap(requester).ok().unwrap(), second).await;
}

fn assert_restricted_reservation(driver: &mut Driver, target: &crate::operations::OperationPath) {
    let root = tempfile::tempdir().unwrap();
    assert!(
        driver
            .coordinator
            .acquire(98, &Plan::mkdir(root.path().join("local")))
            .unwrap()
    );
    assert!(matches!(
        reserve(driver, 98, target, Evidence::default()),
        Admission::Waiting
    ));
}
