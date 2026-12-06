use super::*;
use crate::proxy::{Browser, Proxy, Route};

const FIRST: (&str, &str) = (
    "Secret code",
    "\x1b[200~office\x1b[201~\t\x1b[200~secret?123\x1b[201~\r",
);
const SECOND: (&str, &str) = ("One-time code", "\x1b[200~987654\x1b[201~\r");

async fn fixture<const N: usize>(
    key_required: bool,
    count: [(); N],
) -> (Peer, Home, mpsc::UnboundedReceiver<Event>) {
    let (events, received) = mpsc::unbounded_channel();
    let peer = Peer::start_server(
        count.map(|()| Subsystem {
            events: Some(events.clone()),
            ..Subsystem::default()
        }),
        russh::Preferred::DEFAULT,
        Some(key_required),
    )
    .await;
    let home = super::pooling::listing_home(&peer);
    (peer, home, received)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_interactive_obeys_echo_and_sends_both_rounds() {
    let (peer, home, _events) = fixture(false, [()]).await;
    let request = format!("{}\r", home.endpoint);
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &request),
        // Wait for each rendered answer before submitting or moving focus.
        (FIRST.0, "\x1b[200~office\x1b[201~"),
        ("Answer: office", "\t\x1b[200~secret?123\x1b[201~"),
        ("Answer: *********", "\r"),
        (SECOND.0, "\x1b[200~987654\x1b[201~"),
        ("Answer: ******", "\r"),
        ("SSH read-only", "q"),
    ]);
    assert!(!output.contains("secret?123"));
    assert!(!output.contains("987654"));
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn key_mfa_shares_the_authenticated_transport_with_automatic_login() {
    let (peer, home, mut events) = fixture(true, [()]).await;
    let request = format!("{}\t\x1b[C\t~/.ssh/fixture-identity\r", home.endpoint);
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &request),
        FIRST,
        SECOND,
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &format!("{}\r", home.endpoint)),
        ("SSH read-only", "q"),
    ]);
    for _ in 0..2 {
        expect_event(&mut events, Event::HandleClosed).await;
        expect_event(&mut events, Event::SubsystemEnded).await;
    }
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mfa_accepts_an_answer_after_the_former_transport_idle_deadline() {
    let (peer, home, _events) = fixture(true, [()]).await;
    fs::copy(
        home.root.path().join(".ssh/fixture-identity"),
        home.root.path().join(".ssh/id_ed25519"),
    )
    .unwrap();
    let mut browser = Browser::with_budget(home.command(), b"\x1b[?1049l", Duration::from_secs(60));
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &format!("{}\r", home.endpoint)),
        FIRST,
        (SECOND.0, ""),
    ]);
    // Cross the old 20-second transport limit while the second answer is pending.
    tokio::time::sleep(Duration::from_secs(21)).await;
    browser.send(SECOND.1.as_bytes());
    browser.finish(&[("SSH read-only", "q")]);
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_rejection_does_not_open_an_sftp_pane() {
    let (peer, home, _events) = fixture(false, [()]).await;
    let request = format!("{}\t\x1b[C\x1b[C\r", home.endpoint);
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &request),
        ("Secret code", "office\twrong\r"),
        ("SSH server rejected the credentials", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!output.contains("SSH read-only"));
    let _ = peer.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_recovery_authenticates_again_and_restores_both_panes() {
    let (peer, initial, _events) = fixture(true, [(), ()]).await;
    let proxy = Proxy::start("127.0.0.1".into(), peer.port).await;
    let mut home = initial;
    home.endpoint = format!("{USER}@127.0.0.1:{}", proxy.port);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", proxy.port),
        &peer.host_key,
    );
    let key = format!("{}\t\x1b[C\t~/.ssh/fixture-identity\r", home.endpoint);
    let reuse = format!("{}\r", home.endpoint);
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &key),
        FIRST,
        SECOND,
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &reuse),
        ("SSH read-only", ""),
    ]);
    assert_eq!(proxy.attempts(), 1);
    proxy.change(Route::Relay);
    browser.until(&[("disconnected", "")]);
    assert_eq!(proxy.attempts(), 1);
    browser.send(b"\x1bs");
    browser.finish(&[
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", "\r"),
        FIRST,
        SECOND,
        ("SSH connection restored", "\t\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "q"),
    ]);
    assert_eq!(proxy.attempts(), 2);
    peer.server_finished().await.unwrap();
}

#[cfg(unix)]
pub(crate) async fn agent_completes_mfa() {
    let (peer, home, _events) = fixture(true, [()]).await;
    home.run(&[
        ("local-marker", "\x1bs"),
        (
            "Authentication",
            &format!("{}\t\x1b[C\x1b[C\x1b[C\r", home.endpoint),
        ),
        FIRST,
        SECOND,
        ("SSH read-only", "q"),
    ]);
    peer.server_finished().await.unwrap();
}

#[cfg(unix)]
pub(crate) async fn automatic_prefers_agent_over_encrypted_key() {
    let (peer, home, _events) = fixture(true, [(); 3]).await;
    let ssh = home.root.path().join(".ssh");
    crate::encrypted_fixture_key("fixture-key-passphrase")
        .write_openssh_file(ssh.join("id_ed25519"), LineEnding::LF)
        .unwrap();
    fs::write(
        ssh.join("config"),
        format!(
            "Host file-only\nIdentityAgent none\nHost lab file-only\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile ~/.ssh/id_ed25519\n",
            peer.port
        ),
    )
    .unwrap();
    for host in [home.endpoint.as_str(), "lab"] {
        let output = home.run(&[
            ("local-marker", "\x1bs"),
            ("Authentication", &format!("{host}\r")),
            FIRST,
            SECOND,
            ("SSH read-only", "q"),
        ]);
        assert!(!output.contains("SSH private key passphrase"));
    }
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "file-only\r"),
        ("SSH private key passphrase", "fixture-key-passphrase\r"),
        FIRST,
        SECOND,
        ("SSH read-only", "q"),
    ]);
    peer.server_finished().await.unwrap();
}

#[cfg(unix)]
pub(crate) async fn continues_after_refused_agent_signature(
    refused: &russh::keys::PrivateKey,
    accepted: &russh::keys::PrivateKey,
) {
    let (seen, mut offers) = mpsc::unbounded_channel();
    let (events, _events) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        key_offers: Some(seen),
        events: Some(events),
        ..Default::default()
    })
    .await;
    let home = super::pooling::listing_home(&peer);
    let ssh = home.root.path().join(".ssh");
    refused
        .public_key()
        .write_openssh_file(ssh.join("first.pub"))
        .unwrap();
    accepted
        .public_key()
        .write_openssh_file(ssh.join("second.pub"))
        .unwrap();
    fs::write(ssh.join("config"), format!(
        "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentitiesOnly yes\nIdentityFile ~/.ssh/first.pub\nIdentityFile ~/.ssh/second.pub\n", peer.port,
    )).unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\t\x1b[C\x1b[C\x1b[C\r"),
        ("SSH read-only", "q"),
    ]);
    assert_eq!(
        offers.try_recv().unwrap().key_data(),
        refused.public_key().key_data()
    );
    assert_eq!(
        offers.try_recv().unwrap().key_data(),
        accepted.public_key().key_data()
    );
    assert!(offers.try_recv().is_err());
    peer.server_finished().await.unwrap();
}

#[cfg(unix)]
pub(crate) async fn explicit_agent_does_not_offer_a_disk_identity() {
    let (sender, mut offers) = mpsc::unbounded_channel();
    let (events, _events) = mpsc::unbounded_channel();
    let peer = Peer::start_with_keys(
        [Subsystem {
            key_offers: Some(sender),
            events: Some(events),
            ..Default::default()
        }],
        russh::Preferred::DEFAULT,
        None,
        crate::PeerKeys {
            host: 1,
            clients: vec![2, 4],
            forward: None,
        },
    )
    .await;
    let home = super::pooling::listing_home(&peer);
    let ssh = home.root.path().join(".ssh");
    fixture_key(4)
        .write_openssh_file(ssh.join("configured"), LineEnding::LF)
        .unwrap();
    fs::write(
        ssh.join("config"),
        format!(
            "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile ~/.ssh/configured\n",
            peer.port,
        ),
    )
    .unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\t\x1b[C\x1b[C\x1b[C\r"),
        ("SSH read-only", "q"),
    ]);
    let offered: Vec<_> = std::iter::from_fn(|| offers.try_recv().ok()).collect();
    let offered: Vec<_> = offered.iter().map(|key| key.key_data()).collect();
    assert!(offered.contains(&fixture_key(2).public_key().key_data()));
    assert!(!offered.contains(&fixture_key(4).public_key().key_data()));
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn alias_disabling_interactive_refuses_a_second_factor() {
    let (peer, home, _events) = fixture(true, [()]).await;
    fs::write(
        home.root.path().join(".ssh/config"),
        format!(
            "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile ~/.ssh/fixture-identity\nIdentityAgent none\nKbdInteractiveAuthentication no\n",
            peer.port
        ),
    )
    .unwrap();
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH requires keyboard-interactive authentication", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!output.contains("One-time code"));
    assert!(!output.contains("SSH read-only"));
    let _ = peer.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_reuse_rechecks_trust_and_rejects_a_changed_host_key() {
    let (peer, home, mut events) = fixture(true, [(), ()]).await;
    let request = format!("{}\t\x1b[C\t~/.ssh/fixture-identity\r", home.endpoint);
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &request),
        FIRST,
        SECOND,
        ("SSH read-only", ""),
    ]);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", peer.port),
        fixture_key(3).public_key(),
    );
    browser.send(b"\t\x1bs");
    browser.finish(&[
        ("Authentication", &format!("{}\r", home.endpoint)),
        ("SSH host key changed", "\x1b[Z\rq"),
    ]);
    expect_event(&mut events, Event::HandleClosed).await;
    expect_event(&mut events, Event::SubsystemEnded).await;
    assert!(events.try_recv().is_err(), "reuse opened a second listing");
    let _ = peer.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_prefers_configured_password_and_reuses_its_live_session() {
    let (events, mut received) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ..Subsystem::default()
    })
    .await;
    let home = super::pooling::listing_home(&peer);
    fs::write(
        home.root.path().join(".ssh/config"),
        format!(
            "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile ~/.ssh/fixture-identity\nIdentityAgent none\nPreferredAuthentications password,publickey\n",
            peer.port
        ),
    ).unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH password authentication", &format!("{PASSWORD}\r")),
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH read-only", "q"),
    ]);
    for _ in 0..2 {
        expect_event(&mut received, Event::HandleClosed).await;
        expect_event(&mut received, Event::SubsystemEnded).await;
    }
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_tries_password_after_an_unavailable_key() {
    let (events, mut received) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ..Subsystem::default()
    })
    .await;
    let home = super::pooling::listing_home(&peer);
    fs::write(
        home.root.path().join(".ssh/config"),
        format!(
            "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile none\nIdentityAgent none\nPreferredAuthentications publickey,password\n",
            peer.port
        ),
    ).unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH password authentication", &format!("{PASSWORD}\r")),
        ("SSH read-only", "q"),
    ]);
    expect_event(&mut received, Event::HandleClosed).await;
    expect_event(&mut received, Event::SubsystemEnded).await;
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_never_guesses_between_different_live_authentication_identities() {
    let (events, mut received) = mpsc::unbounded_channel();
    let listing = || Subsystem {
        events: Some(events.clone()),
        ..Subsystem::default()
    };
    let peer = Peer::start_sequence([listing(), listing(), listing()]).await;
    let home = super::pooling::listing_home(&peer);
    let key = format!("{}\t\x1b[C\t~/.ssh/fixture-identity\r", home.endpoint);
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &key),
        ("SSH read-only", "\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "\x1bs"),
        ("SSH connection", "\t\r"),
        ("Authentication", &format!("{}\r", home.endpoint)),
        ("SSH password authentication", &format!("{PASSWORD}\r")),
        ("entry-", "q"),
    ]);
    for _ in 0..4 {
        expect_event(&mut received, Event::HandleClosed).await;
        expect_event(&mut received, Event::SubsystemEnded).await;
    }
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_discovers_a_default_key_without_an_agent() {
    let (peer, home, _events) = fixture(true, [()]).await;
    fs::copy(
        home.root.path().join(".ssh/fixture-identity"),
        home.root.path().join(".ssh/id_ed25519"),
    )
    .unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &format!("{}\r", home.endpoint)),
        FIRST,
        SECOND,
        ("SSH read-only", "q"),
    ]);
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_unlocks_a_default_key_and_reuses_the_authenticated_transport() {
    let (peer, home, mut events) = fixture(true, [()]).await;
    const PASSPHRASE: &str = "fixture-key-unlock";
    crate::encrypted_fixture_key(PASSPHRASE)
        .write_openssh_file(home.root.path().join(".ssh/id_ed25519"), LineEnding::LF)
        .unwrap();
    let request = format!("{}\r", home.endpoint);
    let answer = format!("\x1b[200~{PASSPHRASE}\x1b[201~\r");
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &request),
        ("SSH private key passphrase", &answer),
        FIRST,
        SECOND,
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &request),
        ("SSH read-only", "q"),
    ]);
    assert!(!output.contains(PASSPHRASE));
    for _ in 0..2 {
        expect_event(&mut events, Event::HandleClosed).await;
        expect_event(&mut events, Event::SubsystemEnded).await;
    }
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_respects_identity_file_none_even_with_a_default_key() {
    let (peer, home, _events) = fixture(true, [()]).await;
    let ssh = home.root.path().join(".ssh");
    fs::rename(ssh.join("fixture-identity"), ssh.join("id_ed25519")).unwrap();
    fs::write(
        ssh.join("config"),
        format!(
            "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile none\nIdentityAgent none\nIdentitiesOnly yes\n",
            peer.port
        ),
    )
    .unwrap();
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH config disables the agent", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!output.contains("One-time code"));
    let _ = peer.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_stops_after_an_incorrect_key_passphrase() {
    let peer = Peer::start().await;
    let home = super::pooling::listing_home(&peer);
    crate::encrypted_fixture_key("fixture-key-unlock")
        .write_openssh_file(home.root.path().join(".ssh/id_ed25519"), LineEnding::LF)
        .unwrap();
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &format!("{}\r", home.endpoint)),
        ("SSH private key passphrase", "wrong-passphrase\r"),
        ("Could not load SSH private key", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!output.contains("SSH password authentication"));
    assert!(!output.contains("SSH read-only"));
    let _ = peer.server_finished().await;
}
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_uses_only_the_fixture_agent_pipe() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::windows::named_pipe::ServerOptions,
    };

    let (events, _events) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ..Default::default()
    })
    .await;
    let home = super::pooling::listing_home(&peer);
    let mut pipe = ServerOptions::new()
        .first_pipe_instance(true)
        .create(home.agent_pipe())
        .unwrap();
    let request = tokio::spawn(async move {
        pipe.connect().await.unwrap();
        // SSH2_AGENTC_REQUEST_IDENTITIES and an empty SSH2_AGENT_IDENTITIES_ANSWER.
        let mut message = [0; 5];
        pipe.read_exact(&mut message).await.unwrap();
        assert_eq!(message, [0, 0, 0, 1, 11]);
        pipe.write_all(&[0, 0, 0, 5, 12, 0, 0, 0, 0]).await.unwrap();
        assert_eq!(pipe.read(&mut message).await.unwrap(), 0);
    });
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &format!("{}\r", home.endpoint)),
        ("SSH password authentication", &format!("{PASSWORD}\r")),
        ("SSH read-only", "q"),
    ]);
    assert!(output.contains("SSH password authentication"));
    tokio::time::timeout(crate::LIMIT, request)
        .await
        .unwrap()
        .unwrap();
    peer.server_finished().await.unwrap();
}
