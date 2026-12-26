//! Password-authenticated SSH over a duplex stream for SFTP wire fixtures.
use super::{Authentication, CONNECT_TIMEOUT, PinnedHost, Session};
use russh::{
    Channel, ChannelId, client,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server as ssh,
};
use russh_sftp::server as sftp;
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::{copy_bidirectional, duplex, join},
    sync::{oneshot, watch},
    time::timeout,
};

pub(crate) use super::sftp::copy_peer;

pub(crate) async fn wait_for_browse_waiter(session: &Session) {
    session.capacity.wait_for_browse_waiter().await;
}

pub(crate) async fn wait_for_release(session: &Session) {
    let _ = session
        .opens
        .releases
        .subscribe()
        .wait_for(|count| *count != 0)
        .await;
}

pub(crate) async fn disconnect_peer<H: ssh::Handler>(peer: &ssh::RunningSession<H>) {
    peer.handle()
        .disconnect(
            russh::Disconnect::ByApplication,
            String::new(),
            String::new(),
        )
        .await
        .unwrap();
}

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
    pending: HashMap<ChannelId, Channel<ssh::Msg>>,
    gated_close: Option<ChannelId>,
    exec: ExecReply,
    opens: Option<Arc<AtomicUsize>>,
    control: Option<ChannelControl>,
}

#[derive(Clone, Default)]
pub(crate) struct ChannelControl(Arc<ChannelGates>);

#[derive(Default)]
struct ChannelGates {
    open: Mutex<Option<Gate>>,
    close: Mutex<Option<Gate>>,
    closed: watch::Sender<usize>,
}

pub(crate) struct Gate {
    arrived: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
}

pub(crate) fn gate() -> (Gate, oneshot::Receiver<()>, oneshot::Sender<()>) {
    let (arrived, seen) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    (Gate { arrived, resume }, seen, release)
}

impl Gate {
    pub(crate) async fn wait(self) {
        let _ = self.arrived.send(());
        let _ = self.resume.await;
    }
}

impl ChannelControl {
    pub(crate) fn hold_open(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        Self::arm(&self.0.open)
    }

    pub(crate) fn hold_close(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        Self::arm(&self.0.close)
    }

    fn arm(target: &Mutex<Option<Gate>>) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (gate, seen, release) = gate();
        assert!(target.lock().unwrap().replace(gate).is_none());
        (seen, release)
    }

    pub(crate) fn closes(&self) -> watch::Receiver<usize> {
        self.0.closed.subscribe()
    }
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
        assert!(self.pending.insert(channel.id(), channel).is_none());
        if let Some(opens) = &self.opens {
            opens.fetch_add(1, Ordering::Relaxed);
        }
        let gate = self
            .control
            .as_ref()
            .and_then(|control| control.0.open.lock().unwrap().take());
        if let Some(gate) = gate {
            tokio::spawn(async move {
                gate.wait().await;
                reply.accept().await;
            });
        } else {
            reply.accept().await;
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        id: ChannelId,
        session: &mut ssh::Session,
    ) -> Result<(), Self::Error> {
        if self.control.is_some() && self.gated_close != Some(id) {
            session.eof(id)?;
            session.close(id)?;
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        id: ChannelId,
        _: &mut ssh::Session,
    ) -> Result<(), Self::Error> {
        self.pending.remove(&id);
        if self.gated_close == Some(id) {
            self.gated_close = None;
        }
        if let Some(control) = &self.control {
            control.0.closed.send_modify(|count| *count += 1);
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut ssh::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        let opened = self.pending.remove(&channel).unwrap();
        session.channel_success(channel)?;
        let gate = self
            .control
            .as_ref()
            .and_then(|control| control.0.close.lock().unwrap().take());
        if let Some(gate) = gate {
            assert!(self.gated_close.replace(channel).is_none());
            tokio::spawn(serve_with_gated_close(opened, self.wire.clone(), gate));
        } else {
            sftp::run(opened.into_stream(), self.wire.clone()).await;
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _: &[u8],
        session: &mut ssh::Session,
    ) -> Result<(), Self::Error> {
        let _pending = self
            .pending
            .remove(&channel)
            .expect("opened fixture exec channel");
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

async fn serve_with_gated_close(
    mut channel: Channel<ssh::Msg>,
    wire: impl sftp::Handler + Send + 'static,
    gate: Gate,
) {
    // A ChannelStream sends CLOSE when dropped at EOF. Borrow the channel instead
    // so the gate still owns CLOSE after forwarding finishes.
    let (stream, mut bridge) = duplex(64 * 1024);
    sftp::run(stream, wire).await;
    {
        let writer = channel.make_writer();
        let mut wire = join(channel.make_reader(), writer);
        copy_bidirectional(&mut bridge, &mut wire).await.unwrap();
    }
    gate.wait().await;
    channel.close().await.unwrap();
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
    timeout(CONNECT_TIMEOUT, handshake(wire, exec, None, None))
        .await
        .unwrap()
}

pub(crate) async fn connect_counting_opens<H>(
    wire: H,
    opens: Arc<AtomicUsize>,
) -> (Session, ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    timeout(
        CONNECT_TIMEOUT,
        handshake(wire, ExecReply::Denied, Some(opens), None),
    )
    .await
    .unwrap()
}

pub(crate) async fn connect_controlled<H>(
    wire: H,
    opens: Arc<AtomicUsize>,
    control: ChannelControl,
) -> (Session, ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    timeout(
        CONNECT_TIMEOUT,
        handshake(wire, ExecReply::Denied, Some(opens), Some(control)),
    )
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

async fn handshake<H>(
    wire: H,
    exec: ExecReply,
    opens: Option<Arc<AtomicUsize>>,
    control: Option<ChannelControl>,
) -> (Session, ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    let banner = control.as_ref().map(|_| "SSH-2.0-OpenSSH_fixture");
    let handler = Peer {
        wire,
        pending: HashMap::new(),
        gated_close: None,
        exec,
        opens,
        control,
    };
    let (mut session, peer) = connect_session(handler, 5, banner).await;
    session.direct_endpoint = Some(super::endpoint::Endpoint::parse("fixture@host").unwrap());
    (session, peer)
}

pub(in crate::ssh) async fn connect_session<H>(
    handler: H,
    host_seed: u8,
    banner: Option<&'static str>,
) -> (Session, ssh::RunningSession<H>)
where
    H: ssh::Handler<Error = russh::Error> + Send + 'static,
{
    let (client_stream, server_stream) = duplex(65536);
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[host_seed; 32]));
    let host_key = key.public_key().clone();
    let mut config = ssh::Config {
        keys: vec![key],
        ..Default::default()
    };
    if let Some(banner) = banner {
        config.server_id = russh::SshId::Standard(banner.into());
    }
    let peer = tokio::spawn(ssh::run_stream(Arc::new(config), server_stream, handler));
    let session = pinned_client(client_stream, host_key).await;
    (session, peer.await.unwrap().unwrap())
}

async fn pinned_client(
    client_stream: tokio::io::DuplexStream,
    host_key: russh::keys::PublicKey,
) -> Session {
    let pin = PinnedHost::pinned(host_key.clone());
    let server_software = Arc::clone(&pin.server_software);
    let opens = pin.opens.clone();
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
    Session {
        handle: Arc::new(handle),
        opens,
        forward: Default::default(),
        capacity: Default::default(),
        jumps: Vec::new(),
        direct_endpoint: None,
        host_key,
        authentication: Some(Authentication::Password),
        server_software,
        symlink_order: None,
        key_policy: Default::default(),
        ignore: Default::default(),
        publication_refusal: Default::default(),
    }
}

pub(crate) async fn finish<H>(session: Session, peer: ssh::RunningSession<Peer<H>>)
where
    H: sftp::Handler + Clone + Send + 'static,
{
    session.disconnect().await.unwrap();
    timeout(CONNECT_TIMEOUT, peer).await.unwrap().unwrap();
}
