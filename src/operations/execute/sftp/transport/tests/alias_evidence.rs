use super::*;
use crate::{operations::backend::SftpPlan, ssh::test_sftp};
use std::sync::atomic::{AtomicU64, AtomicUsize};

const OCCUPANT: &[u8] = b"/parent/file";
const PUBLISHED: &[u8] = b"/parent/published";

#[derive(Clone, Default)]
struct Peer {
    size: Arc<AtomicU64>,
    init: Arc<AtomicUsize>,
    lookups: Arc<AtomicUsize>,
    stall: Arc<Mutex<Option<test_sftp::Gate>>>,
    cancel_on_lookup: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl Handler for Peer {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected mutation or listing in alias evidence test")
    }

    async fn init(
        &mut self,
        _: u32,
        _: HashMap<String, String>,
    ) -> std::result::Result<Version, Self::Error> {
        self.init.fetch_add(1, Ordering::Relaxed);
        Ok(Version::new())
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Attrs, Self::Error> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        if path.as_bytes() == b"/parent/slow" {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let gate = self.stall.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        let attrs = match path.as_bytes() {
            b"/" | b"/parent" => FileAttributes {
                permissions: Some(0o40755),
                ..Default::default()
            },
            OCCUPANT | b"/parent/slow" => {
                crate::ssh::test_sftp::copy_peer::source_attrs(self.size.load(Ordering::Relaxed))
            }
            PUBLISHED => crate::ssh::test_sftp::copy_peer::source_attrs(7),
            b"/parent/cancel" => {
                if let Some(cancel) = self.cancel_on_lookup.lock().unwrap().take() {
                    cancel.send(()).unwrap();
                }
                return Err(StatusCode::NoSuchFile.into());
            }
            b"/parent/missing" => return Err(StatusCode::NoSuchFile.into()),
            _ => panic!("unexpected LSTAT {path:?}"),
        };
        Ok(Attrs { id, attrs })
    }
}

#[tokio::test]
async fn session_requalifies_the_approved_occupant_before_starting_publication() {
    let wire = Peer::default();
    wire.size.store(13, Ordering::Relaxed);
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (mut plan, source) = upload_plan(&session, dir.path());
    plan.committed_destinations
        .insert(OperationPath::Sftp(remote_path(&session, PUBLISHED)));

    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |event| {
            assert!(matches!(
                event,
                Event::Conflict {
                    replace_available: true,
                    ..
                }
            ));
            wire.size.store(17, Ordering::Relaxed);
            Decision::Replace
        },
    )
    .await;
    assert_eq!(record.entries.len(), 1);
    assert_eq!(record.entries[0].outcome, Outcome::Changed);
    assert!(!record.entries[0].destination_committed);
    assert_eq!(fs::read(source).unwrap(), b"incoming payload");
    assert_eq!(session.lstat_sftp(OCCUPANT).await.unwrap().size, Some(17));
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn a_worker_waiting_for_remote_attributes_can_cancel_without_an_open() {
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) = test_sftp::connect_counting_opens(Peer::default(), opens.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (plan, source) = upload_plan(&session, dir.path());
    let (idle, busy) = oneshot::channel();
    let (hold, held) = oneshot::channel();
    let owner = session.with_sftp_browse(None, async |_| {
        hold.send(()).unwrap();
        busy.await.unwrap();
        Ok(())
    });
    let job = async {
        held.await.unwrap();
        let cancel = AtomicBool::new(false);
        let operation =
            execute_with_transport(&plan, Options::default(), &cancel, &session, |_| {
                panic!("the waiting job reached conflict or staging")
            });
        tokio::pin!(operation);
        tokio::select! {
            biased;
            _ = &mut operation => panic!("the job bypassed the held slot"),
            () = std::future::ready(()) => {}
        }
        cancel.store(true, Ordering::Relaxed);
        let result = tokio::time::timeout(Duration::from_secs(3), operation)
            .await
            .unwrap();
        assert_eq!(result.entries[0].outcome, Outcome::Cancelled);
        assert!(!result.entries[0].destination_committed);
        assert_eq!(opens.load(Ordering::Relaxed), 1);
        idle.send(()).unwrap();
    };
    let (owner, ()) = tokio::join!(owner, job);
    owner.unwrap();
    assert_eq!(fs::read(source).unwrap(), b"incoming payload");
    test_sftp::finish(session, peer).await;
}

fn upload_plan(session: &Session, root: &Path) -> (Plan, std::path::PathBuf) {
    let source = root.join("file");
    fs::write(&source, b"incoming payload").unwrap();
    let mut plan = Plan::paths(Operation::Move, vec![source.clone()], Some(root.into())).unwrap();
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: Some(remote_path(session, b"/parent")),
        route: SftpRoute::Upload,
        options: Options::default(),
    });
    (plan, source)
}

#[tokio::test]
async fn alias_attribute_windows_keep_reply_order_and_release_after_cancellation() {
    let wire = Peer::default();
    wire.size.store(13, Ordering::Relaxed);
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let paths = [OCCUPANT, b"/parent/missing", PUBLISHED, OCCUPANT, PUBLISHED];
    let observed = session.lstat_sftp_group(&paths, None).await.unwrap();
    let sizes: Vec<_> = observed
        .into_iter()
        .map(|item| match item {
            Ok(attrs) => attrs.size,
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => panic!("{error}"),
        })
        .collect();
    assert_eq!(sizes, [Some(13), None, Some(7), Some(13), Some(7)]);

    let (send, receive) = oneshot::channel();
    *wire.cancel_on_lookup.lock().unwrap() = Some(send);
    let cancelled = session
        .lstat_sftp_group(&[b"/parent/cancel", OCCUPANT], Some(receive))
        .await
        .unwrap_err();
    assert_eq!(cancelled.kind(), io::ErrorKind::Interrupted);
    let current = tokio::time::timeout(Duration::from_secs(3), session.lstat_sftp(OCCUPANT))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.size, Some(13));
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn full_claim_group_progresses_beyond_thirty_seconds_in_one_exchange() {
    let wire = Peer::default();
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) = test_sftp::connect_counting_opens(wire.clone(), opens.clone()).await;
    // Delay one reply per four-request window: 128 windows take at least 32 s.
    let paths = [b"/parent/slow".as_slice(), OCCUPANT, PUBLISHED, OCCUPANT].repeat(128);
    let started = std::time::Instant::now();
    let results = tokio::time::timeout(
        Duration::from_secs(60),
        session.lstat_sftp_group(&paths, None),
    )
    .await
    .unwrap();
    println!(
        "512-name group: {:?}, OPEN={}, INIT={}, LSTAT={}",
        started.elapsed(),
        opens.load(Ordering::Relaxed),
        wire.init.load(Ordering::Relaxed),
        wire.lookups.load(Ordering::Relaxed)
    );
    let results = results.unwrap();
    assert_eq!(results.len(), 512);
    assert!(results.iter().all(std::result::Result::is_ok));
    assert_eq!(opens.load(Ordering::Relaxed), 1);
    assert_eq!(wire.init.load(Ordering::Relaxed), 1);
    assert_eq!(wire.lookups.load(Ordering::Relaxed), 512);
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn stalled_claim_window_stops_the_group() {
    let wire = Peer::default();
    let (gate, entered, release) = test_sftp::gate();
    *wire.stall.lock().unwrap() = Some(gate);
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let lookup = session.lstat_sftp_group(&[OCCUPANT; 512], None);
    let (result, entered) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(35), lookup),
        tokio::time::timeout(Duration::from_secs(5), entered)
    );
    entered.unwrap().unwrap();
    let _ = release.send(());
    assert_eq!(result.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(wire.lookups.load(Ordering::Relaxed) <= 4);
    test_sftp::finish(session, peer).await;
}
