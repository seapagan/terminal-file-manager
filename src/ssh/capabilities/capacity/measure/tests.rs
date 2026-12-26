use super::*;
use crate::ssh::PinnedHost;
use russh::{
    Channel, ChannelId, ChannelOpenFailure, client,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{io::duplex, sync::mpsc, time::timeout};

struct OneSlot {
    opened: mpsc::UnboundedSender<ChannelId>,
    closed: mpsc::UnboundedSender<ChannelId>,
    delay: Option<oneshot::Receiver<()>>,
    active: Option<ChannelId>,
    eof: Option<oneshot::Sender<ChannelId>>,
    eof_seen: bool,
}

impl server::Handler for OneSlot {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        // A server-initiated CLOSE removes the channel before the reciprocal CLOSE arrives.
        if self.eof_seen
            && self
                .active
                .is_some_and(|id| session.max_packet_size(&id) == 0)
        {
            self.active = None;
            self.eof_seen = false;
        }
        if self.active.is_some() {
            reply.reject(ChannelOpenFailure::ResourceShortage).await;
        } else {
            self.active = Some(channel.id());
            self.opened.send(channel.id()).unwrap();
            if let Some(delay) = self.delay.take() {
                tokio::spawn(async move {
                    if delay.await.is_ok() {
                        reply.accept().await;
                    }
                });
            } else {
                reply.accept().await;
            }
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        id: ChannelId,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.eof_seen = true;
        self.eof.take().unwrap().send(id).unwrap();
        Ok(())
    }

    async fn channel_close(
        &mut self,
        id: ChannelId,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(self.active.take(), Some(id));
        self.eof_seen = false;
        self.closed.send(id).unwrap();
        Ok(())
    }
}

async fn polls_pending<T>(future: impl Future<Output = T>) {
    tokio::select! {
        biased;
        _ = future => panic!("operation unexpectedly finished"),
        () = std::future::ready(()) => {}
    }
}

#[tokio::test]
async fn a_browse_waits_for_the_interrupted_measurements_late_open_to_close() {
    timeout(PROBE_TIMEOUT, verify_handoff()).await.unwrap();
}

#[tokio::test]
async fn expired_measurement_does_not_readmit_on_an_idle_transport() {
    let (opened, _opens) = mpsc::unbounded_channel();
    let (closed, _closes) = mpsc::unbounded_channel();
    let (client, peer) = start(OneSlot {
        opened,
        closed,
        delay: None,
        active: None,
        eof: None,
        eof_seen: false,
    })
    .await;
    let earlier = Instant::now() - std::time::Duration::from_secs(1);
    assert!(admission(&client, earlier).await.is_none());
    client.disconnect().await.unwrap();
    peer.await.unwrap();
}

#[tokio::test]
async fn discovery_waits_for_a_foreground_transfer_then_measures_the_same_connection() {
    timeout(PROBE_TIMEOUT, async {
        let (opened, mut opens) = mpsc::unbounded_channel();
        let (closed, mut closes) = mpsc::unbounded_channel();
        let (client, peer) = start(OneSlot {
            opened,
            closed,
            delay: None,
            active: None,
            eof: None,
            eof_seen: false,
        })
        .await;
        let transfer = client.prioritize_transfer();
        let mut cancelled = None;
        let mut discovery = Box::pin(measure(&client, &mut cancelled));
        polls_pending(&mut discovery).await;
        assert!(opens.try_recv().is_err());
        drop(transfer);
        assert_eq!(discovery.await, Evidence::Usable(1));
        assert!(opens.try_recv().is_ok());
        assert!(closes.try_recv().is_ok());
        client.disconnect().await.unwrap();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelled_discovery_does_not_retry_when_a_transfer_starts_during_admission() {
    timeout(PROBE_TIMEOUT, async {
        let (opened, mut opens) = mpsc::unbounded_channel();
        let (closed, mut closes) = mpsc::unbounded_channel();
        let (client, peer) = start(OneSlot {
            opened,
            closed,
            delay: None,
            active: None,
            eof: None,
            eof_seen: false,
        })
        .await;
        let held = client.capacity.acquire(Work::Browse).await;
        let (retire, signal) = oneshot::channel();
        let mut cancelled = Some(signal);
        let mut discovery = Box::pin(measure(&client, &mut cancelled));
        polls_pending(&mut discovery).await;
        let transfer = client.prioritize_transfer();
        drop(retire);
        assert_eq!(discovery.await, Evidence::Inconclusive);
        assert_eq!(client.capacity.usable(), 1);
        assert!(opens.try_recv().is_err());

        drop(held);
        let slot = client.capacity.acquire(Work::Bulk).await;
        let (channel, slot) = client
            .opens
            .open(&client.handle, Priority::Foreground, Some(slot))
            .await
            .unwrap();
        assert_peer_closed(channel, &mut opens, &mut closes).await;
        drop((slot, transfer));
        client.disconnect().await.unwrap();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_unanswered_measurement_gives_browsing_a_recovery_path() {
    for late in [false, true] {
        timeout(PROBE_TIMEOUT, verify_unanswered_measurement(late))
            .await
            .unwrap();
    }
}

async fn verify_unanswered_measurement(late: bool) {
    let (confirm, delay) = oneshot::channel();
    let (opened, mut opens) = mpsc::unbounded_channel();
    let (closed, mut closes) = mpsc::unbounded_channel();
    let (client, peer) = start(OneSlot {
        opened,
        closed,
        delay: Some(delay),
        active: None,
        eof: None,
        eof_seen: false,
    })
    .await;
    let measured_channel = unanswered_listing(&client, &mut opens).await;
    if late {
        confirm.send(()).unwrap();
        assert_eq!(closes.recv().await, Some(measured_channel));
        let admitted = browse_after_release(&client, &mut opens, measured_channel).await;
        assert_eq!(closes.recv().await, Some(admitted));
    } else {
        assert!(!confirm.is_closed());
    }
    client.disconnect().await.unwrap();
    peer.await.unwrap();
}

async fn unanswered_listing(
    client: &Session,
    opens: &mut mpsc::UnboundedReceiver<ChannelId>,
) -> ChannelId {
    let mut cancelled = None;
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    let measurement = measure_until(client, &mut cancelled, deadline);
    tokio::pin!(measurement);
    let measured_channel = tokio::select! {
        id = opens.recv() => id.unwrap(),
        _ = &mut measurement => panic!("measurement finished before the server saw its OPEN"),
    };
    let (evidence, listing) = tokio::join!(&mut measurement, client.list_sftp(None));
    assert_eq!(evidence, None);
    let error = listing
        .err()
        .expect("foreground reservation remains uncertain");
    assert_eq!(error.kind(), std::io::ErrorKind::ResourceBusy);
    assert!(error.to_string().contains("disconnect and reconnect"));
    assert!(
        opens.try_recv().is_err(),
        "a listing bypassed the held slot"
    );
    assert!(!client.is_closed());
    measured_channel
}

async fn verify_handoff() {
    let (confirm, delay) = oneshot::channel();
    let (opened, mut opens) = mpsc::unbounded_channel();
    let (closed, mut closes) = mpsc::unbounded_channel();
    let (client, peer) = start(OneSlot {
        opened,
        closed,
        delay: Some(delay),
        active: None,
        eof: None,
        eof_seen: false,
    })
    .await;
    {
        let mut cancelled = None;
        let measurement = measure(&client, &mut cancelled);
        tokio::pin!(measurement);
        let measuring_channel = tokio::select! {
            id = opens.recv() => id.unwrap(),
            _ = &mut measurement => panic!("open is still unanswered"),
        };
        let (admit, mut admitted) = oneshot::channel();
        let listing = async {
            let slot = client.capacity.acquire(Work::Browse).await;
            admit.send(()).unwrap();
            client
                .opens
                .open(&client.handle, Priority::Foreground, Some(slot))
                .await
        };
        tokio::pin!(listing);
        polls_pending(&mut listing).await;
        polls_pending(&mut measurement).await;
        polls_pending(&mut listing).await;
        if admitted.try_recv().is_ok() {
            let error = (&mut listing)
                .await
                .err()
                .expect("peer's sole slot is held");
            panic!("browsing was admitted before the delayed OPEN was closed: {error}");
        }
        confirm.send(()).unwrap();
        let (channel, _slot) = (&mut listing).await.unwrap();
        assert_eq!(closes.recv().await.unwrap(), measuring_channel);
        assert_peer_closed(channel, &mut opens, &mut closes).await;
    }
    client.disconnect().await.unwrap();
    peer.await.unwrap();
}

async fn assert_peer_closed(
    channel: Channel<client::Msg>,
    opens: &mut mpsc::UnboundedReceiver<ChannelId>,
    closes: &mut mpsc::UnboundedReceiver<ChannelId>,
) {
    let browse_channel = opens.recv().await.unwrap();
    close_channel(channel).await.unwrap();
    assert_eq!(closes.recv().await.unwrap(), browse_channel);
}

#[tokio::test]
async fn a_stalled_yield_reports_busy_without_releasing_the_slot_or_transport() {
    for late_close in [true, false] {
        timeout(PROBE_TIMEOUT, verify_stalled_yield(late_close))
            .await
            .unwrap();
    }
}

async fn verify_stalled_yield(late_close: bool) {
    let (opened, mut opens) = mpsc::unbounded_channel();
    let (closed, mut closes) = mpsc::unbounded_channel();
    let (observe, eof) = oneshot::channel();
    let (client, peer) = start(OneSlot {
        opened,
        closed,
        delay: None,
        active: None,
        eof: Some(observe),
        eof_seen: false,
    })
    .await;
    let slot = client.capacity.acquire(Work::Ignore).await;
    let reservation = Arc::downgrade(&slot);
    let (channel, slot) = client
        .opens
        .open(&client.handle, Priority::Foreground, Some(slot))
        .await
        .unwrap();
    let server_channel = opens.recv().await.unwrap();
    let handoff = client
        .opens
        .finish_release(channel, slot.unwrap(), false, Duration::ZERO);
    let error = handoff.await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(eof.await.unwrap(), server_channel);
    let error = client
        .list_sftp(None)
        .await
        .err()
        .expect("unconfirmed release");
    assert_eq!(error.to_string(), crate::ssh::channels::UNCONFIRMED_RELEASE);
    assert!(
        opens.try_recv().is_err(),
        "foreground sent an OPEN before release"
    );
    assert!(!client.is_closed());
    assert!(reservation.upgrade().is_some());
    if late_close {
        peer.handle().close(server_channel).await.unwrap();
        let admitted = browse_after_release(&client, &mut opens, server_channel).await;
        assert_eq!(closes.recv().await, Some(admitted));
    }
    let capacity = client.capacity.clone();
    client.disconnect().await.unwrap();
    peer.await.unwrap();
    drop(capacity.acquire(Work::Browse).await);
    assert!(reservation.upgrade().is_none());
}

async fn browse_after_release(
    client: &Session,
    opens: &mut mpsc::UnboundedReceiver<ChannelId>,
    previous: ChannelId,
) -> ChannelId {
    let browse = client.capacity.acquire(Work::Browse).await;
    let (channel, _browse) = client
        .opens
        .open(&client.handle, Priority::Foreground, Some(browse))
        .await
        .unwrap();
    let admitted = opens.recv().await.unwrap();
    assert_ne!(admitted, previous);
    close_channel(channel).await.unwrap();
    admitted
}

async fn start(handler: OneSlot) -> (Session, server::RunningSession<OneSlot>) {
    let (client_stream, server_stream) = duplex(65536);
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[11; 32]));
    let host_key = key.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let peer = tokio::spawn(server::run_stream(config, server_stream, handler));
    let pin = PinnedHost::pinned(host_key.clone());
    let server_software = Arc::clone(&pin.server_software);
    let mut handle = client::connect_stream(
        pin.config(russh::Preferred::DEFAULT).unwrap().into(),
        client_stream,
        pin,
    )
    .await
    .unwrap();
    assert!(
        handle
            .authenticate_password("fixture", "fixture")
            .await
            .unwrap()
            .success()
    );
    let transport = Session {
        forward: Default::default(),
        handle: Arc::new(handle),
        opens: Default::default(),
        capacity: Default::default(),
        jumps: Vec::new(),
        direct_endpoint: None,
        host_key,
        authentication: Some(crate::ssh::Authentication::Password),
        server_software,
        symlink_order: None,
        key_policy: Default::default(),
        ignore: Default::default(),
        publication_refusal: Default::default(),
    };
    (transport, peer.await.unwrap().unwrap())
}
