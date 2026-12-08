use std::{collections::VecDeque, io::ErrorKind, time::Duration};

use russh::{Channel, ChannelId, ChannelMsg, Disconnect, server};
use russh_sftp::{
    protocol::{
        Attrs, File, FileAttributes, FileType, Handle, Name, SftpHandle, SftpString, Status,
        StatusCode,
    },
    server as sftp,
};
use tokio::{
    io::{self, AsyncWriteExt, DuplexStream},
    sync::{
        mpsc::{self, UnboundedReceiver, UnboundedSender},
        oneshot,
    },
};

use super::{Credentials, LIMIT, PASSWORD, Peer, timeout};

#[path = "sftp/browser.rs"]
pub(super) mod browser;
#[path = "sftp/discovery.rs"]
mod discovery;
#[path = "sftp/handlers.rs"]
mod handlers;
pub(super) use discovery::ExecProbe;
#[path = "sftp/ignore.rs"]
mod ignore;
#[path = "sftp/instrumentation.rs"]
mod instrumentation;
use instrumentation::*;
#[path = "sftp/metadata.rs"]
mod metadata;
#[path = "sftp/staging.rs"]
mod staging;
use handlers::Directory;

const HOME: &[u8] = b"/home/user-\xff";
const HANDLE: &[u8] = b"\xff-dir";

type RefusedChannel = (Channel<server::Msg>, server::Handle);
type Handoff = (ChannelId, server::Handle);

#[derive(Debug, PartialEq, Eq)]
enum Event {
    HandleClosed,
    SubsystemEnded,
    StalledChannelClosed,
    ListingBlocked,
    MetadataBlocked,
    TargetStat(SftpString),
}

#[derive(Default)]
pub(super) struct Subsystem {
    channels: std::collections::HashMap<ChannelId, Channel<server::Msg>>,
    max_sessions: Option<usize>,
    handoff: Option<oneshot::Sender<Handoff>>,
    handoff_skip: usize,
    hold_session_until_eof: bool,
    opened_sessions: std::collections::HashSet<ChannelId>,
    ignore: Option<std::sync::Arc<ignore::Files>>,
    stages: VecDeque<staging::Fixture>,
    refused_channel: Option<oneshot::Sender<RefusedChannel>>,
    refused_close_ping: Option<oneshot::Sender<()>>,
    events: Option<UnboundedSender<Event>>,
    listing_trace: Option<ListingTrace>,
    listing_marker: Option<&'static str>,
    pub(super) key_offers: Option<UnboundedSender<russh::keys::PublicKey>>,
    pub(super) password_user: Option<&'static str>,
    stall_close: bool,
    list_gates: ListingGates,
    metadata_gates: VecDeque<Option<oneshot::Receiver<()>>>,
    metadata_requests: Option<UnboundedSender<SftpString>>,
    listing_closes: Option<UnboundedSender<ChannelId>>,
    pub exec: ExecProbe,
    stalled: Option<(ChannelId, oneshot::Sender<()>)>,
}

impl Subsystem {
    pub(super) async fn open(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        session: &mut server::Session,
    ) {
        if let Some(limit) = self.max_sessions {
            // Locally initiated closure can retire a russh channel without a
            // peer-close callback. Count established channels, not callbacks.
            if !self.hold_session_until_eof {
                self.opened_sessions
                    .retain(|id| session.max_packet_size(id) > 0);
            }
            if self.opened_sessions.len() >= limit {
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
                return;
            }
            self.opened_sessions.insert(channel.id());
        }
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
    }

    pub async fn start(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), russh::Error> {
        let channel = self.channels.remove(&id).expect("opened SFTP channel");
        if let Some(mut stage) = (name == "sftp").then(|| self.stages.pop_front()).flatten() {
            session.channel_success(id)?;
            stage.transport = Some(session.handle());
            sftp::run(channel.into_stream(), stage).await;
            return Ok(());
        }
        if let Some(events) = &self.events
            && name == "sftp"
        {
            session.channel_success(id)?;
            let directory = Directory {
                events: events.clone(),
                files: None,
                ssh: session.handle(),
                channel: id,
                list_gates: self.list_gates.clone(),
                metadata_gate: self.metadata_gates.pop_front().flatten(),
                metadata_requests: self.metadata_requests.clone(),
                announced_listing: false,
                listing_path: None,
                listing_trace: self.listing_trace.clone(),
                listing_marker: self.listing_marker,
                stated_directory: false,
                extensions: self.exec.extensions(),
                ignore: self.ignore.clone(),
            };
            if std::mem::take(&mut self.stall_close) {
                let (stream, peer) = io::duplex(8192);
                let (release, closed) = oneshot::channel();
                self.stalled = Some((id, release));
                sftp::run(stream, directory).await;
                tokio::spawn(withhold_close(channel, peer, closed));
            } else {
                sftp::run(channel.into_stream(), directory).await;
            }
        } else {
            self.refuse_subsystem(channel, session)?;
        }
        Ok(())
    }

    fn refuse_subsystem(
        &mut self,
        channel: Channel<server::Msg>,
        session: &mut server::Session,
    ) -> Result<(), russh::Error> {
        let id = channel.id();
        session.channel_failure(id)?;
        if let Some(refused) = self.refused_channel.take() {
            assert!(refused.send((channel, session.handle())).is_ok());
        } else {
            session.close(id)?;
        }
        Ok(())
    }

    pub fn observe_eof(
        &mut self,
        id: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), russh::Error> {
        self.exec.eof(id, session)?;
        if self.handoff_skip == 0
            && let Some(handoff) = self.handoff.take()
        {
            self.hold_session_until_eof = false;
            assert!(handoff.send((id, session.handle())).is_ok());
        } else if self.max_sessions == Some(1) {
            self.handoff_skip = self.handoff_skip.saturating_sub(1);
            session.close(id)?;
            self.report_listing_close(id);
        }
        Ok(())
    }

    pub fn channel_closed(
        &mut self,
        id: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), russh::Error> {
        self.channels.remove(&id);
        // An OpenSSH subsystem can still occupy its slot after client CLOSE.
        if !self.hold_session_until_eof {
            self.opened_sessions.remove(&id);
        }
        self.exec.closed(id);
        self.report_listing_close(id);
        if let Some(reply) = self.refused_close_ping.take() {
            // russh queues its CHANNEL_CLOSE reply before invoking this callback.
            session.send_ping(reply)?;
        }
        if self
            .stalled
            .as_ref()
            .is_some_and(|(stalled, _)| *stalled == id)
        {
            self.stalled.take();
            if let Some(events) = &self.events {
                let _ = events.send(Event::StalledChannelClosed);
            }
        }
        Ok(())
    }

    fn report_listing_close(&self, id: ChannelId) {
        if self.list_gates.closed(id)
            && let Some(closes) = &self.listing_closes
        {
            let _ = closes.send(id);
        }
    }
}

#[derive(Clone, Default)]
struct ListingGates(std::sync::Arc<std::sync::Mutex<PendingListings>>);

#[derive(Default)]
struct PendingListings {
    gates: VecDeque<Option<oneshot::Receiver<()>>>,
    blocked: Vec<ChannelId>,
}

impl<const N: usize> From<[Option<oneshot::Receiver<()>>; N]> for ListingGates {
    fn from(gates: [Option<oneshot::Receiver<()>>; N]) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            PendingListings {
                gates: gates.into(),
                ..PendingListings::default()
            },
        )))
    }
}

impl ListingGates {
    fn next(&self, channel: ChannelId) -> Option<oneshot::Receiver<()>> {
        let mut pending = self.0.lock().unwrap();
        let gate = pending.gates.pop_front().flatten()?;
        pending.blocked.push(channel);
        Some(gate)
    }

    fn closed(&self, channel: ChannelId) -> bool {
        let mut pending = self.0.lock().unwrap();
        let Some(index) = pending.blocked.iter().position(|&id| id == channel) else {
            return false;
        };
        pending.blocked.swap_remove(index);
        true
    }
}

async fn withhold_close(
    channel: Channel<server::Msg>,
    sftp: DuplexStream,
    closed: oneshot::Receiver<()>,
) {
    let (mut channel_read, mut channel_write) = io::split(channel.into_stream());
    let (mut sftp_read, mut sftp_write) = io::split(sftp);
    let consume_eof = async {
        io::copy(&mut channel_read, &mut sftp_write).await.unwrap();
        sftp_write.shutdown().await.unwrap();
    };
    let (_, reply) = tokio::join!(consume_eof, io::copy(&mut sftp_read, &mut channel_write));
    reply.unwrap();
    // Keep the SSH channel open after the SFTP handler receives EOF and exits.
    let _ = closed.await;
}

fn fixture_files() -> Vec<File> {
    let regular = FileAttributes {
        size: Some(5),
        uid: Some(42),
        gid: Some(43),
        permissions: Some(0o100640),
        atime: Some(0),
        mtime: Some(1234),
        ..FileAttributes::default()
    };
    let link = FileAttributes {
        permissions: Some(0o120777),
        ..FileAttributes::default()
    };
    vec![
        File::dummy("."),
        File::new(b"entry-\xff", regular),
        File::new(b"entry-\xfe", link),
        File::new("entry-�", FileAttributes::default()),
        File::dummy(".."),
    ]
}

async fn peer_with_sftp() -> (Peer, UnboundedReceiver<Event>) {
    let (peer, events, _) = sftp_peer(false).await;
    (peer, events)
}

async fn sftp_peer(
    stall_close: bool,
) -> (
    Peer,
    UnboundedReceiver<Event>,
    UnboundedReceiver<ListingEvent>,
) {
    let (events, rx) = mpsc::unbounded_channel();
    let (trace, listings) = mpsc::unbounded_channel();
    (
        Peer::start_with(Subsystem {
            events: Some(events),
            listing_trace: Some(("direct", trace)),
            stall_close,
            ..Subsystem::default()
        })
        .await,
        rx,
        listings,
    )
}

async fn expect_event(events: &mut UnboundedReceiver<Event>, event: Event) {
    assert_eq!(
        timeout(LIMIT, events.recv())
            .await
            .expect("SFTP fixture stayed open"),
        Some(event)
    );
}

#[tokio::test]
async fn lists_initial_directory_with_byte_exact_names_and_metadata() {
    let (peer, _events, mut listings) = sftp_peer(false).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let (path, entries) = ssh.list_sftp(None).await.unwrap();
    let entries: Vec<_> = entries.collect();
    assert_eq!(path.as_bytes(), HOME);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].path().as_bytes(), b"/home/user-\xff/entry-\xff");
    assert_eq!(entries[0].file_type(), FileType::File);
    let attrs = entries[0].metadata();
    assert_eq!(attrs.size, Some(5));
    assert_eq!((attrs.uid, attrs.gid), (Some(42), Some(43)));
    assert_eq!(attrs.permissions, Some(0o100640));
    assert_eq!((attrs.atime, attrs.mtime), (Some(0), Some(1234)));
    assert_eq!(entries[1].file_name().as_bytes(), b"entry-\xfe");
    assert_eq!(entries[1].file_type(), FileType::Symlink);
    assert_eq!(entries[2].file_name().as_bytes(), "entry-�".as_bytes());
    let absent = entries[2].metadata();
    assert_eq!((absent.size, absent.permissions), (None, None));
    assert_eq!(
        (absent.uid, absent.gid, absent.atime, absent.mtime),
        (None, None, None, None)
    );
    completed_listing(&mut listings, "direct", HOME).await;
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn denies_inaccessible_paths_and_lists_an_empty_byte_path_on_same_ssh_connection() {
    let (peer, _events, mut listings) = sftp_peer(false).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    for (path, kind, message) in [
        (
            b"/denied".as_slice(),
            ErrorKind::PermissionDenied,
            "Permission denied: directory is restricted",
        ),
        (
            b"/prefixed",
            ErrorKind::PermissionDenied,
            "Permission denied: directory is restricted",
        ),
        (b"/absent", ErrorKind::NotFound, "No such file"),
    ] {
        let error = ssh.list_sftp(Some(path)).await.err().unwrap();
        assert_eq!(error.kind(), kind);
        assert_eq!(
            error.to_string(),
            format!("SFTP directory listing failed: {message}")
        );
        let channel = listing_event(&mut listings, "direct", path, ListingStatus::Opened).await;
        assert_eq!(
            listing_event(&mut listings, "direct", path, ListingStatus::SubsystemEnded).await,
            channel
        );
    }
    let (path, mut entries) = ssh.list_sftp(Some(b"/empty-\xfe")).await.unwrap();
    assert_eq!(path.as_bytes(), b"/empty-\xfe");
    assert!(entries.next().is_none());
    completed_listing(&mut listings, "direct", path.as_bytes()).await;
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn bounds_unresponsive_sftp_closure_and_reuses_ssh() {
    let (peer, mut events, mut listings) = sftp_peer(true).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let result = timeout(LIMIT, ssh.list_sftp(Some(b"/empty-\xfe")))
        .await
        .unwrap();
    let error = result.err().expect("unresponsive closure must time out");
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert!(error.to_string().contains("SFTP channel closure"));
    expect_event(&mut events, Event::HandleClosed).await;
    expect_event(&mut events, Event::SubsystemEnded).await;
    expect_event(&mut events, Event::StalledChannelClosed).await;
    let stalled = completed_listing(&mut listings, "direct", b"/empty-\xfe").await;

    let (_, mut entries) = ssh.list_sftp(Some(b"/empty-\xfe")).await.unwrap();
    assert!(entries.next().is_none());
    let replacement = completed_listing(&mut listings, "direct", b"/empty-\xfe").await;
    assert_ne!(replacement, stalled);
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn reports_a_refused_sftp_subsystem() {
    let peer = Peer::start().await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let error = ssh.list_sftp(None).await.err().unwrap();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.to_string(), "SSH server refused the SFTP subsystem");
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

async fn peer_with_refused_channel(
    refused_close_ping: Option<oneshot::Sender<()>>,
) -> (Peer, oneshot::Receiver<RefusedChannel>) {
    let (refused, channel) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        refused_channel: Some(refused),
        refused_close_ping,
        ..Subsystem::default()
    })
    .await;
    (peer, channel)
}

#[tokio::test]
async fn reports_refusal_promptly_and_closes_a_channel_left_open_by_the_server() {
    let (reply, close_drained) = oneshot::channel();
    let (peer, channel) = peer_with_refused_channel(Some(reply)).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    // Finish before the five-second cleanup deadline while the server sends no CLOSE.
    let error = timeout(Duration::from_secs(3), ssh.list_sftp(None))
        .await
        .expect("client waited for the refusing server to close the channel")
        .err()
        .unwrap();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.to_string(), "SSH server refused the SFTP subsystem");

    let (mut channel, _) = timeout(LIMIT, channel).await.unwrap().unwrap();
    timeout(LIMIT, async {
        loop {
            let message = channel.wait().await.expect("peer never sent CHANNEL_CLOSE");
            if matches!(message, ChannelMsg::Close) {
                break;
            }
        }
    })
    .await
    .unwrap();
    // The ping reply proves the client read the preceding CLOSE before disconnect.
    timeout(LIMIT, close_drained).await.unwrap().unwrap();
    ssh.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn preserves_the_sftp_refusal_when_the_transport_closes() {
    let (peer, channel) = peer_with_refused_channel(None).await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let disconnect = async {
        let (_channel, server) = channel.await.unwrap();
        server
            .disconnect(Disconnect::ByApplication, String::new(), String::new())
            .await
            .unwrap();
    };
    let (listing, ()) = timeout(LIMIT, async {
        tokio::join!(ssh.list_sftp(None), disconnect)
    })
    .await
    .unwrap();
    let error = listing.err().unwrap();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(error.to_string(), "SSH server refused the SFTP subsystem");
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn rejects_a_listing_when_the_ssh_connection_is_lost() {
    let (peer, _) = peer_with_sftp().await;
    let ssh = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let result = timeout(LIMIT, ssh.list_sftp(Some(b"/lost"))).await.unwrap();
    let error = result.err().unwrap();
    assert!(
        error.to_string().contains("SFTP directory listing")
            && !error.to_string().contains("Failure"),
        "expected closure of the stream without a directory status reply: {error}"
    );
    peer.server_finished().await.unwrap();
}

#[path = "sftp/activation.rs"]
mod activation;

#[path = "sftp/cancellation.rs"]
mod cancellation;
