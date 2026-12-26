//! Password-authenticated SSH over a duplex stream for SFTP wire fixtures.
use super::{Authentication, CONNECT_TIMEOUT, PinnedHost, Session};
use russh::{
    Channel, ChannelId, client,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server as ssh,
};
use russh_sftp::server as sftp;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{io::duplex, time::timeout};

pub(crate) use super::sftp::copy_peer;

pub(crate) fn refuse_publication_after(session: &Session, successful: usize) {
    let mut refusal = session.publication_refusal.lock().unwrap();
    assert!(refusal.is_none());
    *refusal = Some(successful);
}

pub(crate) fn publication_admission(session: &Session) -> Result<(), super::SftpMutation> {
    let mut refusal = session.publication_refusal.lock().unwrap();
    match *refusal {
        None => return Ok(()),
        Some(remaining) if remaining > 0 => {
            *refusal = Some(remaining - 1);
            return Ok(());
        }
        Some(_) => *refusal = None,
    }
    Err(super::SftpMutation::Failed(std::io::Error::new(
        std::io::ErrorKind::ResourceBusy,
        "fixture refused admission before publication",
    )))
}

pub(crate) struct Peer<H> {
    wire: H,
    pending: Option<Channel<ssh::Msg>>,
    exec: ExecReply,
}

pub(crate) enum ExecReply {
    Denied,
    Output {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        status: u32,
        count: Option<Arc<AtomicUsize>>,
    },
}

impl ExecReply {
    pub(crate) fn success(stdout: impl Into<Vec<u8>>) -> Self {
        Self::Output {
            stdout: stdout.into(),
            stderr: Vec::new(),
            status: 0,
            count: None,
        }
    }

    pub(crate) fn counted(mut self, count: Arc<AtomicUsize>) -> Self {
        if let Self::Output { count: counter, .. } = &mut self {
            *counter = Some(count);
        }
        self
    }
}

impl<H: sftp::Handler + Clone + Send + 'static> ssh::Handler for Peer<H> {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<ssh::Auth, Self::Error> {
        assert_eq!((user, password), ("fixture", "fixture"));
        Ok(ssh::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<ssh::Msg>,
        reply: ssh::ChannelOpenHandle,
        _: &mut ssh::Session,
    ) -> Result<(), Self::Error> {
        assert!(self.pending.replace(channel).is_none());
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut ssh::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        let stream = self.pending.take().unwrap().into_stream();
        session.channel_success(channel)?;
        sftp::run(stream, self.wire.clone()).await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _: &[u8],
        session: &mut ssh::Session,
    ) -> Result<(), Self::Error> {
        let pending = self.pending.take().expect("opened fixture exec channel");
        assert_eq!(pending.id(), channel);
        match &self.exec {
            ExecReply::Denied => session.channel_failure(channel)?,
            ExecReply::Output {
                stdout,
                stderr,
                status,
                count,
            } => {
                if let Some(count) = count {
                    count.fetch_add(1, Ordering::Relaxed);
                }
                session.channel_success(channel)?;
                session.data(channel, stdout.clone())?;
                if !stderr.is_empty() {
                    session.extended_data(channel, 1, stderr.clone())?;
                }
                session.exit_status_request(channel, *status)?;
                session.eof(channel)?;
            }
        }
        session.close(channel)
    }
}

pub(crate) async fn connect<H>(wire: H) -> (Session, ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    connect_with_exec(wire, ExecReply::Denied).await
}

pub(crate) async fn connect_with_exec<H>(
    wire: H,
    exec: ExecReply,
) -> (Session, ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    timeout(CONNECT_TIMEOUT, handshake(wire, exec))
        .await
        .unwrap()
}

pub(crate) async fn connect_at<H>(
    wire: H,
    endpoint: &str,
) -> (Session, ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    let (mut session, peer) = connect(wire).await;
    session.direct_endpoint = Some(super::endpoint::Endpoint::parse(endpoint).unwrap());
    (session, peer)
}

async fn handshake<H>(wire: H, exec: ExecReply) -> (Session, ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    let (client_stream, server_stream) = duplex(65536);
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[5; 32]));
    let host_key = key.public_key().clone();
    let config = Arc::new(ssh::Config {
        keys: vec![key],
        ..Default::default()
    });
    let handler = Peer {
        wire,
        pending: None,
        exec,
    };
    let peer = tokio::spawn(ssh::run_stream(config, server_stream, handler));
    let pin = PinnedHost::pinned(host_key.clone());
    let server_software = Arc::clone(&pin.server_software);
    let config = pin.config(russh::Preferred::DEFAULT).unwrap().into();
    let mut handle = client::connect_stream(config, client_stream, pin)
        .await
        .unwrap();
    assert!(
        handle
            .authenticate_password("fixture", "fixture")
            .await
            .unwrap()
            .success()
    );
    let session = Session {
        handle: Arc::new(handle),
        opens: Default::default(),
        forward: Default::default(),
        capacity: Default::default(),
        jumps: Vec::new(),
        direct_endpoint: Some(super::endpoint::Endpoint::parse("fixture@host").unwrap()),
        host_key,
        authentication: Some(Authentication::Password),
        server_software,
        symlink_order: None,
        key_policy: Default::default(),
        ignore: Default::default(),
        publication_refusal: Default::default(),
    };
    (session, peer.await.unwrap().unwrap())
}

pub(crate) async fn finish<H>(session: Session, peer: ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    session.disconnect().await.unwrap();
    timeout(CONNECT_TIMEOUT, peer).await.unwrap().unwrap();
}
