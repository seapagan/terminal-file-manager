use super::*;
use crate::{operations::backend::SftpPlan, ssh::test_sftp};
use std::sync::atomic::AtomicU64;

const OCCUPANT: &[u8] = b"/parent/file";
const PUBLISHED: &[u8] = b"/parent/published";

#[derive(Clone, Default)]
struct Peer {
    size: Arc<AtomicU64>,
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
        Ok(Version::new())
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Attrs, Self::Error> {
        let attrs = match path.as_bytes() {
            b"/" | b"/parent" => FileAttributes {
                permissions: Some(0o40755),
                ..Default::default()
            },
            OCCUPANT => {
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
    let source = dir.path().join("file");
    fs::write(&source, b"incoming payload").unwrap();
    let mut plan = Plan::paths(
        Operation::Move,
        vec![source.clone()],
        Some(dir.path().into()),
    )
    .unwrap();
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: Some(remote_path(&session, b"/parent")),
        route: SftpRoute::Upload,
        options: Options::default(),
    });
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
