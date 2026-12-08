use super::*;
use crate::proxy::{Browser, Proxy, Route};
use crate::sftp::{HOME, ListingEvent, ListingStatus, completed_listing};
use russh_sftp::protocol::SftpString;

type ListingEvents = (
    mpsc::UnboundedReceiver<Event>,
    mpsc::UnboundedReceiver<ListingEvent>,
);

async fn fixture() -> (Peer, Proxy, Home, ListingEvents) {
    let (events, received) = mpsc::unbounded_channel();
    let (trace, listings) = mpsc::unbounded_channel();
    let sftp = |connection| Subsystem {
        events: Some(events.clone()),
        listing_trace: Some((connection, trace.clone())),
        ..Subsystem::default()
    };
    let peer = Peer::start_sequence([sftp("initial"), sftp("recovered")]).await;
    let (proxy, home) = proxied_home(&peer).await;
    (peer, proxy, home, (received, listings))
}

async fn proxied_home(peer: &Peer) -> (Proxy, Home) {
    let proxy = Proxy::start("127.0.0.1".into(), peer.port).await;
    let home = Home::new(proxy.port);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", proxy.port),
        &peer.host_key,
    );
    (proxy, home)
}

fn key(home: &Home) -> String {
    format!("{}\t\x1b[C\t~/.ssh/fixture-identity\r", home.endpoint)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exhausted_recovery_leaves_the_listing_and_supports_manual_reconnect() {
    let (peer, proxy, home, (_events, mut listings)) = fixture().await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", ""),
    ]);
    completed_listing(&mut listings, "initial", HOME).await;
    proxy.change(Route::Reject);
    browser.until(&[("SSH reconnection attempts exhausted", "")]);
    assert_eq!(proxy.attempts(), 4);
    proxy.change(Route::Relay);
    browser.send(b"\x1bs");
    browser.finish(&[
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", "\r"),
        ("SSH connection restored", "q"),
    ]);
    assert_eq!(proxy.attempts(), 5);
    completed_listing(&mut listings, "recovered", HOME).await;
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_recovery_leaves_the_local_pane_available() {
    let (events, _received) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ..Subsystem::default()
    })
    .await;
    let proxy = Proxy::start("127.0.0.1".into(), peer.port).await;
    let home = Home::new(proxy.port);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", proxy.port),
        &peer.host_key,
    );
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", ""),
    ]);
    proxy.change(Route::Reject);
    browser.until(&[
        ("reconnecting", "\x1bs"),
        ("Cancel reconnect", "\t\r"),
        ("SSH reconnect cancelled", ""),
    ]);
    let attempts = proxy.attempts();
    // Give any still-scheduled reconnect time to run while the TUI is open.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(proxy.attempts(), attempts, "retry ran after cancellation");
    browser.send(b"\t\x1bs");
    browser.finish(&[("Connect to SSH · Right pane", "\t\t\t\t\rq")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_host_revocation_stops_automatic_recovery() {
    let (_peer, proxy, home, _events) = fixture().await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", ""),
    ]);
    fs::write(
        home.known_hosts(),
        format!(
            "@revoked [127.0.0.1]:{} {}\n",
            proxy.port,
            fixture_key(1).public_key().to_openssh().unwrap()
        ),
    )
    .unwrap();
    proxy.change(Route::Relay);
    browser.finish(&[("SSH host key is revoked", "q")]);
    assert_eq!(proxy.attempts(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn password_recovery_prompts_for_credentials_and_reuses_the_pane() {
    let (peer, proxy, home, _events) = fixture().await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", ""),
    ]);
    proxy.change(Route::Relay);
    let password = format!("{PASSWORD}\r");
    browser.finish(&[
        ("disconnected", "\x1bs"),
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", &password),
        ("SSH connection restored", "q"),
    ]);
    assert_eq!(proxy.attempts(), 2);
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_unresponsive_transport_recovers_once_for_both_panes() {
    let (peer, proxy, home, (_events, mut listings)) = fixture().await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", "\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "\t\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", ""),
    ]);
    for path in [HOME, b"/", HOME] {
        completed_listing(&mut listings, "initial", path).await;
    }
    assert_eq!(proxy.attempts(), 1);
    proxy.change(Route::Freeze);
    browser.until(&[("SSH connection lost", "")]);
    proxy.change(Route::Relay);
    browser.until(&[("SSH connection restored", "")]);
    both_panes_relisted(&mut listings).await;
    navigate_restored_panes(&mut browser, &mut listings).await;
    browser.send(b"q");
    browser.finish(&[]);
    assert_eq!(proxy.attempts(), 2);
    peer.server_finished().await.unwrap();
}

async fn navigate_restored_panes(
    browser: &mut Browser,
    listings: &mut mpsc::UnboundedReceiver<ListingEvent>,
) {
    browser.send(b"\x1bl");
    browser.until(&[("Go to directory", "\x1b[H\r")]);
    completed_listing(listings, "recovered", b"/").await;
    browser.send(b"\t\x1b[1;3D");
    completed_listing(listings, "recovered", HOME).await;
    browser.send(b"\tr");
    completed_listing(listings, "recovered", b"/").await;
}

pub(super) async fn both_panes_relisted(listings: &mut mpsc::UnboundedReceiver<ListingEvent>) {
    let mut channels = std::collections::HashMap::new();
    for _ in 0..6 {
        let event = tokio::time::timeout(LIMIT, listings.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.connection, "recovered");
        let (channel, states) = channels
            .entry(event.path)
            .or_insert_with(|| (event.channel, Vec::new()));
        assert_eq!(*channel, event.channel);
        states.push(event.status);
    }
    for path in [HOME, b"/"] {
        assert_eq!(
            channels.remove(&SftpString::from(path)).unwrap().1,
            [
                ListingStatus::Opened,
                ListingStatus::HandleClosed,
                ListingStatus::SubsystemEnded
            ]
        );
    }
    assert!(channels.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trust_once_connection_requires_confirmation_again_after_loss() {
    let (events, _received) = mpsc::unbounded_channel();
    let sftp = || Subsystem {
        events: Some(events.clone()),
        ..Subsystem::default()
    };
    let peer = Peer::start_sequence([
        Subsystem::default(),
        sftp(),
        Subsystem::default(),
        Subsystem::default(),
        sftp(),
    ])
    .await;
    let proxy = Proxy::start("127.0.0.1".into(), peer.port).await;
    let home = Home::new(proxy.port);
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("Verify SSH host", "\t\r"),
        ("SSH read-only", ""),
    ]);
    proxy.change(Route::Relay);
    browser.until(&[("SSH host trust requires confirmation", "")]);
    assert_eq!(proxy.attempts(), 3);
    browser.send(b"\x1bs");
    browser.finish(&[
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", "\r"),
        ("Verify SSH host", "\t\r"),
        ("SSH connection restored", "q"),
    ]);
    assert_eq!(proxy.attempts(), 5);
    assert!(!home.known_hosts().exists());
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_private_key_stops_recovery_at_the_first_authentication_failure() {
    let (peer, proxy, home, _events) = fixture().await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", ""),
    ]);
    fs::remove_file(home.root.path().join(".ssh/fixture-identity")).unwrap();
    proxy.change(Route::Relay);
    browser.finish(&[("SSH reconnect authentication failed", "q")]);
    assert_eq!(proxy.attempts(), 2);
    let _ = peer.server_finished().await;
}

async fn key_recovery_peer(
    events: mpsc::UnboundedSender<Event>,
    key_offers: mpsc::UnboundedSender<russh::keys::PublicKey>,
) -> Peer {
    Peer::start_with_keys(
        [(); 3].map(|()| Subsystem {
            events: Some(events.clone()),
            key_offers: Some(key_offers.clone()),
            ..Subsystem::default()
        }),
        russh::Preferred::DEFAULT,
        None,
        crate::PeerKeys {
            host: 1,
            clients: vec![2, 3],
            forward: None,
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destination_recovery_never_offers_a_replacement_private_key() {
    let (events, _received) = mpsc::unbounded_channel();
    let (key_offers, mut offers) = mpsc::unbounded_channel();
    let peer = key_recovery_peer(events, key_offers).await;
    let (proxy, home) = proxied_home(&peer).await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", ""),
    ]);
    let original = tokio::time::timeout(LIMIT, offers.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(original.key_data(), fixture_key(2).public_key().key_data());
    fixture_key(3)
        .write_openssh_file(
            home.root.path().join(".ssh/fixture-identity"),
            LineEnding::LF,
        )
        .unwrap();

    proxy.change(Route::Relay);
    browser.until(&[("disconnected", "")]);
    assert_eq!(proxy.attempts(), 2);
    assert!(
        offers.try_recv().is_err(),
        "automatic recovery offered a replacement key"
    );

    browser.send(b"\x1bs");
    browser.finish(&[
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", "\r"),
        // The notification counts the second failure without repainting its text.
        ("(×2)", "\t\rq"),
    ]);
    assert_eq!(proxy.attempts(), 3);
    let _ = peer.server_finished().await;
    assert!(
        offers.try_recv().is_err(),
        "manual recovery offered a replacement key"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnecting_the_last_pane_retires_its_pending_recovery() {
    let (_peer, proxy, home, _events) = fixture().await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key(&home)),
        ("SSH read-only", ""),
    ]);
    proxy.change(Route::Reject);
    browser.until(&[
        ("reconnecting", "\x1bs"),
        ("SSH connection", "\x1b[D\r"),
        ("Returned to the local directory", ""),
    ]);
    assert_eq!(proxy.attempts(), 1, "first retry must still be pending");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        proxy.attempts(),
        1,
        "retry attempted after final-pane disconnect"
    );
    browser.send(b"\x1bs");
    browser.finish(&[("Authentication", "\x03")]);
}

#[cfg(unix)]
pub(crate) async fn agent_reauthenticates_after_transport_loss(
    agent: &mut russh::keys::agent::client::AgentClient<tokio::net::UnixStream>,
) {
    let (events, _received) = mpsc::unbounded_channel();
    let (peer, mut offers) = agent_recovery_peer(events).await;
    let (proxy, home) = proxied_home(&peer).await;
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    let form = format!("{}\r", home.endpoint);
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &form),
        ("SSH read-only", ""),
    ]);
    // Move the accepted first key behind a different key the server also accepts.
    let original = fixture_key(3);
    assert_eq!(
        offers.try_recv().unwrap().key_data(),
        original.public_key().key_data()
    );
    agent.remove_identity(original.public_key()).await.unwrap();
    agent.add_identity(&original, &[]).await.unwrap();
    proxy.change(Route::Relay);
    browser.until(&[("SSH connection restored", "")]);
    assert_eq!(proxy.attempts(), 2);
    assert_eq!(
        offers.try_recv().unwrap().key_data(),
        original.public_key().key_data()
    );

    agent.remove_identity(original.public_key()).await.unwrap();
    proxy.change(Route::Relay);
    browser.until(&[("SSH reconnect authentication failed", "")]);
    assert_eq!(proxy.attempts(), 3);
    assert!(offers.try_recv().is_err());

    agent.add_identity(&original, &[]).await.unwrap();
    browser.send(b"\x1bs");
    browser.finish(&[
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", "\r"),
        ("SSH connection restored", "q"),
    ]);
    assert_eq!(proxy.attempts(), 4);
    peer.server_finished().await.unwrap();
}

#[cfg(unix)]
async fn agent_recovery_peer(
    events: mpsc::UnboundedSender<Event>,
) -> (Peer, mpsc::UnboundedReceiver<russh::keys::PublicKey>) {
    let (offered, offers) = mpsc::unbounded_channel();
    let peer = Peer::start_with_keys(
        [(); 4].map(|()| Subsystem {
            events: Some(events.clone()),
            key_offers: Some(offered.clone()),
            ..Subsystem::default()
        }),
        russh::Preferred::DEFAULT,
        None,
        crate::PeerKeys {
            host: 1,
            clients: vec![3, 2],
            forward: None,
        },
    )
    .await;
    (peer, offers)
}
