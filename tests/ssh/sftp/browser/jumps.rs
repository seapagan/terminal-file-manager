use super::*;
use crate::{
    PeerKeys,
    proxy::{Browser, Proxy, Route},
    sftp::{HOME, ListingEvent, completed_listing},
};
use std::fmt::Write;

#[path = "jumps/credentials.rs"]
pub(crate) mod credentials;

const OPEN: [(&str, &str); 2] = [("local-marker", "\x1bs"), ("Authentication", "lab\r")];

async fn gateway<const N: usize>(
    number: u8,
    forward: Option<u16>,
    challenge_key_required: Option<bool>,
    count: [(); N],
) -> Peer {
    Peer::start_with_keys(
        count.map(|()| Subsystem::default()),
        russh::Preferred::DEFAULT,
        challenge_key_required,
        PeerKeys {
            host: number,
            clients: vec![number],
            forward,
        },
    )
    .await
}

async fn destination<const N: usize>(count: [(); N]) -> (Peer, mpsc::UnboundedReceiver<Event>) {
    let (events, received) = mpsc::unbounded_channel();
    let peer = Peer::start_sequence(count.map(|()| Subsystem {
        events: Some(events.clone()),
        ..Subsystem::default()
    }))
    .await;
    (peer, received)
}

type DestinationTrace = (
    mpsc::UnboundedReceiver<Event>,
    mpsc::UnboundedReceiver<ListingEvent>,
);

async fn traced_destination() -> (Peer, DestinationTrace) {
    let (events, received) = mpsc::unbounded_channel();
    let (trace, listings) = mpsc::unbounded_channel();
    let peer = Peer::start_sequence(["initial", "recovered"].map(|connection| Subsystem {
        events: Some(events.clone()),
        listing_trace: Some((connection, trace.clone())),
        ..Subsystem::default()
    }))
    .await;
    (peer, (received, listings))
}

fn known(home: &Home, name: &str, key: &russh::keys::PublicKey) {
    let path = home.root.path().join(".ssh").join(format!("{name}-hosts"));
    write_hashed_host(&path, name, key);
}

fn configure(home: &Home, name: &str, port: u16, method: &str, key: u8) -> String {
    let ssh = home.root.path().join(".ssh");
    fixture_key(key)
        .write_openssh_file(ssh.join(format!("{name}-key")), LineEnding::LF)
        .unwrap();
    format!(
        "Host {name}\nHostName 127.0.0.1\nPort {port}\nUser {USER}\n\
        IdentityFile ~/.ssh/{name}-key\nIdentityAgent none\nPreferredAuthentications {method}\n\
        HostKeyAlias {name}\nUserKnownHostsFile ~/.ssh/{name}-hosts\nGlobalKnownHostsFile none\n"
    )
}

fn profile(target: &Peer, hops: &[(&str, &Peer, u16, u8, &str)], route: &str) -> Home {
    let home = pooling::listing_home(target);
    known(&home, "lab", &target.host_key);
    let mut config = configure(&home, "lab", target.port, "publickey", 2);
    writeln!(config, "ProxyJump {route}").unwrap();
    for &(name, peer, port, key, method) in hops {
        config.push_str(&configure(&home, name, port, method, key));
        known(&home, name, &peer.host_key);
    }
    fs::write(home.root.path().join(".ssh/config"), config).unwrap();
    home
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multi_hop_authenticates_each_server_and_reuses_the_complete_route() {
    let (target, mut events) = destination([()]).await;
    let middle = gateway(4, Some(target.port), Some(true), [()]).await;
    let first = gateway(3, Some(middle.port), None, [()]).await;
    let home = profile(
        &target,
        &[
            ("first", &first, first.port, 3, "password"),
            (
                "middle",
                &middle,
                middle.port,
                4,
                "publickey,keyboard-interactive",
            ),
        ],
        "first,middle",
    );
    let password = format!("{PASSWORD}\r");
    let output = home.run(&[
        OPEN[0],
        OPEN[1],
        ("SSH password authentication", &password),
        ("Secret code", "office\tsecret?123\r"),
        ("One-time code", "987654\r"),
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH read-only", "q"),
    ]);
    assert!(
        !output.contains(PASSWORD) && !output.contains("secret?123") && !output.contains("987654")
    );
    for _ in 0..2 {
        expect_event(&mut events, Event::HandleClosed).await;
        expect_event(&mut events, Event::SubsystemEnded).await;
    }
    target.server_finished().await.unwrap();
    middle.server_finished().await.unwrap();
    first.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn single_hop_recovers_once_for_both_panes_using_the_original_route() {
    let (target, (_events, mut listings)) = traced_destination().await;
    let gateway = gateway(3, Some(target.port), None, [(), ()]).await;
    let proxy = Proxy::start("127.0.0.1".into(), gateway.port).await;
    let home = profile(
        &target,
        &[("first", &gateway, proxy.port, 3, "publickey")],
        "first",
    );
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        OPEN[0],
        OPEN[1],
        ("SSH read-only", "\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "\t\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH read-only", ""),
    ]);
    for path in [HOME, b"/", HOME] {
        completed_listing(&mut listings, "initial", path).await;
    }
    assert_eq!(proxy.attempts(), 1);
    proxy.change(Route::Relay);
    browser.until(&[("SSH connection restored", "")]);
    super::recovery::both_panes_relisted(&mut listings).await;
    browser.send(b"q");
    browser.finish(&[]);
    assert_eq!(proxy.attempts(), 2);
    target.server_finished().await.unwrap();
    gateway.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_forwarding_without_connecting_directly() {
    let (target, _events) = destination([]).await;
    let first = gateway(3, None, None, [()]).await;
    let home = profile(
        &target,
        &[("first", &first, first.port, 3, "publickey")],
        "first",
    );
    let output = home.run(&[
        OPEN[0],
        OPEN[1],
        ("Failed to open channel", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!rendered_contains(&output, "SSH read-only"));
    first.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_destination_trust_retires_both_authenticated_jumps() {
    let (target, _) = destination([()]).await;
    let middle = gateway(4, Some(target.port), None, [()]).await;
    let first = gateway(3, Some(middle.port), None, [()]).await;
    let home = profile(
        &target,
        &[
            ("first", &first, first.port, 3, "publickey"),
            ("middle", &middle, middle.port, 4, "publickey"),
        ],
        "first,middle",
    );
    known(&home, "lab", fixture_key(11).public_key());
    let output = home.run(&[
        OPEN[0],
        OPEN[1],
        ("SSH host key changed", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!rendered_contains(&output, "SSH read-only"));
    assert!(matches!(
        target.server_finished().await,
        Err(russh::Error::IO(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof
    ));
    middle.server_finished().await.unwrap();
    first.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_changed_and_revoked_jump_keys_before_the_destination() {
    let (target, _events) = destination([]).await;
    let first = gateway(3, Some(target.port), None, [(), ()]).await;
    let home = profile(
        &target,
        &[("first", &first, first.port, 3, "publickey")],
        "first",
    );
    known(&home, "first", fixture_key(11).public_key());
    let output = home.run(&[
        OPEN[0],
        OPEN[1],
        ("SSH host key changed", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!rendered_contains(&output, "SSH read-only"));
    fs::write(
        home.root.path().join(".ssh/first-hosts"),
        format!("@revoked first {}\n", first.host_key.to_openssh().unwrap()),
    )
    .unwrap();
    let output = home.run(&[
        OPEN[0],
        OPEN[1],
        ("SSH host key is revoked", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!rendered_contains(&output, "SSH read-only"));
    let _ = first.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_at_the_second_hop_releases_the_first() {
    let (target, _events) = destination([]).await;
    let middle = gateway(4, Some(target.port), Some(true), [()]).await;
    let first = gateway(3, Some(middle.port), None, [()]).await;
    let home = profile(
        &target,
        &[
            ("first", &first, first.port, 3, "publickey"),
            (
                "middle",
                &middle,
                middle.port,
                4,
                "publickey,keyboard-interactive",
            ),
        ],
        "first,middle",
    );
    let output = home.run(&[
        OPEN[0],
        OPEN[1],
        ("Secret code", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!rendered_contains(&output, "SSH read-only"));
    // Russh is waiting for the challenge answer, so cancelling closes the
    // inner transport before the authenticated outer hop disconnects.
    assert!(matches!(
        middle.server_finished().await,
        Err(russh::Error::IO(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof
    ));
    first.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn different_routes_to_one_destination_keep_independent_transports() {
    let (target, mut events) = destination([(), ()]).await;
    let first = gateway(3, Some(target.port), None, [()]).await;
    let second = gateway(4, Some(target.port), None, [()]).await;
    let home = profile(
        &target,
        &[
            ("first", &first, first.port, 3, "publickey"),
            ("second", &second, second.port, 4, "publickey"),
        ],
        "first",
    );
    let alternate = format!(
        "Host alternate\nHostName 127.0.0.1\nPort {}\nUser {USER}\n\
         IdentityFile ~/.ssh/lab-key\nIdentityAgent none\nPreferredAuthentications publickey\n\
         HostKeyAlias lab\nUserKnownHostsFile ~/.ssh/lab-hosts\nGlobalKnownHostsFile none\n\
         ProxyJump second\n",
        target.port
    );
    use std::io::Write as _;
    fs::OpenOptions::new()
        .append(true)
        .open(home.root.path().join(".ssh/config"))
        .unwrap()
        .write_all(alternate.as_bytes())
        .unwrap();
    home.run(&[
        OPEN[0],
        OPEN[1],
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", "alternate\r"),
        ("SSH read-only", "q"),
    ]);
    for _ in 0..2 {
        expect_event(&mut events, Event::HandleClosed).await;
        expect_event(&mut events, Event::SubsystemEnded).await;
    }
    target.server_finished().await.unwrap();
    second.server_finished().await.unwrap();
    first.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_use_confirms_each_key_and_cancels_an_untrusted_first_hop() {
    let (target, mut events) = destination([(), ()]).await;
    let gateway = gateway(3, Some(target.port), None, [(), (), ()]).await;
    let home = profile(
        &target,
        &[("first", &gateway, gateway.port, 3, "publickey")],
        "first",
    );
    for file in ["first-hosts", "lab-hosts"] {
        fs::remove_file(home.root.path().join(".ssh").join(file)).unwrap();
    }
    let opening = [OPEN[0], OPEN[1], ("Verify SSH host", "\x1b")];
    let mut cancel = opening.to_vec();
    cancel.push(("local-marker", "q"));
    let output = home.run(&cancel);
    assert!(!rendered_contains(&output, "SSH read-only"));
    let output = home.run(&[
        OPEN[0],
        OPEN[1],
        ("Verify SSH host", "\t\r"),
        ("Verify SSH host", "\t\r"),
        ("SSH read-only", "q"),
    ]);
    assert!(rendered_contains(&output, "Jump host"));
    assert!(!home.root.path().join(".ssh/first-hosts").exists());
    assert!(!home.root.path().join(".ssh/lab-hosts").exists());
    expect_event(&mut events, Event::HandleClosed).await;
    target.server_finished().await.unwrap();
    gateway.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jump_mfa_challenge_requires_fresh_answers_on_manual_reconnect() {
    for key_required in [true, false] {
        check_jump_challenge_recovery(key_required).await;
    }
}

async fn check_jump_challenge_recovery(key_required: bool) {
    let (target, (_events, mut listings)) = traced_destination().await;
    let jump = gateway(3, Some(target.port), Some(key_required), [(), ()]).await;
    let proxy = Proxy::start("127.0.0.1".into(), jump.port).await;
    let home = profile(
        &target,
        &[(
            "first",
            &jump,
            proxy.port,
            3,
            "publickey,keyboard-interactive",
        )],
        "first",
    );
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    let rounds = [
        ("Secret code", "office\tsecret?123\r"),
        ("One-time code", "987654\r"),
    ];
    browser.until(&[
        OPEN[0],
        OPEN[1],
        rounds[0],
        rounds[1],
        ("SSH read-only", ""),
    ]);
    completed_listing(&mut listings, "initial", HOME).await;
    proxy.change(Route::Relay);
    browser.until(&[("disconnected", "")]);
    assert_eq!(proxy.attempts(), 1);
    browser.send(b"\x1bs");
    browser.until(&[
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", "\r"),
        rounds[0],
        rounds[1],
        ("SSH connection restored", ""),
    ]);
    completed_listing(&mut listings, "recovered", HOME).await;
    browser.send(b"q");
    browser.finish(&[]);
    assert_eq!(proxy.attempts(), 2);
    target.server_finished().await.unwrap();
    jump.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoking_an_inner_jump_blocks_pooled_reuse_and_recovery() {
    let (target, _events) = destination([()]).await;
    let middle = gateway(4, Some(target.port), None, [(), (), ()]).await;
    let entry = gateway(3, Some(middle.port), None, [(), (), ()]).await;
    let proxy = Proxy::start("127.0.0.1".into(), entry.port).await;
    let home = profile(
        &target,
        &[
            ("first", &entry, proxy.port, 3, "publickey"),
            ("middle", &middle, middle.port, 4, "publickey"),
        ],
        "first,middle",
    );
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[OPEN[0], OPEN[1], ("SSH read-only", "")]);
    assert_eq!(proxy.attempts(), 1);
    fs::write(
        home.root.path().join(".ssh/middle-hosts"),
        format!(
            "@revoked middle {}\n",
            middle.host_key.to_openssh().unwrap()
        ),
    )
    .unwrap();

    browser.send(b"\t\x1bs");
    browser.until(&[
        ("Authentication", "lab\r"),
        ("SSH host key is revoked", "\t\t\t\t\r\t\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", ""),
    ]);
    assert_eq!(
        proxy.attempts(),
        2,
        "the second pane must check the jump key again"
    );

    proxy.change(Route::Relay);
    browser.finish(&[("SSH host key is revoked", "q")]);
    assert_eq!(
        proxy.attempts(),
        3,
        "recovery must stop at the revoked jump"
    );
    let _ = target.server_finished().await;
    let _ = middle.server_finished().await;
    let _ = entry.server_finished().await;
}
