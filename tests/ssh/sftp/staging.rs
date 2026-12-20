#[path = "staging/publication.rs"]
mod publication;
#[path = "staging/reads.rs"]
mod reads;
#[path = "staging/writes.rs"]
mod writes;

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
use terminal_file_manager::ssh::{SftpCommit, SftpMutation, SftpRequest, SftpRequestIssue};

const MAX_READ_LEN: u32 = 5;
const STAGE: &[u8] = b"/staging/raw-\xff";
const FILE: &[u8] = b"\xff-file-handle";
const HANDLE_ONLY_PACKET: u64 = 128;
const HANDLE_FILLING_WRITE: &[u8] = &[b'h'; 103];
const FINAL: &[u8] = b"/staging/output";
const LINK: &[u8] = b"/staging/link-\xff";

enum Failure {
    ExclusiveCollision,
    DiscardOwnedStage,
    Write,
    WriteNoAck,
    WriteAndRejectClose,
    WriteAndHoldClose(oneshot::Sender<()>, oneshot::Receiver<()>),
    Close,
    Hold(oneshot::Sender<server::Handle>, oneshot::Receiver<()>),
    HoldRename(oneshot::Sender<()>, oneshot::Receiver<()>),
    Publish,
    UnsupportedLink,
    UnsupportedLinkWithCollision,
    UnsupportedReplaceWithChangedParent,
    DeniedLink,
    UnsupportedReplace,
    BadSize,
    Changed,
    SmallReadLimit,
    WriteLimits { packet: u64, payload: u64 },
    NoWritePayload { reject_close: bool },
    NoLimits,
    OverlongRead,
    CorruptRead,
}

pub(super) struct Fixture {
    state: Arc<Mutex<State>>,
    failure: Option<Failure>,
    pub(super) transport: Option<server::Handle>,
}

#[derive(Default)]
struct State {
    write_requests: usize,
    writes: Vec<u8>,
    chunks: Vec<usize>,
    reads: Vec<(u64, u32)>,
    closed: bool,
    close_requests: usize,
    remove_requests: usize,
    destination: Vec<u8>,
    deny_destination_stat: bool,
    last_stat: Option<SftpString>,
    standard_renames: usize,
    private_stage: Option<SftpString>,
    stage_mtime: Option<u32>,
    parent_replaced: bool,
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
        if !matches!(self.failure, Some(Failure::NoLimits)) {
            version.extensions.insert(LIMITS.into(), "1".into());
        }
        match self.failure {
            Some(
                Failure::HoldRename(..)
                | Failure::UnsupportedReplace
                | Failure::UnsupportedReplaceWithChangedParent,
            ) => {
                version.extensions.insert(POSIX_RENAME.into(), "1".into());
            }
            Some(
                Failure::Publish
                | Failure::UnsupportedLink
                | Failure::UnsupportedLinkWithCollision
                | Failure::DeniedLink,
            ) => {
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
        if path.as_bytes().starts_with(b"/staging/.tfm-stage-") {
            self.state.lock().unwrap().private_stage = Some(path.clone());
        } else {
            assert_eq!(path.as_bytes(), STAGE);
        }
        if flags.contains(OpenFlags::CREATE) {
            assert_eq!(
                (flags - OpenFlags::READ).bits(),
                (OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE).bits()
            );
            assert_eq!(attrs.permissions, Some(0o600));
            if matches!(self.failure, Some(Failure::ExclusiveCollision)) {
                return Err(StatusCode::Failure.into());
            }
        }
        Ok(Handle {
            id,
            handle: self.file_handle().into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), self.file_handle());
        self.state.lock().unwrap().write_requests += 1;
        if matches!(
            self.failure,
            Some(Failure::Write | Failure::WriteAndRejectClose | Failure::WriteAndHoldClose(..))
        ) {
            return Err(StatusCode::PermissionDenied.into());
        }
        {
            let mut state = self.state.lock().unwrap();
            assert_eq!(offset, state.writes.len() as u64);
            state.chunks.push(data.len());
            state.writes.extend(data);
        }
        match self.failure.take() {
            Some(Failure::WriteNoAck) => {
                // The write ran, but this status cannot acknowledge its request.
                return Ok(ok(id | 0x8000_0000));
            }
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
        assert_eq!(handle.as_bytes(), self.file_handle());
        self.state.lock().unwrap().close_requests += 1;
        match self.failure.take() {
            Some(
                Failure::Close
                | Failure::WriteAndRejectClose
                | Failure::NoWritePayload { reject_close: true },
            ) => {
                return Err(StatusCode::Failure.into());
            }
            Some(Failure::WriteAndHoldClose(entered, release)) => {
                entered.send(()).unwrap();
                let _ = release.await;
            }
            failure => self.failure = failure,
        }
        self.state.lock().unwrap().closed = true;
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        self.state.lock().unwrap().last_stat = Some(path.clone());
        match path.as_bytes() {
            LINK => Ok(attributes(id, 0o120777, None)),
            STAGE => Ok(self.regular_file(id)),
            b"/" => Ok(attributes(id, 0o040755, None)),
            b"/staging" => {
                let mode = if self.state.lock().unwrap().parent_replaced {
                    0o120777
                } else {
                    0o040755
                };
                Ok(attributes(id, mode, None))
            }
            FINAL => {
                let state = self.state.lock().unwrap();
                if state.deny_destination_stat {
                    return Err(StatusCode::PermissionDenied.into());
                }
                let size = state.destination.len();
                if size == 0 {
                    Err(StatusCode::NoSuchFile.into())
                } else {
                    Ok(attributes(id, 0o100600, Some(size as u64)))
                }
            }
            _ => {
                let matches = self.state.lock().unwrap().private_stage.as_ref() == Some(&path);
                if matches {
                    Ok(self.regular_file(id))
                } else {
                    Err(StatusCode::NoSuchFile.into())
                }
            }
        }
    }

    async fn rename(
        &mut self,
        id: u32,
        source: SftpString,
        destination: SftpString,
    ) -> Result<Status, Self::Error> {
        let mut state = self.state.lock().unwrap();
        assert!(source.as_bytes() == STAGE || state.private_stage.as_ref() == Some(&source));
        assert_eq!(destination.as_bytes(), FINAL);
        assert_eq!(state.last_stat.as_ref(), Some(&destination));
        state.standard_renames += 1;
        state.destination = std::mem::take(&mut state.writes);
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        let mut state = self.state.lock().unwrap();
        state.remove_requests += 1;
        if !matches!(self.failure, Some(Failure::DiscardOwnedStage)) {
            return Err(StatusCode::PermissionDenied.into());
        }
        assert_eq!(state.private_stage.as_ref(), Some(&path));
        assert_eq!(state.last_stat.as_ref(), Some(&path));
        state.private_stage = None;
        state.writes.clear();
        Ok(ok(id))
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        assert_eq!(path.as_bytes(), LINK);
        Ok(self.regular_file(id))
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        assert_eq!(handle.as_bytes(), FILE);
        let mut attrs = self.file_attributes(id);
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
        let mut state = self.state.lock().unwrap();
        state.reads.push((offset, len));
        let start = usize::try_from(offset).unwrap();
        let returned = if matches!(self.failure, Some(Failure::OverlongRead)) {
            len as usize + 1
        } else {
            3.min(len as usize)
        };
        let end = (start + returned).min(state.writes.len());
        if start >= end {
            return Err(StatusCode::Eof.into());
        }
        let mut data = state.writes[start..end].to_vec();
        if matches!(self.failure, Some(Failure::CorruptRead)) {
            data[0] ^= 1;
        }
        Ok(Data { id, data })
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        match request.as_str() {
            LIMITS => Ok(limits(id, self.failure.as_ref())),
            HARDLINK => self.publish(id, data),
            POSIX_RENAME => self.replace(id, data).await,
            _ => panic!("unexpected extension {request}"),
        }
    }
}

impl Fixture {
    fn file_handle(&self) -> &'static [u8] {
        if matches!(self.failure, Some(Failure::NoWritePayload { .. })) {
            HANDLE_FILLING_WRITE
        } else {
            FILE
        }
    }

    fn regular_file(&self, id: u32) -> Attrs {
        assert!(
            self.state.lock().unwrap().closed,
            "validation must follow acknowledged CLOSE"
        );
        self.file_attributes(id)
    }

    fn file_attributes(&self, id: u32) -> Attrs {
        let state = self.state.lock().unwrap();
        let size =
            state.writes.len() as u64 + u64::from(matches!(self.failure, Some(Failure::BadSize)));
        let mut result = attributes(id, 0o100600, Some(size));
        result.attrs.mtime = state.stage_mtime;
        result
    }
}

fn limits(id: u32, failure: Option<&Failure>) -> Packet {
    let (packet_len, write_len) = match failure {
        Some(Failure::WriteLimits { packet, payload }) => (*packet, *payload),
        Some(Failure::NoWritePayload { .. }) => (HANDLE_ONLY_PACKET, 100),
        _ => (262_144, 32_768),
    };
    let limits = LimitsExtension {
        max_packet_len: packet_len,
        max_read_len: if matches!(failure, Some(Failure::SmallReadLimit)) {
            u64::from(MAX_READ_LEN)
        } else {
            32_768
        },
        max_write_len: write_len,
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
            operation: SftpRequest::Write,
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
