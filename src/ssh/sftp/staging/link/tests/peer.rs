use super::super::*;
use crate::ssh::Credentials;
use russh::{
    Channel, ChannelId, SshId,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use russh_sftp::{
    de,
    extensions::PosixRenameExtension,
    protocol::{Attrs, File, Name, Packet, Status},
    server as wire,
};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

pub(super) const STAGE: &[u8] = b"/parent/.tfm-stage-test";
pub(super) const FINAL: &[u8] = b"/parent/final-\xff";
pub(super) const TARGET: &[u8] = b"../dangling-\xfe";
pub(super) const CHANGED: &[u8] = b"../dangling-\xff";

#[derive(Default)]
pub(super) struct State {
    pub(super) writes: Vec<Mutation>,
    pub(super) stage: Option<SftpString>,
    pub(super) destination: Option<SftpString>,
    pub(super) last_lstat: Option<SftpString>,
    pub(super) create_error: Option<StatusCode>,
    pub(super) advertise_link_first: bool,
    pub(super) replace_unsupported: bool,
    pub(super) retarget_on_replace: bool,
    pub(super) rename_error: Option<StatusCode>,
    pub(super) remove_error: Option<StatusCode>,
    pub(super) deny_destination: bool,
    pub(super) deny_stage: bool,
    pub(super) deny_created_stage: bool,
    pub(super) unreadable_link: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Mutation {
    Symlink(SftpString, SftpString),
    Rename,
    PosixRename,
    Remove,
}

#[derive(Clone)]
struct Wire {
    state: Arc<Mutex<State>>,
}

impl wire::Handler for Wire {
    type Error = wire::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("Unexpected SFTP request")
    }

    async fn init(
        &mut self,
        _: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        // Generic hardlink must not be sent for links, even when advertised.
        version
            .extensions
            .insert(extensions::HARDLINK.into(), "1".into());
        version
            .extensions
            .insert(extensions::POSIX_RENAME.into(), "1".into());
        if self.state.lock().unwrap().advertise_link_first {
            version.extensions.insert(
                "symlink-order@rjk.greenend.org.uk".into(),
                "linkpath-targetpath".into(),
            );
        }
        Ok(version)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let mut state = self.state.lock().unwrap();
        state.last_lstat = Some(path.clone());
        let (mode, size) = match path.as_bytes() {
            b"/" | b"/parent" => (0o40755, None),
            STAGE if state.deny_stage => return Err(StatusCode::PermissionDenied.into()),
            FINAL if state.deny_destination => return Err(StatusCode::PermissionDenied.into()),
            STAGE | FINAL => {
                let link = if path.as_bytes() == STAGE {
                    &state.stage
                } else {
                    &state.destination
                };
                let target = link.as_ref().ok_or(StatusCode::NoSuchFile)?;
                (0o120777, Some(target.as_bytes().len() as u64))
            }
            _ => panic!("Unexpected LSTAT path {path:?}"),
        };
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                permissions: Some(mode),
                size,
                ..Default::default()
            },
        })
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let state = self.state.lock().unwrap();
        if state.unreadable_link {
            return Err(StatusCode::PermissionDenied.into());
        }
        let target = match path.as_bytes() {
            STAGE => &state.stage,
            FINAL => &state.destination,
            _ => panic!("Unexpected READLINK path {path:?}"),
        };
        Ok(Name {
            id,
            files: vec![File::dummy(target.clone().ok_or(StatusCode::NoSuchFile)?)],
        })
    }

    async fn symlink(
        &mut self,
        id: u32,
        first: SftpString,
        second: SftpString,
    ) -> Result<Status, Self::Error> {
        let mut state = self.state.lock().unwrap();
        state
            .writes
            .push(Mutation::Symlink(first.clone(), second.clone()));
        let (path, target) = if !state.advertise_link_first {
            (second, first)
        } else {
            (first, second)
        };
        assert_eq!(path.as_bytes(), STAGE);
        assert!(state.stage.is_none());
        if matches!(state.create_error, None | Some(StatusCode::ConnectionLost)) {
            state.stage = Some(target);
            state.deny_stage = state.deny_created_stage;
        }
        state
            .create_error
            .map_or(Ok(ok(id)), |error| Err(error.into()))
    }

    async fn rename(
        &mut self,
        id: u32,
        source: SftpString,
        destination: SftpString,
    ) -> Result<Status, Self::Error> {
        assert_eq!(source.as_bytes(), STAGE);
        assert_eq!(destination.as_bytes(), FINAL);
        let mut state = self.state.lock().unwrap();
        assert_eq!(state.last_lstat.as_ref(), Some(&destination));
        state.writes.push(Mutation::Rename);
        state.destination = state.stage.take();
        state
            .rename_error
            .map_or(Ok(ok(id)), |error| Err(error.into()))
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        assert_eq!(request, extensions::POSIX_RENAME);
        let operands: PosixRenameExtension = de::from_bytes(&mut data.into()).unwrap();
        assert_eq!(operands.oldpath.as_bytes(), STAGE);
        assert_eq!(operands.newpath.as_bytes(), FINAL);
        let mut state = self.state.lock().unwrap();
        assert_eq!(state.last_lstat.as_ref(), Some(&operands.newpath));
        state.writes.push(Mutation::PosixRename);
        if state.retarget_on_replace {
            state.stage = Some(CHANGED.into());
        }
        if state.replace_unsupported {
            return Err(StatusCode::OpUnsupported.into());
        }
        state.destination = state.stage.take();
        Ok(ok(id).into())
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        assert_eq!(path.as_bytes(), STAGE);
        let mut state = self.state.lock().unwrap();
        state.writes.push(Mutation::Remove);
        state.stage = None;
        state
            .remove_error
            .map_or(Ok(ok(id)), |error| Err(error.into()))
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

struct Ssh {
    wire: Wire,
    channel: Option<Channel<server::Msg>>,
}

impl server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!((user, password), ("fixture", "fixture"));
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert!(self.channel.replace(channel).is_none());
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        let stream = self.channel.take().unwrap().into_stream();
        session.channel_success(channel)?;
        wire::run(stream, self.wire.clone()).await;
        Ok(())
    }
}

pub(super) async fn ssh(
    state: State,
    known: bool,
) -> (Session, Arc<Mutex<State>>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Mutex::new(state));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[3; 32]));
    let public = key.public_key().clone();
    let banner = if known {
        "SSH-2.0-OpenSSH_9.9"
    } else {
        "SSH-2.0-TFMFixture"
    };
    let config = Arc::new(server::Config {
        server_id: SshId::Standard(banner.into()),
        keys: vec![key],
        ..Default::default()
    });
    let wire = Wire {
        state: state.clone(),
    };
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        server::run_stream(
            config,
            socket,
            Ssh {
                wire,
                channel: None,
            },
        )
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

pub(super) async fn finish(session: Session, task: tokio::task::JoinHandle<()>) {
    session.disconnect().await.unwrap();
    timeout(CONNECT_TIMEOUT, task).await.unwrap().unwrap();
}
