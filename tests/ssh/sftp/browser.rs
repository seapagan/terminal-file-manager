//! Exercise the instrumented application against the owned loopback SSH fixture.
#[path = "browser/clipboard.rs"]
mod clipboard;
#[path = "browser/hosts.rs"]
pub(crate) mod hosts;
#[path = "browser/interactive.rs"]
pub(crate) mod interactive;
#[path = "browser/jumps.rs"]
pub(crate) mod jumps;
#[path = "browser/metadata.rs"]
mod metadata;
#[path = "browser/pooling.rs"]
pub(crate) mod pooling;
#[path = "browser/recovery.rs"]
pub(crate) mod recovery;

use super::{Event, LIMIT, PASSWORD, Peer, Subsystem, expect_event};
use crate::terminal_observation::rendered_contains;
use crate::{
    USER, fixture_key,
    interoperability::{browsing_command, terminal_driver, write_hashed_host},
};
use portable_pty::CommandBuilder;
use russh::keys::ssh_key::LineEnding;
use std::{
    fs,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};

pub(super) struct Home {
    root: TempDir,
    pub(super) endpoint: String,
}

impl Home {
    pub(super) fn new(port: u16) -> Self {
        let root = tempfile::tempdir().unwrap();
        for path in ["other", ".ssh"] {
            fs::create_dir(root.path().join(path)).unwrap();
        }
        #[cfg(unix)]
        for name in ["config", "direct.conf"] {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(root.path().join(".ssh").join(name))
                .unwrap();
        }
        fs::write(root.path().join("local-marker"), "").unwrap();
        fs::write(root.path().join("other/other-local"), "").unwrap();
        fixture_key(2)
            .write_openssh_file(root.path().join(".ssh/fixture-identity"), LineEnding::LF)
            .unwrap();
        Self {
            root,
            endpoint: format!("{USER}@127.0.0.1:{port}"),
        }
    }

    pub(super) fn command(&self) -> CommandBuilder {
        let mut command = browsing_command(self.root.path());
        command.env("ProgramData", self.root.path().join("data"));
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if std::env::var_os(crate::agent::OWNED_SOCKET).is_none() {
            command.env_remove("SSH_AUTH_SOCK");
        }
        #[cfg(windows)]
        command.env("SSH_AUTH_SOCK", self.agent_pipe());
        command
    }

    #[cfg(windows)]
    pub(super) fn agent_pipe(&self) -> String {
        let name = self.root.path().file_name().unwrap().to_string_lossy();
        format!(r"\\.\pipe\tfm-test-agent-{name}")
    }

    fn run(&self, steps: &[(&str, &str)]) -> String {
        terminal_driver::drive(self.command(), steps, false)
    }

    pub(super) fn password(&self) -> String {
        format!("{}\t\x1b[D\t{PASSWORD}\r", self.endpoint)
    }

    fn history(&self) -> std::path::PathBuf {
        self.root.path().join("config/tfm/ssh-history")
    }

    pub(super) fn known_hosts(&self) -> std::path::PathBuf {
        self.root.path().join(".ssh/known_hosts")
    }
}

#[test]
fn broken_openssh_discovery_leaves_recent_hosts_selectable() {
    let home = Home::new(2222);
    fs::write(home.root.path().join(".ssh/config"), "Include config\n").unwrap();
    fs::create_dir_all(home.history().parent().unwrap()).unwrap();
    fs::write(home.history(), format!("{}\n", home.endpoint)).unwrap();
    let transcript = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("Could not discover OpenSSH hosts", "127.0.0.1\r"),
        (&home.endpoint, "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(rendered_contains(&transcript, "SSH hosts"));
}

#[test]
fn manages_ssh_hosts_and_keeps_changes_across_restarts() {
    let home = Home::new(2222);
    let definitions = home.history().with_file_name("ssh-hosts.toml");
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("SSH hosts", "\x1bOR"),
        ("Manage SSH host", "office\tuser@example.com\t\x1b[D\r"),
        ("office ·", "\x1b"),
        ("Authentication", "\x1b"),
        ("local-marker", "q"),
    ]);
    let text = fs::read_to_string(&definitions).unwrap();
    assert!(text.contains("office"));
    assert!(text.contains("user@example.com:22"));
    assert!(text.contains("authentication = \"password\""));
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("office ·", "\x1b[15~"),
        ("Manage SSH host", "\x1b[F-new\r"),
        ("office-new ·", "\x1b[19~"),
        ("Remove SSH host", "\r"),
        ("office-new ·", "\x1b[19~"),
        ("Remove SSH host", "\x1b[D\r"),
        ("[F3 New]", "\x1b"),
        ("Authentication", "\x1b"),
        ("local-marker", "q"),
    ]);
    assert!(
        fs::read_to_string(definitions)
            .unwrap()
            .contains("hosts = []")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_metadata_popup_requests_server_canonical_path() {
    let (peer, _events) = super::peer_with_sftp().await;
    let home = Home::new(peer.port);
    let host = format!("[127.0.0.1]:{}", peer.port);
    write_hashed_host(&home.known_hosts(), &host, &peer.host_key);
    let output = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\x1b[F\x1bo"),
        ("canonical-metadata-marker", "\x1b"),
        ("other-local", "q"),
    ]);
    assert!(rendered_contains(&output, "Canonical"));
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_git_ignore_display_uses_the_existing_cycle_control() {
    let (events, _received) = mpsc::unbounded_channel();
    let (files, _reads) = super::ignore::Files::browser();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ignore: Some(files),
        ..Subsystem::default()
    })
    .await;
    let home = Home::new(peer.port);
    for i in 0..3 {
        for prefix in ["", "other/"] {
            fs::write(
                home.root.path().join(format!("{prefix}local-extra-{i}")),
                "",
            )
            .unwrap();
        }
    }
    let host = format!("[127.0.0.1]:{}", peer.port);
    write_hashed_host(&home.known_hosts(), &host, &peer.host_key);
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "i"),
        ("1 items", "i"),
        ("3 items", "q"),
    ]);
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_git_ignore_to_off_releases_the_only_slot_before_navigation() {
    let (release, gate) = oneshot::channel();
    let (files, mut reads) = super::ignore::Files::new(gate);
    let (observe, eof) = oneshot::channel();
    let (events, _received) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ignore: Some(files),
        max_sessions: Some(1),
        handoff: Some(observe),
        handoff_skip: 1,
        ..Subsystem::default()
    })
    .await;
    let home = pooling::listing_home(&peer);
    fs::write(
        home.root.path().join("config/tfm/config.toml"),
        "ignore = \"hide\"\n",
    )
    .unwrap();
    let mut browser = crate::proxy::Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", ""),
    ]);
    super::ignore::wait_for_rule_open(&mut reads).await;
    browser.send(b"i");
    let (channel, server) = tokio::time::timeout(LIMIT, eof).await.unwrap().unwrap();
    browser.send(b"\x1bl");
    browser.until(&[("Go to directory", "\x1b[H\r")]);
    release.send(()).unwrap();
    server.close(channel).await.unwrap();
    browser.finish(&[("root-marker", "q")]);
    assert_eq!(peer.attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stored_ssh_hosts_use_literal_endpoints_and_prompt_for_secrets() {
    let (events, _received) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ..Subsystem::default()
    })
    .await;
    let home = Home::new(peer.port);
    let definitions = home.history().with_file_name("ssh-hosts.toml");
    fs::create_dir_all(definitions.parent().unwrap()).unwrap();
    let definition = format!(
        "[[hosts]]\nname = 'work fixture'\nendpoint = '{}'\nauthentication = 'password'\n",
        home.endpoint
    );
    fs::write(&definitions, &definition).unwrap();
    fs::write(
        home.root.path().join(".ssh/config"),
        "Host *\nProxyJump unavailable\n",
    )
    .unwrap();
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", peer.port),
        &peer.host_key,
    );
    let password = format!("\t\t{PASSWORD}\r");
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("work fixture", "work\r"),
        ("Password", &password),
        ("SSH read-only", "q"),
    ]);
    assert_eq!(fs::read_to_string(definitions).unwrap(), definition);
    assert_eq!(
        fs::read_to_string(home.history()).unwrap(),
        "tfm\twork fixture\n"
    );
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_use_approval_persists_trust_and_history_for_a_verified_reconnect() {
    let (events, mut received) = mpsc::unbounded_channel();
    let listings = || Subsystem {
        events: Some(events.clone()),
        ..Subsystem::default()
    };
    let peer = Peer::start_sequence([Subsystem::default(), listings(), listings()]).await;
    let home = Home::new(peer.port);
    let transcript = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("Verify SSH host", "\x1b[D\r"),
        ("SSH read-only", "\x1bs"),
        ("Connected to", "\t\t\r"),
        ("Returned to the local directory", "q"),
    ]);
    assert!(rendered_contains(&transcript, "other-local"));
    expect_event(&mut received, Event::HandleClosed).await;
    assert_eq!(
        fs::read_to_string(home.history()).unwrap(),
        format!("{}\n", home.endpoint)
    );
    let identity = format!("[127.0.0.1]:{}", peer.port);
    let remembered = fs::read_to_string(home.known_hosts()).unwrap();
    let (host, key) = remembered.trim().split_once(' ').unwrap();
    assert_eq!(host, identity);
    assert_eq!(
        russh::keys::PublicKey::from_openssh(key)
            .unwrap()
            .key_data(),
        peer.host_key.key_data(),
    );
    write_hashed_host(&home.known_hosts(), &identity, &peer.host_key);
    assert_hashed_reconnect(&home);
    peer.server_finished().await.unwrap();
}

fn assert_hashed_reconnect(home: &Home) {
    let mut command = home.command();
    command.env("SSH_CONNECTION", "fixture");
    command.env_remove("STY");
    let steps = [
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("SSH hosts", "127.0.0.1\r"),
        (&home.endpoint, "\t\x1b[C\x1bOS"),
        ("Search:", "fixture\r\r"),
        ("SSH read-only", "ys"),
        ("Relative-path base set", "\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "\x1b[Byhr"),
        ("Sent 1 relative path via OSC 52", "q"),
    ];
    let transcript = terminal_driver::drive(command, &steps, false);
    assert!(transcript.contains("\x1b]52;c;Li4vLi4vcm9vdC1tYXJrZXI=\x1b\\"));
    assert!(!rendered_contains(&transcript, "Verify SSH host"));
    assert_eq!(
        fs::read_to_string(home.history()).unwrap(),
        format!("{}\n", home.endpoint)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_first_use_challenge_sends_no_credentials_and_writes_no_trust() {
    let peer = Peer::start().await;
    let home = Home::new(peer.port);
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("Verify SSH host", "\rq"),
    ]);
    assert_eq!(peer.attempts.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert!(!home.history().exists());
    assert!(!home.known_hosts().exists());
    let _ = peer.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_first_listing_keeps_local_panes_and_does_not_record_the_endpoint() {
    let peer = Peer::start_sequence([Subsystem::default(), Subsystem::default()]).await;
    let home = Home::new(peer.port);
    let transcript = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        // Select Trust once from the initial Cancel focus.
        ("Verify SSH host", "\t\r"),
        ("SFTP subsystem", "\t\t\t\rq"),
    ]);
    assert!(!rendered_contains(&transcript, "SSH read-only"));
    assert!(rendered_contains(&transcript, "other-local"));
    assert!(!home.history().exists());
    assert!(!home.known_hosts().exists());
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_stalled_first_listing_closes_ssh_without_installing_the_pane() {
    let (events, mut received) = mpsc::unbounded_channel();
    let (release, gate) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        list_gates: [Some(gate)].into(),
        ..Subsystem::default()
    })
    .await;
    let home = Home::new(peer.port);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", peer.port),
        &peer.host_key,
    );
    abort_pending_dialogue(&home, &mut received);
    peer.server_finished().await.unwrap();
    drop(release);
    assert!(!home.history().exists());
}

fn abort_pending_dialogue(home: &Home, received: &mut mpsc::UnboundedReceiver<Event>) {
    let mut tty = terminal_driver::Session::open(home.command()).unwrap();
    let mut script = tty.script();
    let deadline = Instant::now() + LIMIT;
    let mut transcript = Vec::new();
    let password = home.password();
    let steps = [
        ("local-marker", "\x1bs"),
        ("Authentication", password.as_str()),
    ];
    loop {
        match received.try_recv() {
            Ok(Event::ListingBlocked) => break,
            Err(mpsc::error::TryRecvError::Empty) => {}
            other => panic!("expected the listing to block, got {other:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "server never received the first listing"
        );
        assert!(
            !tty.read_step(
                Duration::from_millis(20),
                &mut script,
                &steps,
                &mut transcript,
                false
            )
            .unwrap()
        );
    }
    let writer = tty.writer.as_mut().unwrap();
    writer.write_all(b"\t\rq").unwrap();
    writer.flush().unwrap();
    tty.drive(&[], deadline, &mut transcript, false).unwrap();
    assert!(!String::from_utf8_lossy(&transcript).contains("SSH read-only"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn known_hosts_refusals_stop_the_browser_before_password_authentication() {
    for (marker, seed, reason) in [
        ("@revoked ", 1, "SSH host key is revoked"),
        (
            "@cert-authority ",
            1,
            "SSH host certificate trust is unsupported",
        ),
        ("", 3, "SSH host key changed"),
    ] {
        assert_host_refusal(marker, seed, reason).await;
    }
}

async fn assert_host_refusal(marker: &str, seed: u8, reason: &str) {
    let peer = Peer::start().await;
    let home = Home::new(peer.port);
    fs::write(
        home.known_hosts(),
        format!(
            "{marker}[127.0.0.1]:{} {}\n",
            peer.port,
            fixture_key(seed).public_key().to_openssh().unwrap()
        ),
    )
    .unwrap();
    let transcript = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        (reason, "\t\t\t\rq"),
    ]);
    assert!(!rendered_contains(&transcript, "Verify SSH host"));
    assert!(!home.history().exists());
    assert_eq!(peer.attempts.load(std::sync::atomic::Ordering::Relaxed), 0);
    let _ = peer.server_finished().await;
}

#[test]
fn key_picker_reports_an_unreadable_directory_and_leaves_the_form_usable() {
    let home = Home::new(22);
    let ssh = home.root.path().join(".ssh");
    fs::rename(&ssh, ssh.with_extension("old")).unwrap();
    fs::write(&ssh, "preserve this file").unwrap();
    let error = fs::read_dir(&ssh).unwrap_err().to_string();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "\t\x1b[C\x1bOS"),
        (&error, "\t\t\t\t\t\t\rq"),
    ]);
    assert_eq!(fs::read_to_string(&ssh).unwrap(), "preserve this file");
    assert!(!home.history().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_private_key_is_reported_after_host_verification_without_recording_history() {
    let peer = Peer::start().await;
    let home = Home::new(peer.port);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", peer.port),
        &peer.host_key,
    );
    let form = format!("{}\t\x1b[C\t~/.ssh/missing\r", home.endpoint);
    let transcript = home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &form),
        ("Could not load SSH private key", "\t\t\t\t\t\rq"),
    ]);
    assert!(!rendered_contains(&transcript, "Verify SSH host"));
    assert!(!rendered_contains(&transcript, "SSH read-only"));
    assert!(!home.history().exists());
    let _ = peer.server_finished().await;
}
