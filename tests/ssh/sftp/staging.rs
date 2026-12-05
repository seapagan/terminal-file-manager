use super::*;
use russh_sftp::{
    de,
    extensions::{
        HARDLINK, HardlinkExtension, LIMITS, LimitsExtension, POSIX_RENAME, PosixRenameExtension,
    },
    protocol::{Data, ExtendedReply, OpenFlags, Packet, Version},
    ser,
};
use std::sync::{Arc, Mutex};
use terminal_file_manager::ssh::{SftpCommit, SftpMutation};

const STAGE: &[u8] = b"/staging/raw-\xff";
const FILE: &[u8] = b"\xff-file-handle";
const FINAL: &[u8] = b"/staging/output";
const LINK: &[u8] = b"/staging/link-\xff";

enum Failure {
    Write,
    Close,
    Hold(oneshot::Sender<server::Handle>, oneshot::Receiver<()>),
    HoldRename(oneshot::Sender<()>, oneshot::Receiver<()>),
    Publish,
    BadSize,
    Changed,
}

pub(super) struct Fixture {
    state: Arc<Mutex<State>>,
    failure: Option<Failure>,
    pub(super) transport: Option<server::Handle>,
}

#[derive(Default)]
struct State {
    writes: Vec<u8>,
    closed: bool,
    destination: Vec<u8>,
}

impl sftp::Handler for Fixture {
    type Error = sftp::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported.into()
    }

    async fn init(
        &mut self,
        _: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        version.extensions.insert(LIMITS.into(), "1".into());
        match self.failure {
            Some(Failure::HoldRename(..)) => {
                version.extensions.insert(POSIX_RENAME.into(), "1".into());
            }
            Some(Failure::Publish) => {
                version.extensions.insert(HARDLINK.into(), "1".into());
            }
            _ => {}
        }
        Ok(version)
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        assert_eq!(path.as_bytes(), STAGE);
        if !flags.contains(OpenFlags::READ) {
            assert_eq!(
                flags.bits(),
                (OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE).bits()
            );
            assert_eq!(attrs.permissions, Some(0o600));
        }
        Ok(Handle {
            id,
            handle: FILE.into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), FILE);
        if matches!(self.failure, Some(Failure::Write)) {
            return Err(StatusCode::PermissionDenied.into());
        }
        {
            let mut state = self.state.lock().unwrap();
            assert_eq!(offset, state.writes.len() as u64);
            state.writes.extend(data);
        }
        match self.failure.take() {
            Some(Failure::Hold(entered, release)) => {
                entered
                    .send(self.transport.take().unwrap())
                    .unwrap_or_else(|_| panic!("write witness lost"));
                let _ = release.await;
            }
            failure => self.failure = failure,
        }
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), FILE);
        if matches!(self.failure, Some(Failure::Close)) {
            return Err(StatusCode::Failure.into());
        }
        self.state.lock().unwrap().closed = true;
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        match path.as_bytes() {
            LINK => Ok(attributes(id, 0o120777, None)),
            STAGE => Ok(self.regular_file(id)),
            _ => Err(StatusCode::NoSuchFile.into()),
        }
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        assert_eq!(path.as_bytes(), LINK);
        Ok(self.regular_file(id))
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        assert_eq!(handle.as_bytes(), FILE);
        let mut attrs = self.regular_file(id);
        if matches!(self.failure, Some(Failure::Changed)) {
            attrs.attrs.mtime = Some(1);
        }
        Ok(attrs)
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        assert_eq!(path.as_bytes(), LINK);
        Ok(Name {
            id,
            files: vec![File::dummy(SftpString::from(b"raw-\xff".as_slice()))],
        })
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        assert!(matches!(path.as_bytes(), LINK | STAGE));
        Ok(Name {
            id,
            files: vec![File::dummy(SftpString::from(STAGE))],
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        assert_eq!(handle.as_bytes(), FILE);
        let state = self.state.lock().unwrap();
        let start = usize::try_from(offset).unwrap();
        let end = (start + 3.min(len as usize)).min(state.writes.len());
        if start >= end {
            return Err(StatusCode::Eof.into());
        }
        Ok(Data {
            id,
            data: state.writes[start..end].to_vec(),
        })
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        match request.as_str() {
            LIMITS => Ok(limits(id)),
            HARDLINK => self.publish(id, data),
            POSIX_RENAME => self.replace(id, data).await,
            _ => panic!("unexpected extension {request}"),
        }
    }
}

impl Fixture {
    fn publish(&self, id: u32, data: Vec<u8>) -> Result<Packet, sftp::StatusReply> {
        let link: HardlinkExtension = de::from_bytes(&mut data.into()).unwrap();
        assert_eq!(link.oldpath.as_bytes(), STAGE);
        assert_eq!(link.newpath.as_bytes(), FINAL);
        let mut state = self.state.lock().unwrap();
        if state.destination.is_empty() {
            state.destination = state.writes.clone();
            Ok(ok(id).into())
        } else {
            Err(StatusCode::Failure.into())
        }
    }

    async fn replace(&mut self, id: u32, data: Vec<u8>) -> Result<Packet, sftp::StatusReply> {
        let rename: PosixRenameExtension = de::from_bytes(&mut data.into()).unwrap();
        assert_eq!(rename.oldpath.as_bytes(), STAGE);
        assert_eq!(rename.newpath.as_bytes(), FINAL);
        let Some(Failure::HoldRename(entered, release)) = self.failure.take() else {
            panic!("unexpected rename");
        };
        {
            let mut state = self.state.lock().unwrap();
            state.destination = std::mem::take(&mut state.writes);
        }
        entered.send(()).unwrap();
        let _ = release.await;
        Ok(ok(id).into())
    }

    fn regular_file(&self, id: u32) -> Attrs {
        let state = self.state.lock().unwrap();
        assert!(state.closed, "validation must follow acknowledged CLOSE");
        let size =
            state.writes.len() as u64 + u64::from(matches!(self.failure, Some(Failure::BadSize)));
        attributes(id, 0o100600, Some(size))
    }
}

fn limits(id: u32) -> Packet {
    let limits = LimitsExtension {
        max_packet_len: 262_144,
        max_read_len: 32_768,
        max_write_len: 32_768,
        max_open_handles: 4,
    };
    ExtendedReply {
        id,
        data: ser::to_bytes(&limits).unwrap().to_vec(),
    }
    .into()
}

fn attributes(id: u32, mode: u32, size: Option<u64>) -> Attrs {
    Attrs {
        id,
        attrs: FileAttributes {
            permissions: Some(mode),
            size,
            ..Default::default()
        },
    }
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

async fn start(
    failures: impl IntoIterator<Item = Option<Failure>>,
) -> (Peer, Arc<Mutex<State>>, UnboundedReceiver<Event>) {
    let state = Arc::new(Mutex::new(State::default()));
    let stages = failures
        .into_iter()
        .map(|failure| Fixture {
            state: state.clone(),
            failure,
            transport: None,
        })
        .collect();
    let (events, received) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        stages,
        events: Some(events),
        ..Subsystem::default()
    })
    .await;
    (peer, state, received)
}

#[tokio::test]
async fn distinguishes_rejected_writes_and_failed_close_from_success() {
    for (failure, kind) in [
        (None, None),
        (Some(Failure::Write), Some(ErrorKind::PermissionDenied)),
        (Some(Failure::Close), Some(ErrorKind::Other)),
        (Some(Failure::BadSize), Some(ErrorKind::InvalidInput)),
    ] {
        let (peer, state, _events) = start([failure]).await;
        let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let source = vec![7; 34 * 1024];
        match (session.stage_sftp(STAGE, &source, None).await, kind) {
            (Ok(_), None) => assert_eq!(state.lock().unwrap().writes, source),
            (Err(SftpMutation::Failed(error)), Some(kind)) => assert_eq!(error.kind(), kind),
            _ => panic!("wrong SFTP staging outcome"),
        }
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn cancellation_after_write_submission_keeps_the_outcome_unknown() {
    interrupted_write(false).await;
}

#[tokio::test]
async fn transport_loss_after_write_submission_keeps_the_outcome_unknown() {
    interrupted_write(true).await;
}

async fn interrupted_write(disconnect: bool) {
    let (started, entered) = oneshot::channel();
    let (cancel, cancelled) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let (peer, state, _events) = start([Some(Failure::Hold(started, held))]).await;
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let (result, ()) = timeout(LIMIT, async {
        tokio::join!(
            session.stage_sftp(STAGE, b"held write", (!disconnect).then_some(cancelled)),
            async {
                let transport = entered.await.unwrap();
                if disconnect {
                    transport
                        .disconnect(
                            Disconnect::ByApplication,
                            "fixture transport lost".into(),
                            String::new(),
                        )
                        .await
                        .unwrap();
                } else {
                    cancel.send(()).unwrap();
                }
            }
        )
    })
    .await
    .unwrap();
    assert!(matches!(
        result,
        Err(SftpMutation::OutcomeUnknown {
            operation: "SFTP write",
            ..
        })
    ));
    assert_eq!(state.lock().unwrap().writes, b"held write");
    if !disconnect {
        let (_, entries) = session.list_sftp(None).await.unwrap();
        assert!(entries.count() > 0);
        session.disconnect().await.unwrap();
    }
    let _ = release.send(());
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn cancelled_rename_is_unknown_even_if_the_server_already_published() {
    let (started, entered) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let (cancel, cancelled) = oneshot::channel();
    let (peer, state, _events) = start([None, Some(Failure::HoldRename(started, held))]).await;
    state.lock().unwrap().destination = b"old".to_vec();
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let stage = session.stage_sftp(STAGE, b"new", None).await.unwrap();
    let (result, ()) = timeout(LIMIT, async {
        tokio::join!(
            stage.commit(FINAL, SftpCommit::Replace, Some(cancelled)),
            async {
                entered.await.unwrap();
                cancel.send(()).unwrap();
            }
        )
    })
    .await
    .unwrap();
    assert!(matches!(
        result,
        Err(SftpMutation::OutcomeUnknown {
            operation: "SFTP replace",
            ..
        })
    ));
    assert_eq!(state.lock().unwrap().destination, b"new");
    let _ = release.send(());
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn read_primitives_preserve_raw_links_and_continue_after_short_reads() {
    let (peer, state, _events) = start([
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(Failure::Changed),
    ])
    .await;
    *state.lock().unwrap() = State {
        writes: b"abcdefgh".to_vec(),
        closed: true,
        ..Default::default()
    };
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let link = session.inspect_sftp(LINK, None).await.unwrap();
    assert_eq!(link.attributes.file_type(), FileType::Symlink);
    assert_eq!(
        session.lstat_sftp(LINK).await.unwrap().file_type(),
        FileType::Symlink
    );
    assert_eq!(link.link_target.unwrap().as_bytes(), b"raw-\xff");
    assert_eq!(link.canonical.unwrap().as_bytes(), STAGE);
    assert_eq!(
        session.read_link_sftp(LINK).await.unwrap().as_bytes(),
        b"raw-\xff"
    );
    assert_eq!(session.stat_sftp(LINK).await.unwrap().size, Some(8));
    check_reads(&session).await;
    let regular = session.inspect_sftp(STAGE, None).await.unwrap();
    assert!(regular.link_target.is_none());
    let changed = session
        .read_sftp_range(STAGE, 0, 4, None)
        .await
        .unwrap_err();
    assert!(changed.to_string().contains("changed while it was opened"));
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

async fn check_reads(session: &terminal_file_manager::ssh::Session) {
    assert_eq!(
        session.read_sftp_range(STAGE, 2, 20, None).await.unwrap(),
        b"cdefgh"
    );
    assert_eq!(
        session.read_sftp_range(STAGE, 3, 4, None).await.unwrap(),
        b"defg"
    );
    assert_eq!(
        session
            .read_sftp_range(LINK, 0, 4, None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(
        session
            .read_sftp_range(STAGE, u64::MAX, 1, None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
}

#[tokio::test]
async fn staging_publication_requires_its_extension_and_preserves_existing_files() {
    for (behavior, occupied) in [
        (Some(Failure::Publish), false),
        (Some(Failure::Publish), true),
        (None, false),
    ] {
        let supported = behavior.is_some();
        let (peer, state, _events) = start([None, behavior]).await;
        let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        if occupied {
            state.lock().unwrap().destination = b"old".to_vec();
        }
        let stage = session.stage_sftp(STAGE, b"new", None).await.unwrap();
        let result = stage.commit(FINAL, SftpCommit::Publish, None).await;
        {
            let state = state.lock().unwrap();
            assert_eq!(state.writes, b"new");
            match (supported, occupied) {
                (true, false) => {
                    result.unwrap();
                    assert_eq!(state.destination, b"new");
                }
                (true, true) => {
                    assert!(
                        matches!(result, Err(SftpMutation::Failed(error)) if error.kind() == ErrorKind::Other)
                    );
                    assert_eq!(state.destination, b"old");
                }
                (false, _) => {
                    assert!(
                        matches!(result, Err(SftpMutation::Failed(error)) if error.kind() == ErrorKind::Unsupported)
                    );
                    assert!(state.destination.is_empty());
                }
            }
        }
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn staging_refuses_invalid_paths_before_sending_mutations() {
    let (peer, _, _events) = start([None]).await;
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    assert!(
        matches!(session.stage_sftp(b"relative", b"data", None).await, Err(SftpMutation::Failed(e)) if e.kind() == ErrorKind::InvalidInput)
    );
    assert!(
        matches!(session.stage_sftp(b"/staging/..", b"data", None).await, Err(SftpMutation::Failed(e)) if e.kind() == ErrorKind::InvalidInput)
    );
    let stage = session.stage_sftp(STAGE, b"new", None).await.unwrap();
    assert!(
        matches!(stage.commit(b"/elsewhere", SftpCommit::Replace, None).await, Err(SftpMutation::Failed(e)) if e.kind() == ErrorKind::InvalidInput)
    );
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}
