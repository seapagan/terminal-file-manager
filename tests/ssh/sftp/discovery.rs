use super::*;

#[derive(Default)]
pub(in crate::sftp) enum Reply {
    #[default]
    Restricted,
    Output(&'static [u8]),
    Stall,
    Oversized,
}

#[derive(Default)]
pub(crate) struct ExecProbe {
    reply: Reply,
    opened: Option<UnboundedSender<ChannelId>>,
    closed: Option<UnboundedSender<ChannelId>>,
    active: Option<ChannelId>,
}

impl ExecProbe {
    pub(crate) fn request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        connection: &mut server::Session,
    ) -> Result<(), russh::Error> {
        assert!(command.ends_with(b"printf 'tfm-end\\000'\n"));
        assert!(self.active.replace(id).is_none());
        if let Some(opened) = &self.opened {
            opened.send(id).unwrap();
        }
        match self.reply {
            Reply::Restricted => connection.channel_failure(id),
            Reply::Stall | Reply::Output(_) => connection.channel_success(id),
            Reply::Oversized => connection.extended_data(id, 1, vec![b'x'; 1025]),
        }
    }

    pub(super) fn eof(
        &self,
        id: ChannelId,
        connection: &mut server::Session,
    ) -> Result<(), russh::Error> {
        let Reply::Output(output) = self.reply else {
            return Ok(());
        };
        if self.active != Some(id) {
            return Ok(());
        }
        connection.extended_data(id, 1, b"fixture stderr".as_slice())?;
        connection.data(id, output.to_vec())?;
        connection.exit_status_request(id, 0)?;
        connection.close(id)
    }

    pub(super) fn closed(&mut self, channel: ChannelId) {
        if self.active == Some(channel) {
            self.active = None;
            if let Some(closed) = &self.closed {
                let _ = closed.send(channel);
            }
        }
    }

    pub(super) fn extensions(&self) -> bool {
        self.reply.is_advertised()
    }
}

const SUPPORTED: &[u8] =
    b"welcome\ntfm-capabilities-v2\0zoxide-runs\0/usr/bin/zoxide\0trash-put\0gio\0tfm-end\0";
const MISSING: &[u8] = b"tfm-capabilities-v2\0zoxide-missing\0tfm-end\0";
const BROKEN: &[u8] = b"tfm-capabilities-v2\0zoxide-failed\0tfm-end\0";

fn subsystem(
    reply: Reply,
) -> (
    Subsystem,
    UnboundedReceiver<ChannelId>,
    UnboundedReceiver<ChannelId>,
) {
    let (opened, requests) = mpsc::unbounded_channel();
    let (closed, closes) = mpsc::unbounded_channel();
    (
        Subsystem {
            exec: ExecProbe {
                reply,
                opened: Some(opened),
                closed: Some(closed),
                active: None,
            },
            ..Subsystem::default()
        },
        requests,
        closes,
    )
}

async fn observed(events: &mut UnboundedReceiver<ChannelId>) -> ChannelId {
    timeout(LIMIT, events.recv()).await.unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_sftp_and_exec_evidence_on_the_authenticated_connection() {
    for (reply, expected) in [
        (Reply::Output(SUPPORTED), "zoxide: available"),
        (Reply::Output(MISSING), "zoxide: not found"),
        (Reply::Output(BROKEN), "zoxide: unavailable"),
        (
            Reply::Output(b"This service allows sftp connections only.\n"),
            "Remote exec: unavailable",
        ),
        (Reply::Restricted, "Remote exec: restricted"),
        (Reply::Oversized, "Remote exec: unavailable"),
    ] {
        check_evidence(reply, expected).await;
    }
}

async fn check_evidence(reply: Reply, expected: &str) {
    let advertised = reply.is_advertised();
    let client_closes = !advertised;
    let (mut server, mut requests, mut closes) = subsystem(reply);
    let (events, _received) = mpsc::unbounded_channel();
    server.events = Some(events);
    let peer = Peer::start_with(server).await;
    let home = browser::pooling::listing_home(&peer);
    let mut browser = crate::proxy::Browser::new(home.command(), b"\x1b[?1049l");
    let marker = if advertised {
        "Advertised extensions: copy, replace"
    } else {
        "Advertised extensions: none"
    };
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\x1bs"),
        (marker, "\r\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "\x1bs"),
    ]);
    browser.finish(&[(expected, "\rq")]);
    let requested = observed(&mut requests).await;
    if client_closes {
        assert_eq!(observed(&mut closes).await, requested);
    }
    peer.server_finished().await.unwrap();
    assert!(requests.recv().await.is_none(), "one probe per connection");
}

impl Reply {
    fn is_advertised(&self) -> bool {
        matches!(self, Self::Output(_))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skips_discovery_on_a_single_session_transport_and_keeps_browsing() {
    let (mut server, mut requests, _) = subsystem(Reply::Stall);
    let (events, _received) = mpsc::unbounded_channel();
    server.events = Some(events);
    server.max_sessions = Some(1);
    let peer = Peer::start_with(server).await;
    let home = browser::pooling::listing_home(&peer);
    let mut browser = crate::proxy::Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\x1bs"),
        ("Capability details unverified", "\r\x1bl"),
    ]);
    browser.finish(&[("Go to directory", "\x1b[H\r"), ("root-marker", "q")]);
    assert_eq!(peer.attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
    peer.server_finished().await.unwrap();
    assert!(
        requests.recv().await.is_none(),
        "the probe started without a spare slot"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_probe_leaves_two_pooled_listing_slots_on_a_limited_transport() {
    let (mut server, mut requests, mut closes) = subsystem(Reply::Stall);
    let (events, mut received) = mpsc::unbounded_channel();
    let (trace, mut listings) = mpsc::unbounded_channel();
    let (release, blocked) = oneshot::channel();
    server.events = Some(events);
    server.listing_trace = Some(("pooled", trace));
    server.max_sessions = Some(3);
    server.list_gates = [None, None, Some(blocked)].into();
    let peer = Peer::start_with(server).await;
    let home = browser::pooling::listing_home(&peer);
    let mut browser = crate::proxy::Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", ""),
    ]);
    completed_listing(&mut listings, "pooled", HOME).await;
    let started = observed(&mut requests).await;
    browser.send(b"\t\x1bs");
    browser.until(&[
        ("Authentication", &home.password()),
        ("SSH read-only", "\x7f"),
    ]);
    wait_for_blocked_listing(&mut received).await;
    completed_listing(&mut listings, "pooled", HOME).await;
    listing_event(&mut listings, "pooled", b"/home", ListingStatus::Opened).await;

    browser.send(b"\t\x1bl");
    browser.until(&[("Go to directory", "\x1b[H\r"), ("root-marker", "")]);
    tokio::select! {
        biased;
        closed = closes.recv() => panic!("the other pane waited for exec to close: {closed:?}"),
        _ = completed_listing(&mut listings, "pooled", b"/") => {}
    }
    release.send(()).unwrap();
    browser.send(b"\x1bs");
    browser.finish(&[("Remote exec: unavailable", "\rq")]);
    assert_eq!(observed(&mut closes).await, started);
    assert_eq!(peer.attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
    peer.server_finished().await.unwrap();
    assert!(
        requests.recv().await.is_none(),
        "pooled panes repeated the probe"
    );
}

async fn wait_for_blocked_listing(events: &mut UnboundedReceiver<Event>) {
    timeout(LIMIT, async {
        while let Some(event) = events.recv().await {
            if event == Event::ListingBlocked {
                return;
            }
        }
        panic!("SFTP fixture ended before the second pane's listing stalled");
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exiting_releases_a_probe_waiting_for_exec_output() {
    let (mut server, mut requests, mut closes) = subsystem(Reply::Stall);
    let (events, _received) = mpsc::unbounded_channel();
    server.events = Some(events);
    let peer = Peer::start_with(server).await;
    let home = browser::pooling::listing_home(&peer);
    let mut browser = crate::proxy::Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", ""),
    ]);
    let requested = observed(&mut requests).await;
    browser.send(b"\x1bs");
    browser.until(&[("Remote exec: checking…", "")]);
    browser.send(b"\rq");
    browser.finish(&[]);
    assert_eq!(observed(&mut closes).await, requested);
    peer.server_finished().await.unwrap();
    assert!(
        requests.recv().await.is_none(),
        "shutdown started an extra probe"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_replaces_shared_capability_evidence() {
    use crate::interoperability::write_hashed_host;
    use crate::proxy::{Browser, Proxy, Route};
    let (mut first, mut initial, _initial_closed) = subsystem(Reply::Output(SUPPORTED));
    let (mut second, mut recovered, mut recovered_closed) = subsystem(Reply::Restricted);
    let (events, _received) = mpsc::unbounded_channel();
    first.events = Some(events.clone());
    second.events = Some(events);
    let peer = Peer::start_sequence([first, second]).await;
    let proxy = Proxy::start("127.0.0.1".into(), peer.port).await;
    let home = browser::Home::new(proxy.port);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", proxy.port),
        &peer.host_key,
    );
    let key = format!("{}\t\x1b[C\t~/.ssh/fixture-identity\r", home.endpoint);
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key),
        ("SSH read-only", "\x1bs"),
        ("Trash: candidate found, unverified", "\r\t\x1bs"),
        ("Authentication", &key),
        ("SSH read-only", ""),
    ]);
    observed(&mut initial).await;
    assert_eq!(proxy.attempts(), 1);
    proxy.change(Route::Reset);
    browser.until(&[
        ("SSH connection restored", "\x1bs"),
        ("Remote exec: restricted", ""),
    ]);
    assert_eq!(proxy.attempts(), 2);
    assert_eq!(
        observed(&mut recovered).await,
        observed(&mut recovered_closed).await
    );
    browser.send(b"\rq");
    browser.finish(&[]);
    peer.server_finished().await.unwrap();
    assert!(initial.recv().await.is_none());
    assert!(recovered.recv().await.is_none());
}
