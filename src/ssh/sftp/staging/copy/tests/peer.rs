use super::super::*;
use crate::ssh::Credentials;
use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use russh_sftp::{
    de,
    protocol::{Attrs, Data, ExtendedReply, Handle, Status},
    server as wire,
};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

pub(super) const SOURCE: &[u8] = b"/parent/source-\xff";
pub(super) const FINAL: &[u8] = b"/parent/destination-\xfe";
pub(super) const SOURCE_HANDLE: &[u8] = b"src-\xff";
pub(super) const STAGE_HANDLE: &[u8] = b"stage-\xfe";
pub(super) const CONTENT: &[u8] = b"remote payload";

#[derive(Clone, Copy, Default)]
pub(super) enum Fault {
    #[default]
    None,
    Truncated,
    Changed,
    ShortCopy,
    Corrupt,
    MetadataUnsupported,
    CopyRejected,
    CopyUnknown,
}

pub(super) struct State {
    pub(super) revision: Option<&'static str>,
    pub(super) fault: Fault,
    pub(super) size: u64,
    pub(super) stage: Option<SftpString>,
    pub(super) bytes: Vec<u8>,
    pub(super) reads: Vec<(SftpHandle, u64, u32)>,
    pub(super) writes: usize,
    pub(super) copies: Vec<(u64, u64)>,
    pub(super) closes: Vec<SftpHandle>,
    pub(super) opens: usize,
    pub(super) subsystems: usize,
    pub(super) cancel_on_copy: Option<oneshot::Sender<()>>,
    pub(super) modified: bool,
    pub(super) metadata: FileAttributes,
}

impl Default for State {
    fn default() -> Self {
        Self {
            revision: Some("1"),
            fault: Fault::None,
            size: CONTENT.len() as u64,
            stage: None,
            bytes: Vec::new(),
            reads: Vec::new(),
            writes: 0,
            copies: Vec::new(),
            closes: Vec::new(),
            opens: 0,
            subsystems: 0,
            cancel_on_copy: None,
            modified: false,
            metadata: FileAttributes {
                permissions: Some(0o100600),
                ..Default::default()
            },
        }
    }
}

pub(super) fn source_attrs(size: u64) -> FileAttributes {
    FileAttributes {
        size: Some(size),
        permissions: Some(0o100640),
        atime: Some(5),
        mtime: Some(7),
        ..Default::default()
    }
}

struct Wire(Arc<Mutex<State>>);

impl wire::Handler for Wire {
    type Error = wire::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected SFTP request")
    }

    async fn init(
        &mut self,
        _: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        if let Some(revision) = self.0.lock().unwrap().revision {
            version.extensions.insert(COPY_DATA.into(), revision.into());
        }
        Ok(version)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let state = self.0.lock().unwrap();
        match path.as_bytes() {
            b"/" | b"/parent" => Ok(Attrs {
                id,
                attrs: FileAttributes {
                    permissions: Some(0o40755),
                    ..Default::default()
                },
            }),
            SOURCE => Ok(state.attributes(id, true)),
            FINAL => Err(StatusCode::NoSuchFile.into()),
            _ if state.stage.as_ref() == Some(&path) => Ok(state.attributes(id, false)),
            _ => panic!("unexpected LSTAT path: {path:?}"),
        }
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut state = self.0.lock().unwrap();
        state.opens += 1;
        let handle = if flags.bits() == OpenFlags::READ.bits() {
            if path.as_bytes() == SOURCE {
                SOURCE_HANDLE
            } else {
                assert_eq!(state.stage.as_ref(), Some(&path));
                STAGE_HANDLE
            }
        } else {
            assert_eq!(
                flags.bits(),
                (OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).bits()
            );
            assert_eq!(attrs.permissions, Some(0o600));
            assert!(path.as_bytes().starts_with(b"/parent/.tfm-stage-"));
            assert!(state.stage.replace(path).is_none());
            STAGE_HANDLE
        };
        Ok(Handle {
            id,
            handle: handle.into(),
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.0.lock().unwrap().closes.push(handle);
        Ok(ok(id))
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        assert!(matches!(handle.as_bytes(), SOURCE_HANDLE | STAGE_HANDLE));
        Ok(self
            .0
            .lock()
            .unwrap()
            .attributes(id, handle.as_bytes() == SOURCE_HANDLE))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        mut attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), STAGE_HANDLE);
        let mut state = self.0.lock().unwrap();
        if matches!(state.fault, Fault::MetadataUnsupported) {
            return Err(StatusCode::OpUnsupported.into());
        }
        attrs.permissions = attrs.permissions.map(|mode| 0o100000 | mode);
        state.metadata = attrs;
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let mut state = self.0.lock().unwrap();
        state.reads.push((handle.clone(), offset, len));
        let bytes = match handle.as_bytes() {
            SOURCE_HANDLE if matches!(state.fault, Fault::Truncated) => &CONTENT[..3],
            SOURCE_HANDLE => CONTENT,
            STAGE_HANDLE => &state.bytes,
            _ => panic!("unexpected READ handle"),
        };
        let offset = offset as usize;
        if offset >= bytes.len() {
            return Err(StatusCode::Eof.into());
        }
        // Deliberately short positive reads, including checksum rereads.
        let end = bytes.len().min(offset + (len as usize).min(3));
        Ok(Data {
            id,
            data: bytes[offset..end].to_vec(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), STAGE_HANDLE);
        let mut state = self.0.lock().unwrap();
        state.writes += 1;
        assert_eq!(offset, state.bytes.len() as u64);
        state.bytes.extend(bytes);
        if matches!(state.fault, Fault::Changed) {
            state.modified = true;
        }
        Ok(ok(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        extension: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        assert_eq!(extension, COPY_DATA);
        let request = de::from_bytes::<CopyRequest>(&mut data.into()).unwrap();
        let mut state = self.0.lock().unwrap();
        assert_eq!(request.source.as_bytes(), SOURCE_HANDLE);
        assert_eq!(request.stage.as_bytes(), STAGE_HANDLE);
        assert_eq!(request.source_offset, request.stage_offset);
        assert_ne!(request.length, 0);
        state.copies.push((request.source_offset, request.length));
        if matches!(state.fault, Fault::CopyRejected) {
            return Err(StatusCode::OpUnsupported.into());
        }
        state.apply_copy(request.length);
        if let Some(cancel) = state.cancel_on_copy.take() {
            cancel.send(()).unwrap();
        }
        if matches!(state.fault, Fault::CopyUnknown) {
            return Ok(ExtendedReply {
                id,
                data: Vec::new(),
            }
            .into());
        }
        Ok(ok(id).into())
    }
}

impl State {
    fn attributes(&self, id: u32, source: bool) -> Attrs {
        let mut attrs = if source {
            source_attrs(self.size)
        } else {
            let mut attrs = self.metadata.clone();
            attrs.size = Some(self.bytes.len() as u64);
            attrs
        };
        if source && self.modified {
            attrs.mtime = Some(8);
        }
        Attrs { id, attrs }
    }

    fn apply_copy(&mut self, length: u64) {
        let take = (length as usize).min(CONTENT.len());
        let take = if matches!(self.fault, Fault::ShortCopy) {
            take - 1
        } else {
            take
        };
        self.bytes.extend(&CONTENT[..take]);
        if matches!(self.fault, Fault::Corrupt) {
            self.bytes[0] ^= 1;
        }
        if matches!(self.fault, Fault::Changed) {
            self.modified = true;
        }
    }
}

#[derive(Deserialize)]
struct CopyRequest {
    source: SftpHandle,
    source_offset: u64,
    length: u64,
    stage: SftpHandle,
    stage_offset: u64,
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

struct Ssh {
    state: Arc<Mutex<State>>,
    channel: Option<Channel<server::Msg>>,
}

impl server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.state.lock().unwrap().subsystems > 0 {
            reply
                .reject(russh::ChannelOpenFailure::ResourceShortage)
                .await;
        } else {
            assert!(self.channel.replace(channel).is_none());
            reply.accept().await;
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        self.state.lock().unwrap().subsystems += 1;
        let stream = self.channel.take().unwrap().into_stream();
        session.channel_success(channel)?;
        wire::run(stream, Wire(self.state.clone())).await;
        Ok(())
    }
}

pub(super) async fn start(
    state: State,
) -> (Session, Arc<Mutex<State>>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Mutex::new(state));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[4; 32]));
    let public = key.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let handler = Ssh {
        state: state.clone(),
        channel: None,
    };
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        server::run_stream(config, socket, handler)
            .await
            .unwrap()
            .await
            .unwrap();
    });
    let session = Session::connect(
        "127.0.0.1",
        port,
        "fixture",
        public,
        Credentials::Password("fixture"),
    )
    .await
    .unwrap();
    (session, state, task)
}

pub(super) async fn finish(session: Session, peer: tokio::task::JoinHandle<()>) {
    session.disconnect().await.unwrap();
    timeout(CONNECT_TIMEOUT, peer).await.unwrap().unwrap();
}
