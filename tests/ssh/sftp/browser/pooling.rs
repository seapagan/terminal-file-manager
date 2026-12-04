use super::*;
use std::sync::atomic::Ordering;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn panes_share_one_login_and_cancel_only_their_own_channels() {
    let (events, mut received) = mpsc::unbounded_channel();
    let (closed, mut closes) = mpsc::unbounded_channel();
    let (release, blocked) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        list_gates: [None, None, Some(blocked)].into(),
        listing_closes: Some(closed),
        ..Subsystem::default()
    })
    .await;
    let home = listing_home(&peer);
    let (mut tty, mut transcript) = stall_right_pane(&home, &mut received);
    // Keep the right pane's request blocked while the left pane lists "/".
    let deadline = Instant::now() + LIMIT;
    let steps = [
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "\t\x1bs"),
        ("Connected to", "\t\t\r"),
        ("other-local", "\tr"),
    ];
    let mut script = tty.script();
    let w = tty.writer.as_mut().unwrap();
    w.write_all(b"\t\x1bl").unwrap();
    w.flush().unwrap();
    while script.step < steps.len() {
        advance(&mut tty, &mut script, &steps, &mut transcript, deadline);
    }

    // The right pane closes its stalled channel before the fixture releases it.
    tokio::time::timeout(LIMIT, closes.recv())
        .await
        .unwrap()
        .unwrap();
    expect_event(&mut received, Event::HandleClosed).await;
    expect_event(&mut received, Event::SubsystemEnded).await;
    expect_event(&mut received, Event::HandleClosed).await;
    expect_event(&mut received, Event::SubsystemEnded).await;
    let w = tty.writer.as_mut().unwrap();
    w.write_all(b"q").unwrap();
    w.flush().unwrap();
    tty.drive(&[], deadline, &mut transcript, false).unwrap();

    assert_eq!(peer.attempts.load(Ordering::Relaxed), 1);
    peer.server_finished().await.unwrap();
    drop(release);
}

pub(in crate::sftp) fn listing_home(peer: &Peer) -> Home {
    let home = Home::new(peer.port);
    write_hashed_host(
        &home.known_hosts(),
        &format!("[127.0.0.1]:{}", peer.port),
        &peer.host_key,
    );
    let config = home.root.path().join("config/tfm");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "ignore = \"off\"\n").unwrap();
    home
}

fn stall_right_pane(
    home: &Home,
    received: &mut mpsc::UnboundedReceiver<Event>,
) -> (terminal_driver::Session, Vec<u8>) {
    let mut tty = terminal_driver::Session::open(home.command()).unwrap();
    let mut script = tty.script();
    let deadline = Instant::now() + LIMIT;
    let mut transcript = Vec::new();
    let steps = [
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\x7f"),
    ];
    loop {
        match received.try_recv() {
            Ok(Event::ListingBlocked) => break,
            Ok(Event::HandleClosed | Event::SubsystemEnded)
            | Err(mpsc::error::TryRecvError::Empty) => {}
            other => panic!("expected the right pane listing to stall, got {other:?}"),
        }
        advance(&mut tty, &mut script, &steps, &mut transcript, deadline);
    }
    (tty, transcript)
}

fn advance(
    tty: &mut terminal_driver::Session,
    script: &mut terminal_driver::Script,
    steps: &[(&str, &str)],
    transcript: &mut Vec<u8>,
    deadline: Instant,
) {
    assert!(
        Instant::now() < deadline,
        "waiting for {:?}; output: {}",
        steps.get(script.step),
        String::from_utf8_lossy(&transcript[transcript.len().saturating_sub(4096)..]),
    );
    assert!(
        !tty.read_step(Duration::from_millis(20), script, steps, transcript, false)
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_password_cannot_reuse_a_live_login() {
    let (events, mut received) = mpsc::unbounded_channel();
    let peer = Peer::start_sequence([
        Subsystem {
            events: Some(events),
            ..Subsystem::default()
        },
        Subsystem::default(),
    ])
    .await;
    let home = listing_home(&peer);
    let wrong = home.password().replace(PASSWORD, "incorrect");
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &wrong),
        ("SSH server rejected the credentials", "\t\t\t\r\t\x1bl"),
        ("Go to directory", "\x1b[H\r"),
        ("root-marker", "q"),
    ]);
    assert_eq!(peer.attempts.load(Ordering::Relaxed), 2);
    for _ in 0..2 {
        expect_event(&mut received, Event::HandleClosed).await;
        expect_event(&mut received, Event::SubsystemEnded).await;
    }
    // The rejected connection ends without an authenticated session.
    let _ = peer.server_finished().await;
}

#[cfg(unix)]
pub(crate) async fn shares_an_agent_login() {
    connects_both_panes(|home| format!("{}\r", home.endpoint)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shares_an_encrypted_private_key_login() {
    connects_both_panes(|home| {
        let passphrase = "fixture-pooling-passphrase";
        crate::encrypted_fixture_key(passphrase)
            .write_openssh_file(
                home.root.path().join(".ssh/fixture-identity"),
                LineEnding::LF,
            )
            .unwrap();
        format!(
            "{}\t\x1b[C\t~/.ssh/fixture-identity\t{passphrase}\r",
            home.endpoint
        )
    })
    .await;
}

async fn connects_both_panes(form: impl FnOnce(&Home) -> String) {
    let (events, mut received) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ..Subsystem::default()
    })
    .await;
    let home = listing_home(&peer);
    let form = form(&home);
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &form),
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &form),
        ("SSH read-only", "q"),
    ]);
    for _ in 0..2 {
        expect_event(&mut received, Event::HandleClosed).await;
        expect_event(&mut received, Event::SubsystemEnded).await;
    }
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_different_transport_policy_gets_its_own_connection() {
    let (events, mut received) = mpsc::unbounded_channel();
    let listing = || Subsystem {
        events: Some(events.clone()),
        ..Subsystem::default()
    };
    let peer = Peer::start_sequence([listing(), listing()]).await;
    let home = listing_home(&peer);
    fs::write(
        home.root.path().join(".ssh/config"),
        format!(
            "Host normal narrowed\nHostName 127.0.0.1\nPort {}\nUser {USER}\nHost narrowed\nCiphers aes128-ctr\n",
            peer.port,
        ),
    )
    .unwrap();
    let normal = format!("normal\t\x1b[D\t{PASSWORD}\r");
    let narrowed = format!("narrowed\t\x1b[D\t{PASSWORD}\r");
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &normal),
        ("SSH read-only", "\t\x1bs"),
        ("Authentication", &narrowed),
        ("SSH read-only", "q"),
    ]);
    assert_eq!(peer.attempts.load(Ordering::Relaxed), 2);
    for _ in 0..2 {
        expect_event(&mut received, Event::HandleClosed).await;
        expect_event(&mut received, Event::SubsystemEnded).await;
    }
    peer.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoked_host_trust_is_rechecked_before_reuse() {
    let (events, mut received) = mpsc::unbounded_channel();
    let peer = Peer::start_sequence([
        Subsystem {
            events: Some(events),
            ..Subsystem::default()
        },
        Subsystem::default(),
    ])
    .await;
    let home = listing_home(&peer);
    let mut tty = terminal_driver::Session::open(home.command()).unwrap();
    let mut script = tty.script();
    let deadline = Instant::now() + LIMIT;
    let mut transcript = Vec::new();
    let steps = [
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password() as &str),
        ("SSH read-only", ""),
    ];
    while script.step < steps.len() {
        advance(&mut tty, &mut script, &steps, &mut transcript, deadline);
    }
    fs::write(
        home.known_hosts(),
        format!(
            "@revoked [127.0.0.1]:{} {}\n",
            peer.port,
            peer.host_key.to_openssh().unwrap()
        ),
    )
    .unwrap();
    let writer = tty.writer.as_mut().unwrap();
    writer.write_all(b"\t\x1bs").unwrap();
    writer.flush().unwrap();
    let steps = [
        ("Authentication", &home.password() as &str),
        ("SSH host key is revoked", "\t\t\t\rq"),
    ];
    tty.drive(&steps, deadline, &mut transcript, false).unwrap();
    assert_eq!(peer.attempts.load(Ordering::Relaxed), 1);
    expect_event(&mut received, Event::HandleClosed).await;
    expect_event(&mut received, Event::SubsystemEnded).await;
    let _ = peer.server_finished().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_panes_use_the_same_warm_ignore_rules() {
    let (events, _received) = mpsc::unbounded_channel();
    let (files, mut reads) = super::super::ignore::Files::browser();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ignore: Some(files),
        ..Subsystem::default()
    })
    .await;
    let home = listing_home(&peer);
    fs::write(
        home.root.path().join("config/tfm/config.toml"),
        "ignore = \"hide\"\n",
    )
    .unwrap();
    fs::write(home.root.path().join("other/also-local"), "").unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("1 items", "\t\x1bs"),
        ("Authentication", &home.password()),
        ("1 items", "q"),
    ]);
    peer.server_finished().await.unwrap();
    let excludes = std::iter::from_fn(|| reads.try_recv().ok())
        .filter(|path| path.ends_with(b"/.git/info/exclude"))
        .count();
    assert_eq!(excludes, 1);
}
