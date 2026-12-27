use super::*;
use crate::{operations::backend::SftpPlan, ssh::test_sftp};
use std::sync::atomic::AtomicUsize;

pub(super) const DESTINATION: &[u8] = b"/fixture-\xff/tree";
pub(super) const SECOND: &[u8] = b"/fixture-\xff/second";
const REJECTION: &str = "fixture rejected MKDIR";

impl DirectoryPeer {
    pub(super) async fn create_directory(
        &self,
        id: u32,
        path: &[u8],
        attrs: FileAttributes,
    ) -> std::result::Result<Status, StatusReply> {
        if path == DESTINATION
            && let Some(late) = &self.late_mkdir
        {
            return late.mkdir(id).await;
        }
        let mode = match path {
            EMPTY => directory_attrs().permissions.unwrap(),
            SECOND => 0o40000 | attrs.permissions.unwrap(),
            _ => panic!("unexpected MKDIR"),
        };
        assert!(self.directory.lock().unwrap().replace(mode).is_none());
        Ok(ok(id))
    }

    pub(super) fn change_directory_mode(&self, path: &[u8], permissions: Option<u32>) {
        assert!(matches!(path, EMPTY | SECOND));
        if path == EMPTY {
            assert_eq!(permissions, Some(0o700));
        }
        let mode = 0o40000 | permissions.unwrap();
        assert!(self.directory.lock().unwrap().replace(mode).is_some());
    }
}

#[derive(Clone, Copy)]
enum Reply {
    Occupied,
    Absent,
    LookupFailure(StatusCode),
    Lost,
}

#[derive(Clone)]
pub(super) struct LateMkdir {
    store: Arc<tempfile::TempDir>,
    reply: Reply,
    attempts: Arc<AtomicUsize>,
    gate: Arc<Mutex<Option<test_sftp::Gate>>>,
}

impl LateMkdir {
    fn new(reply: Reply, gate: Option<test_sftp::Gate>) -> Self {
        Self {
            store: Arc::new(tempfile::tempdir().unwrap()),
            reply,
            attempts: Arc::default(),
            gate: Arc::new(Mutex::new(gate)),
        }
    }

    fn path(&self) -> std::path::PathBuf {
        self.store.path().join("tree")
    }

    async fn connect(
        &self,
    ) -> (
        Session,
        russh::server::RunningSession<test_sftp::Peer<DirectoryPeer>>,
    ) {
        test_sftp::connect(DirectoryPeer {
            late_mkdir: Some(self.clone()),
            ..Default::default()
        })
        .await
    }

    pub(super) async fn attributes(&self) -> std::result::Result<FileAttributes, StatusReply> {
        if self.attempts.load(Ordering::Relaxed) != 0
            && let Reply::LookupFailure(code) = self.reply
        {
            let gate = self.gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.wait().await;
            }
            return Err(code.into());
        }
        let metadata = self
            .path()
            .symlink_metadata()
            .map_err(|_| StatusCode::NoSuchFile)?;
        Ok(if metadata.is_dir() {
            directory_attrs()
        } else {
            FileAttributes {
                permissions: Some(0o100644),
                size: Some(metadata.len()),
                ..Default::default()
            }
        })
    }

    async fn mkdir(&self, id: u32) -> std::result::Result<Status, StatusReply> {
        let path = self.path();
        assert!(!path.exists());
        assert_eq!(self.attempts.fetch_add(1, Ordering::Relaxed), 0);
        match self.reply {
            Reply::Occupied => fs::write(path, b"wire sentinel").unwrap(),
            Reply::Lost => {
                fs::create_dir(path).unwrap();
                let gate = self.gate.lock().unwrap().take().unwrap();
                gate.wait().await;
                return Ok(ok(id));
            }
            Reply::Absent | Reply::LookupFailure(_) => {}
        }
        Err(StatusCode::Failure.with_message(REJECTION))
    }
}

#[tokio::test]
async fn generic_mkdir_status_reviews_only_a_confirmed_transfer_contender() {
    for (reply, operation, expected) in [
        (Reply::Occupied, Operation::Move, Outcome::Skipped),
        (Reply::Absent, Operation::Move, Outcome::Failed),
        (Reply::Occupied, Operation::Mkdir, Outcome::Failed),
    ] {
        let native = tempfile::tempdir().unwrap();
        let source = make_source(native.path());
        let late = LateMkdir::new(reply, None);
        let (record, reviews) = review_definite_mkdir(&late, &source, operation).await;
        let entry = &record.entries[0];
        assert_eq!(entry.outcome, expected, "{record:?}");
        assert_eq!(reviews, usize::from(expected == Outcome::Skipped));
        assert!(!entry.created_directory && entry.recovery.is_none());
        if expected == Outcome::Failed {
            assert_mkdir_rejection(entry, Outcome::Failed);
        }
        if matches!(reply, Reply::Occupied) {
            assert_eq!(fs::read(late.path()).unwrap(), b"wire sentinel");
        }
        assert_eq!(late.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(fs::read(source.join("child")).unwrap(), b"source");
    }
}

fn assert_mkdir_rejection(entry: &EntryResult, expected: Outcome) {
    assert_eq!(entry.outcome, expected, "{entry:?}");
    assert!(entry.detail.starts_with("SFTP MKDIR failed"), "{entry:?}");
    assert!(entry.detail.ends_with(REJECTION), "{entry:?}");
    assert!(!entry.created_directory && !entry.destination_committed);
    assert!(entry.recovery.is_none(), "{entry:?}");
}

#[tokio::test]
async fn rejected_mkdir_preserves_diagnostic_and_only_connection_failure_pauses_move() {
    for (status, moved) in [
        (StatusCode::ConnectionLost, false),
        (StatusCode::PermissionDenied, true),
    ] {
        check_lookup_failure(status, moved).await;
    }
}

async fn check_lookup_failure(status: StatusCode, moved: bool) {
    let local = tempfile::tempdir().unwrap();
    let source = make_source(local.path());
    let second = local.path().join("second");
    fs::create_dir(&second).unwrap();
    let late = LateMkdir::new(Reply::LookupFailure(status), None);
    let (session, peer) = late.connect().await;
    let mut plan = mkdir_plan(&session, &source, Operation::Move);
    plan.operands.push(crate::fs::inspect(&second));
    let record = move_without_review(&session, &plan, &AtomicBool::new(false)).await;
    assert_mkdir_rejection(&record.entries[0], Outcome::Failed);
    assert_eq!(fs::read(source.join("child")).unwrap(), b"source");
    check_second_entry(&session, &record.entries[1], &second, moved).await;
    test_sftp::finish(session, peer).await;
}

async fn move_without_review(session: &Session, plan: &Plan, cancel: &AtomicBool) -> Record {
    execute_with_transport(plan, Options::default(), cancel, session, |event| {
        assert!(matches!(event, Event::Progress { .. }), "{event:?}");
        Decision::Skip
    })
    .await
}

async fn check_second_entry(session: &Session, entry: &EntryResult, source: &Path, moved: bool) {
    // The SSH transport still serves requests after the observation error.
    assert!(TransferTransport::stat(session, ROOT, None).await.is_ok());
    let destination = TransferTransport::stat(session, SECOND, None).await;
    if moved {
        assert!(destination.unwrap().is_dir());
        assert_eq!(entry.outcome, Outcome::Completed, "{entry:?}");
        assert!(!source.exists());
    } else {
        assert_eq!(destination.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(entry.outcome, Outcome::Failed, "{entry:?}");
        assert!(!entry.destination_committed);
        assert!(source.is_dir());
    }
}

#[tokio::test]
async fn cancellation_during_mkdir_recheck_keeps_the_definite_rejection() {
    let native = tempfile::tempdir().unwrap();
    let source = make_source(native.path());
    let (gate, inspecting, release) = test_sftp::gate();
    let late = LateMkdir::new(
        Reply::LookupFailure(StatusCode::PermissionDenied),
        Some(gate),
    );
    let (session, peer) = late.connect().await;
    let plan = mkdir_plan(&session, &source, Operation::Move);
    let cancel = AtomicBool::new(false);
    let worker = move_without_review(&session, &plan, &cancel);
    let cancel_during_recheck = async {
        inspecting.await.unwrap();
        cancel.store(true, Ordering::Relaxed);
    };
    let (record, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(worker, cancel_during_recheck)
    })
    .await
    .unwrap();
    assert_mkdir_rejection(&record.entries[0], Outcome::Cancelled);
    assert_eq!(fs::read(source.join("child")).unwrap(), b"source");
    release.send(()).unwrap();
    test_sftp::finish(session, peer).await;
}

async fn review_definite_mkdir(
    late: &LateMkdir,
    source: &Path,
    operation: Operation,
) -> (Record, usize) {
    let (session, peer) = late.connect().await;
    let plan = mkdir_plan(&session, source, operation);
    let mut reviews = 0;
    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |event| {
            let Event::Conflict { destination, .. } = event else {
                panic!("unexpected event")
            };
            assert_eq!(destination.remote_path(), Some(DESTINATION));
            reviews += 1;
            Decision::Skip
        },
    )
    .await;
    test_sftp::finish(session, peer).await;
    (record, reviews)
}

#[tokio::test]
async fn lost_mkdir_reply_keeps_the_created_directory_out_of_conflict_review_and_retry() {
    let native = tempfile::tempdir().unwrap();
    let source = make_source(native.path());
    let (gate, applied, release) = test_sftp::gate();
    let late = LateMkdir::new(Reply::Lost, Some(gate));
    let (session, peer) = late.connect().await;
    let plan = mkdir_plan(&session, &source, Operation::Move);
    let cancel = AtomicBool::new(false);
    let worker = move_without_review(&session, &plan, &cancel);
    let disconnect = async {
        applied.await.unwrap();
        test_sftp::disconnect_peer(&peer).await;
    };
    let (record, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(worker, disconnect)
    })
    .await
    .unwrap();
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::OutcomeUnknown);
    let Some(Recovery::Sftp(recovery)) = &entry.recovery else {
        panic!("missing MKDIR recovery")
    };
    assert_eq!(recovery.receipt.unresolved(), Some(SftpRequest::Mkdir));
    assert!(plan.retry(&record).is_err());
    assert!(!entry.created_directory);
    assert!(late.path().is_dir());
    assert_eq!(fs::read(source.join("child")).unwrap(), b"source");
    release.send(()).unwrap();
    peer.await.unwrap();
}

fn make_source(parent: &Path) -> std::path::PathBuf {
    let source = parent.join("tree");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("child"), b"source").unwrap();
    source
}

fn mkdir_plan(session: &Session, source: &Path, operation: Operation) -> Plan {
    let mut plan = if operation == Operation::Mkdir {
        let mut plan = Plan::mkdir("unused".into());
        plan.incoming_name = Some("tree".into());
        plan
    } else {
        Plan::paths(operation, vec![source.into()], Some(source.into())).unwrap()
    };
    plan.destination = None;
    let root = remote_path(session, ROOT);
    plan.sftp = Some(SftpPlan {
        source: (operation == Operation::Mkdir).then(|| root.clone()),
        destination: Some(root),
        route: if operation == Operation::Mkdir {
            SftpRoute::Standalone
        } else {
            SftpRoute::Upload
        },
        options: Options::default(),
    });
    plan
}
