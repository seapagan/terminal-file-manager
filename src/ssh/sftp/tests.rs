use super::*;
use crate::ssh::channels::Priority;
use russh::{
    ChannelId,
    keys::{PrivateKey, PublicKeyOrCertificate, ssh_key::private::Ed25519Keypair},
    server,
};
use std::sync::Arc;
use tokio::sync::mpsc;

mod admission;

struct Client(russh::keys::PublicKey, mpsc::UnboundedSender<ChannelId>);

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(matches!(key, PublicKeyOrCertificate::PublicKey { key, .. } if key == &self.0))
    }

    fn adjust_window(&mut self, channel: ChannelId, window: u32) -> u32 {
        self.1.send(channel).unwrap();
        window
    }
}

struct Server {
    opened: mpsc::UnboundedSender<ChannelId>,
    closed: mpsc::UnboundedSender<ChannelId>,
    confirm_first: Option<oneshot::Receiver<()>>,
}

impl server::Handler for Server {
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
        self.opened.send(channel.id()).unwrap();
        if let Some(confirm) = self.confirm_first.take() {
            tokio::spawn(async move {
                if confirm.await.is_ok() {
                    reply.accept().await;
                }
            });
        } else {
            reply.accept().await;
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        id: ChannelId,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.closed.send(id).unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn closes_a_backpressured_channel_without_losing_the_shared_transport() {
    timeout(CONNECT_TIMEOUT, async {
        let (opened, mut open) = mpsc::unbounded_channel();
        let (closed, mut close) = mpsc::unbounded_channel();
        let (adjusted, mut adjust) = mpsc::unbounded_channel();
        let (ssh, peer) = connect(
            Server {
                opened,
                closed,
                confirm_first: None,
            },
            adjusted,
        )
        .await;
        let channel = ssh.channel_open_session().await.unwrap();
        let peer_channel = open.recv().await.unwrap();

        // The second packet cannot enter the unread, one-slot channel queue.
        for _ in 0..2 {
            peer.handle()
                .data(peer_channel, &b"12345"[..])
                .await
                .unwrap();
            assert_eq!(adjust.recv().await, Some(channel.id()));
        }
        // The client actor is blocked and cannot drain its ten-slot send queue.
        for _ in 0..10 {
            ssh.send_keepalive(true).await.unwrap();
        }

        close_channel(channel).await.unwrap();
        assert_eq!(close.recv().await, Some(peer_channel));
        ssh.send_ping().await.unwrap();
        let other = ssh.channel_open_session().await.unwrap();
        let other_peer = open.recv().await.unwrap();
        close_channel(other).await.unwrap();
        assert_eq!(close.recv().await, Some(other_peer));
        ssh.send_ping().await.unwrap();
        ssh.disconnect(russh::Disconnect::ByApplication, "Fixture complete", "")
            .await
            .unwrap();
        assert!(matches!(ssh.await, Ok(()) | Err(russh::Error::Disconnect)));
        peer.await.unwrap();
    })
    .await
    .expect("SSH close fixture stalled");
}

#[tokio::test]
async fn closes_late_confirmations_after_timeout_or_cancellation() {
    for cancelled in [false, true] {
        timeout(CONNECT_TIMEOUT, late_open(cancelled))
            .await
            .unwrap();
    }
}

async fn late_open(cancelled: bool) {
    let fixture = delayed_open().await;
    let DelayedOpen {
        opens,
        ssh,
        peer,
        mut opened,
        mut closed,
        confirm,
    } = fixture;
    let foreground = super::super::capabilities::Capacity::default();
    let priority = if cancelled {
        Priority::Foreground
    } else {
        Priority::Discovery
    };
    let slot = if cancelled {
        Some(foreground.acquire(Work::Browse).await)
    } else {
        None
    };
    let late = abandon_open(&opens, &ssh, &mut opened, priority, slot, !cancelled).await;
    if cancelled {
        tokio::select! {
            biased;
            _ = foreground.acquire(Work::Browse) => panic!("late open released its slot"),
            () = std::future::ready(()) => {}
        }
    }
    confirm.send(()).unwrap();
    assert_eq!(closed.recv().await, Some(late));
    let _released = foreground.acquire(Work::Browse).await;
    let (next, _) = opens.open(&ssh, Priority::Foreground, None).await.unwrap();
    let next_id = opened.recv().await.unwrap();
    close_channel(next).await.unwrap();
    assert_eq!(closed.recv().await, Some(next_id));
    opens.stop().await;
    finish(ssh, peer).await;
}

#[tokio::test]
async fn bounds_abandoned_open_waiters_without_delaying_foreground_or_shutdown() {
    timeout(CONNECT_TIMEOUT, async {
        let DelayedOpen {
            opens,
            ssh,
            peer,
            mut opened,
            mut closed,
            confirm,
        } = delayed_open().await;
        let unanswered =
            abandon_open(&opens, &ssh, &mut opened, Priority::Discovery, None, false).await;
        for _ in 0..2 {
            assert!(
                timeout(
                    Duration::from_millis(20),
                    opens.open(&ssh, Priority::Discovery, None)
                )
                .await
                .is_err()
            );
        }
        let (next, _) = opens.open(&ssh, Priority::Foreground, None).await.unwrap();
        let next_id = opened.recv().await.unwrap();
        assert_ne!(next_id, unanswered);
        assert!(opened.try_recv().is_err());
        close_channel(next).await.unwrap();
        assert_eq!(closed.recv().await, Some(next_id));
        opens.stop().await;
        finish(ssh, peer).await;
        drop(confirm);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn transport_loss_releases_waiters_even_without_confirmation() {
    use russh::Disconnect;
    timeout(CONNECT_TIMEOUT, async {
        let DelayedOpen {
            opens,
            ssh,
            peer,
            mut opened,
            confirm,
            ..
        } = delayed_open().await;
        abandon_open(&opens, &ssh, &mut opened, Priority::Discovery, None, false).await;
        peer.handle()
            .disconnect(
                Disconnect::ByApplication,
                "Fixture finished".into(),
                String::new(),
            )
            .await
            .unwrap();
        peer.await.unwrap();
        assert!(opens.open(&ssh, Priority::Discovery, None).await.is_err());
        assert_eq!(Arc::strong_count(&ssh), 1);
        drop(confirm);
    })
    .await
    .unwrap();
}

struct DelayedOpen {
    opens: super::super::channels::Openers,
    ssh: Arc<client::Handle<Client>>,
    peer: server::RunningSession<Server>,
    opened: mpsc::UnboundedReceiver<ChannelId>,
    closed: mpsc::UnboundedReceiver<ChannelId>,
    confirm: oneshot::Sender<()>,
}

async fn delayed_open() -> DelayedOpen {
    let (confirm, delay) = oneshot::channel();
    let (opened, open) = mpsc::unbounded_channel();
    let (closed, close) = mpsc::unbounded_channel();
    let (adjusted, _) = mpsc::unbounded_channel();
    let (ssh, peer) = connect(
        Server {
            opened,
            closed,
            confirm_first: Some(delay),
        },
        adjusted,
    )
    .await;
    DelayedOpen {
        opens: Default::default(),
        ssh: Arc::new(ssh),
        peer,
        opened: open,
        closed: close,
        confirm,
    }
}

async fn abandon_open(
    opens: &super::super::channels::Openers,
    ssh: &Arc<client::Handle<Client>>,
    opened: &mut mpsc::UnboundedReceiver<ChannelId>,
    priority: Priority,
    slot: Option<Arc<super::super::capabilities::Slot>>,
    expires: bool,
) -> ChannelId {
    let opening = opens.open(ssh, priority, slot);
    tokio::pin!(opening);
    let id = tokio::select! {
        id = opened.recv() => id.unwrap(),
        _ = &mut opening => panic!("open completed before confirmation"),
    };
    if expires {
        assert!(
            timeout(Duration::from_millis(30), &mut opening)
                .await
                .is_err()
        );
    }
    id
}

async fn finish(ssh: Arc<client::Handle<Client>>, peer: server::RunningSession<Server>) {
    let ssh = Arc::into_inner(ssh).expect("no open task owns the transport");
    ssh.disconnect(russh::Disconnect::ByApplication, "Fixture complete", "")
        .await
        .unwrap();
    assert!(matches!(ssh.await, Ok(()) | Err(russh::Error::Disconnect)));
    peer.await.unwrap();
}

async fn connect(
    handler: Server,
    adjusted: mpsc::UnboundedSender<ChannelId>,
) -> (client::Handle<Client>, server::RunningSession<Server>) {
    let (client_stream, server_stream) = duplex(SFTP_STREAM_BUFFER);
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[2; 32]));
    let client = Client(key.public_key().clone(), adjusted);
    let server_config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let server = tokio::spawn(server::run_stream(server_config, server_stream, handler));
    let config = client::Config {
        window_size: 8,
        channel_buffer_size: 1,
        ..Default::default()
    };
    let mut ssh = client::connect_stream(Arc::new(config), client_stream, client)
        .await
        .unwrap();
    assert!(
        ssh.authenticate_password("fixture", "fixture")
            .await
            .unwrap()
            .success()
    );
    (ssh, server.await.unwrap().unwrap())
}

#[derive(Clone)]
struct AdmissionOnly;

impl russh_sftp::server::Handler for AdmissionOnly {
    type Error = russh_sftp::server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("channel admission must not send an SFTP request");
    }

    async fn init(
        &mut self,
        _: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<russh_sftp::protocol::Version, Self::Error> {
        panic!("channel admission must not start SFTP");
    }
}

#[tokio::test]
async fn channel_admission_can_cancel_or_release_before_starting_sftp() {
    let (session, peer) = crate::ssh::test_sftp::connect(AdmissionOnly).await;
    let (stop, stopped) = oneshot::channel();
    stop.send(()).unwrap();

    let Err(error) = session.acquire_sftp(Work::Browse, &mut Some(stopped)).await else {
        panic!("pre-cancelled channel admission succeeded");
    };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);

    let measurement = session.capacity.acquire(Work::Measure).await;
    let (stop, stopped) = oneshot::channel();
    let mut cancelled = Some(stopped);
    let mut waiting = Box::pin(session.acquire_sftp(Work::Bulk, &mut cancelled));
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("foreground admission bypassed the owned measurement"),
        () = std::future::ready(()) => {}
    }
    stop.send(()).unwrap();
    let Err(error) = waiting.await else {
        panic!("cancelled foreground admission succeeded");
    };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    drop(measurement);

    let opened = session.acquire_sftp(Work::Browse, &mut None).await.unwrap();
    session.finish_sftp(opened, None, Ok(())).await.unwrap();
    crate::ssh::test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn a_healthy_sole_slot_can_wait_past_the_open_deadline() {
    use crate::ssh::test_sftp::{self, copy_peer::*};
    use std::sync::atomic::AtomicUsize;

    let (wire, _) = adapter_peer(State::default());
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) = test_sftp::connect_counting_opens(wire, opens.clone()).await;
    let (admit, admitted) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let mut cancelled = None;
    let owner = session.with_sftp(Work::Bulk, &mut cancelled, async |_| {
        admit.send(()).unwrap();
        held.await.unwrap();
        Ok(())
    });
    let browsing = async {
        admitted.await.unwrap();
        let lookup = session.lstat_sftp(SOURCE);
        tokio::pin!(lookup);
        assert!(
            timeout(CONNECT_TIMEOUT + Duration::from_millis(50), &mut lookup)
                .await
                .is_err()
        );
        assert_eq!(opens.load(Ordering::Relaxed), 1);
        release.send(()).unwrap();
        let entry = timeout(DISCONNECT_TIMEOUT, lookup).await.unwrap().unwrap();
        assert_eq!(entry.size, Some(CONTENT.len() as u64));
    };
    let (owner, ()) = tokio::join!(owner, browsing);
    owner.unwrap();
    assert_eq!(opens.load(Ordering::Relaxed), 2);
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn peer_disconnect_wakes_admission_while_the_slot_is_still_held() {
    let (session, peer) = crate::ssh::test_sftp::connect(AdmissionOnly).await;
    let held = session.acquire_sftp(Work::Bulk, &mut None).await.unwrap();
    let lookup = session.lstat_sftp(b"/waiting");
    tokio::pin!(lookup);
    tokio::select! {
        biased;
        _ = &mut lookup => panic!("lookup bypassed the sole slot"),
        () = std::future::ready(()) => {}
    }
    peer.handle()
        .disconnect(
            russh::Disconnect::ByApplication,
            "fixture retired".into(),
            String::new(),
        )
        .await
        .unwrap();
    let error = timeout(DISCONNECT_TIMEOUT, &mut lookup)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    drop(held);
    peer.await.unwrap();
}
