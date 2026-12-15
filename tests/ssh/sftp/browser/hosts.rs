use super::*;

pub(crate) fn denied_key_policy(
    port: u16,
    settings: &str,
    method: &str,
    notice: &str,
    trusted: Option<&russh::keys::PublicKey>,
) {
    let home = Home::new(port);
    fs::write(
        home.root.path().join(".ssh/config"),
        format!("Host lab\nHostName 127.0.0.1\nPort {port}\nUser {USER}\n{settings}\n"),
    )
    .unwrap();
    let form = format!("lab{method}\r");
    let known_hosts = home.known_hosts();
    if let Some(key) = trusted {
        write_hashed_host(&known_hosts, &format!("[127.0.0.1]:{port}"), key);
    }
    let original = fs::read(&known_hosts).ok();
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", form.as_str()),
        (notice, "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!rendered_contains(&output, "Verify SSH host"));
    assert_eq!(fs::read(known_hosts).ok(), original);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_pass_strict_trust_refuses_an_unknown_host_before_authentication() {
    let (send, mut offers) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        key_offers: Some(send),
        ..Default::default()
    })
    .await;
    denied_key_policy(
        peer.port,
        "Host 127.0.0.1\n StrictHostKeyChecking yes\n Match final all",
        "",
        "StrictHostKeyChecking requires a known SSH host key",
        None,
    );
    let _ = peer.server_finished().await;
    assert!(matches!(
        offers.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_key_policy_rejects_an_explicit_key_before_an_offer() {
    let (send, mut offers) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        key_offers: Some(send),
        ..Default::default()
    })
    .await;
    denied_key_policy(
        peer.port,
        "PubkeyAcceptedAlgorithms rsa-sha2-256",
        "\t\x1b[C\t~/.ssh/fixture-identity",
        "SSH private key is excluded",
        Some(&peer.host_key),
    );
    let _ = peer.server_finished().await;
    assert!(offers.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_agent_respects_the_configured_disablement() {
    let (send, mut offers) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        key_offers: Some(send),
        ..Default::default()
    })
    .await;
    denied_key_policy(
        peer.port,
        "IdentityAgent none\nIdentityFile ~/.ssh/fixture-identity",
        "\t\x1b[C\x1b[C\x1b[C",
        "SSH config disables the agent",
        Some(&peer.host_key),
    );
    let _ = peer.server_finished().await;
    assert!(offers.try_recv().is_err());
}

#[test]
fn partial_openssh_discovery_warns_and_keeps_a_valid_alias_selectable() {
    let home = Home::new(2222);
    let ssh = home.root.path().join(".ssh");
    fs::write(ssh.join("config"), "Include candidates/%n.conf\n").unwrap();
    let candidates = ssh.join("candidates");
    fs::create_dir(&candidates).unwrap();
    for (name, body) in [
        ("broken.conf", "Host broken\n User \"\n"),
        ("service.conf", "Host service\n"),
    ] {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(candidates.join(name))
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
    }
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("OpenSSH Include candidates skipped (1)", "service\r"),
        ("SSH host: service", "\x1b"),
        ("local-marker", "q"),
    ]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_tfm_config_can_opt_into_group_writable_ssh_files() {
    use std::os::unix::fs::PermissionsExt;

    let peer = Peer::start().await;
    let home = Home::new(peer.port);
    let ssh = home.root.path().join(".ssh");
    let main = ssh.join("config");
    let include = ssh.join("direct.conf");
    fs::write(&main, "Include direct.conf\n").unwrap();
    fs::write(&include, "[ssh]\nallow_group_writable_config = true\n").unwrap();
    fs::set_permissions(&include, fs::Permissions::from_mode(0o664)).unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "group-test\r"),
        ("Group-writable", "\x1b"),
        ("local-marker", "q"),
    ]);

    let settings = home.history().with_file_name("config.toml");
    fs::write(settings, "[ssh]\nallow_group_writable_config = true\n").unwrap();
    fs::set_permissions(&main, fs::Permissions::from_mode(0o664)).unwrap();
    fs::write(
        &include,
        format!(
            "Host group-test\nHostName 127.0.0.1\nPort {}\nUser {USER}\n",
            peer.port
        ),
    )
    .unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("group-test", "group-test\r"),
        ("SSH host: group-test", "\r"),
        ("Verify SSH host", "\x1b"),
        ("local-marker", "q"),
    ]);
    let _ = peer.server_finished().await;
}

#[test]
fn edits_and_promotes_a_manual_host_without_leaving_duplicate_history() {
    let home = Home::new(2222);
    fs::create_dir_all(home.history().parent().unwrap()).unwrap();
    let original = "user@original:2222";
    fs::write(home.history(), format!("{original}\n")).unwrap();
    let edit = format!("\x1b[F{}user@edited:2223\r", "\x7f".repeat(original.len()));
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("user@original:2222", "\x1b[15~"),
        ("Manage SSH host", &edit),
        ("user@edited:2223 · Manual", "\x1b"),
        ("Authentication", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert_eq!(
        fs::read_to_string(home.history()).unwrap(),
        "user@edited:2223\n"
    );
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("user@edited:2223", "\x1bOS"),
        ("Manage SSH host", "office\r"),
        ("office · user@edited:2223", "\x1b"),
        ("Authentication", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert_eq!(fs::read_to_string(home.history()).unwrap(), "tfm\toffice\n");
    let definitions = home.history().with_file_name("ssh-hosts.toml");
    assert!(
        fs::read_to_string(definitions)
            .unwrap()
            .contains("user@edited:2223")
    );
}

#[test]
fn duplicates_manual_and_saved_hosts_without_replacing_the_source() {
    let home = Home::new(2222);
    fs::create_dir_all(home.history().parent().unwrap()).unwrap();
    let history = "user@only-manual:2222\n";
    fs::write(home.history(), history).unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("user@only-manual:2222 · Manual", "\x1b[17~"),
        ("Manage SSH host", "separate\r"),
        ("separate · user@only-manual:2222", "separate\x1b[17~"),
        ("Manage SSH host", "\r"),
        ("separate copy · user@only-manual:2222", "\x1b"),
        ("Authentication", "\x1b"),
        ("local-marker", "q"),
    ]);
    let definitions = home.history().with_file_name("ssh-hosts.toml");
    let saved = fs::read_to_string(definitions).unwrap();
    assert!(saved.contains("name = \"separate\""));
    assert!(saved.contains("name = \"separate copy\""));
    assert_eq!(saved.matches("user@only-manual:2222").count(), 2);
    assert_eq!(fs::read_to_string(home.history()).unwrap(), history);
}

#[test]
fn removes_recent_alias_independently_and_copies_it_with_an_omissions_notice() {
    let home = Home::new(2222);
    let config = home.root.path().join(".ssh/config");
    let alias = "Host laboratory\nHostName actual.example\nUser remote\nProxyJump gateway\n";
    fs::write(&config, alias).unwrap();
    fs::create_dir_all(home.history().parent().unwrap()).unwrap();
    fs::write(home.history(), "openssh\tlaboratory\n").unwrap();
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("laboratory · OpenSSH", "\x1b[19~"),
        ("Remove SSH host", "\x1b[D\r"),
        ("OpenSSH configuration", "laboratory\x1b[17~"),
        ("Omitted OpenSSH settings", "\r"),
        ("laboratory copy · remote@actual.example:22", "\x1b"),
        ("Authentication", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(rendered_contains(&output, "proxyjump"));
    assert_eq!(fs::read_to_string(&config).unwrap(), alias);
    assert!(
        fs::read_to_string(home.history())
            .unwrap()
            .trim()
            .is_empty()
    );
    let definitions = home.history().with_file_name("ssh-hosts.toml");
    assert!(
        fs::read_to_string(definitions)
            .unwrap()
            .contains("remote@actual.example:22")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openssh_alias_uses_an_included_identity_and_its_own_known_hosts() {
    let (events, _received) = mpsc::unbounded_channel();
    let fixture = || Subsystem {
        events: Some(events.clone()),
        ..Subsystem::default()
    };
    let peer = Peer::start_sequence([Subsystem::default(), fixture(), fixture()]).await;
    let home = Home::new(peer.port);
    let ssh = home.root.path().join(".ssh");
    fs::write(ssh.join("config"), "Include direct.conf\n").unwrap();
    fs::write(ssh.join("direct.conf"), format!(
        "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile ~/.ssh/fixture-identity\nIdentitiesOnly yes\nIdentityAgent none\nHostKeyAlias lab-key\nUserKnownHostsFile ~/.ssh/lab-hosts\nGlobalKnownHostsFile none\nHashKnownHosts no\n",
        peer.port
    )).unwrap();
    let steps = [("local-marker", "\x1bs"), ("Authentication", "lab\r")];
    let mut first = steps.to_vec();
    first.extend([("Verify SSH host", "\x1b[D\r"), ("SSH files", "q")]);
    let output = home.run(&first);
    assert!(rendered_contains(&output, "lab-key"));
    let remembered = fs::read_to_string(ssh.join("lab-hosts")).unwrap();
    assert!(remembered.trim().starts_with("lab-key ssh-ed25519 "));
    assert!(!home.known_hosts().exists());
    assert_eq!(
        fs::read_to_string(home.history()).unwrap(),
        "openssh\tlab\n"
    );
    let again = [
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("lab · OpenSSH", "lb\r"),
        ("Authentication", "\r"),
        ("SSH files", "q"),
    ];
    assert!(!home.run(&again).contains("Verify SSH host"));
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn literal_global_trust_revocation_blocks_authentication_despite_expanded_decoy() {
    let peer = Peer::start().await;
    let home = Home::new(peer.port);
    let ssh = home.root.path().join(".ssh");
    fs::write(
        ssh.join("config"),
        format!(
            "Host lab\n HostName 127.0.0.1\n Port {}\n User {USER}\n HostKeyAlias lab-key\n UserKnownHostsFile none\n GlobalKnownHostsFile ~/.ssh/global-%k\n StrictHostKeyChecking yes\n IdentityAgent none\n IdentityFile none\n",
            peer.port
        ),
    )
    .unwrap();
    let key = peer.host_key.to_openssh().unwrap();
    fs::write(ssh.join("global-%k"), format!("@revoked lab-key {key}\n")).unwrap();
    fs::write(ssh.join("global-lab-key"), format!("lab-key {key}\n")).unwrap();
    let transcript = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\r"),
        ("SSH host key is revoked", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(!rendered_contains(&transcript, "Verify SSH host"));
    assert_eq!(peer.attempts.load(std::sync::atomic::Ordering::Relaxed), 0);
    let _ = peer.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openssh_transport_preferences_apply_during_host_trust_and_authentication() {
    let (events, mut received) = mpsc::unbounded_channel();
    let preferred = russh::Preferred {
        kex: (&[
            russh::kex::ECDH_SHA2_NISTP256,
            russh::kex::EXTENSION_SUPPORT_AS_SERVER,
            russh::kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
        ][..])
            .into(),
        cipher: (&[russh::cipher::AES_128_CTR][..]).into(),
        mac: (&[russh::mac::HMAC_SHA256][..]).into(),
        ..russh::Preferred::DEFAULT
    };
    let listing = Subsystem {
        events: Some(events),
        ..Subsystem::default()
    };
    let peer = Peer::start_with_preferences([Subsystem::default(), listing], preferred).await;
    let home = Home::new(peer.port);
    // Keep this transport test to the listing channel. A Git ignore lookup can open
    // another channel just as the terminal driver quits.
    let config = home.root.path().join("config/tfm");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "ignore = \"off\"\n").unwrap();
    fs::write(home.root.path().join(".ssh/config"), format!(
        "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile ~/.ssh/fixture-identity\nIdentityAgent none\nKexAlgorithms ^ecdh-sha2-nistp256\nCiphers aes128-ctr\nMACs hmac-sha2-256\n",
        peer.port
    )).unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\r"),
        ("Verify SSH host", "\x1b[D\x1b[D\r"),
        ("SSH files", "q"),
    ]);
    expect_event(&mut received, Event::HandleClosed).await;
    expect_event(&mut received, Event::SubsystemEnded).await;
    peer.server_finished().await.unwrap();
}

#[cfg(unix)]
pub(crate) async fn restricted_agent_uses_only_the_configured_public_key() {
    let (peer, [allowed, encrypted]) = restricted_agent_peer().await;
    let home = super::pooling::listing_home(&peer);
    let ssh = home.root.path().join(".ssh");
    for (name, seed) in [("other.pub", 3), ("allowed.pub", 2)] {
        fs::write(
            ssh.join(name),
            fixture_key(seed).public_key().to_openssh().unwrap(),
        )
        .unwrap();
    }
    crate::encrypted_fixture_key("fixture-key-passphrase")
        .write_openssh_file(ssh.join("encrypted"), LineEnding::LF)
        .unwrap();
    let address = format!(
        "HostName 127.0.0.1\nPort {}\nUser {USER}\nIdentitiesOnly yes",
        peer.port
    );
    fs::write(ssh.join("config"), format!(
        "Host excluded\n{address}\nIdentityFile ~/.ssh/other.pub\nHost allowed\n{address}\nIdentityFile ~/.ssh/allowed\nHost encrypted\n{address}\nIdentityFile ~/.ssh/encrypted\n",
    )).unwrap();
    let agent = |alias: &str| format!("{alias}\t\x1b[C\x1b[C\x1b[C\r");
    let excluded = agent("excluded");
    let enter = [
        ("local-marker", "\x1bs"),
        ("Authentication", excluded.as_str()),
    ];
    let mut rejected = enter.to_vec();
    rejected.extend([
        ("SSH server rejected the credentials", "\x1b"),
        ("local-marker", "q"),
    ]);
    let transcript = home.run(&rejected);
    assert!(!rendered_contains(&transcript, "SSH files"));
    for (endpoint, mut received) in [("allowed", allowed), ("encrypted", encrypted)] {
        let endpoint = agent(endpoint);
        home.run(&[
            ("local-marker", "\x1bs"),
            ("Authentication", &endpoint),
            ("SSH files", "\t\x1bs"),
            ("Authentication", &endpoint),
            ("SSH files", "q"),
        ]);
        for _ in 0..2 {
            expect_event(&mut received, Event::HandleClosed).await;
            expect_event(&mut received, Event::SubsystemEnded).await;
        }
    }
    peer.server_finished().await.unwrap();
}

#[cfg(unix)]
async fn restricted_agent_peer() -> (Peer, [mpsc::UnboundedReceiver<Event>; 2]) {
    // A background SFTP channel can close after a listing on the same connection.
    let (allowed, allowed_events) = mpsc::unbounded_channel();
    let (encrypted, encrypted_events) = mpsc::unbounded_channel();
    let accepts = |events| Subsystem {
        events: Some(events),
        ..Subsystem::default()
    };
    let peer =
        Peer::start_sequence([Subsystem::default(), accepts(allowed), accepts(encrypted)]).await;
    (peer, [allowed_events, encrypted_events])
}
