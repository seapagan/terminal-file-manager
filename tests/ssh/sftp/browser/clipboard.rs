use super::*;
use crate::proxy::Browser;
use russh::ChannelId;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_cancels_a_stalled_remote_relative_base_check() {
    let StalledCheck {
        peer,
        home: _home,
        mut browser,
        release,
        received: _received,
        ..
    } = stalled_check(false).await;
    browser.send(b"q");
    browser.finish(&[]);
    peer.server_finished().await.unwrap();
    drop(release);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnecting_cancels_a_stalled_remote_relative_base_check() {
    let StalledCheck {
        peer,
        home: _home,
        mut browser,
        release,
        received: _received,
        ..
    } = stalled_check(false).await;
    browser.send(b"\x1bs");
    browser.until(&[("Connected to", "\t\t\r")]);
    peer.server_finished().await.unwrap();
    browser.finish(&[("Returned to the local directory", "q")]);
    drop(release);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacing_the_transport_cancels_a_stalled_remote_relative_base_check() {
    let StalledCheck {
        peer,
        home,
        mut browser,
        release,
        received: _received,
        ..
    } = stalled_check(false).await;
    let (events, mut next_events) = mpsc::unbounded_channel();
    let next = Peer::start_with(Subsystem {
        events: Some(events),
        ..Subsystem::default()
    })
    .await;
    let mut trust = fs::read_to_string(home.known_hosts()).unwrap();
    trust.push_str(&format!(
        "[127.0.0.1]:{} {}\n",
        next.port,
        next.host_key.to_openssh().unwrap()
    ));
    fs::write(home.known_hosts(), trust).unwrap();
    let form = format!("{USER}@127.0.0.1:{}\t\x1b[D\t{PASSWORD}\r", next.port);
    browser.send(b"\x1bs");
    browser.until(&[("Connected to", "\t\r"), ("Authentication", &form)]);
    expect_event(&mut next_events, Event::HandleClosed).await;
    peer.server_finished().await.unwrap();
    browser.send(b"q");
    browser.finish(&[]);
    next.server_finished().await.unwrap();
    drop(release);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnecting_a_stalled_relative_base_check_keeps_the_pooled_pane_active() {
    let StalledCheck {
        peer,
        home: _home,
        mut browser,
        release,
        mut closes,
        received: _received,
        ..
    } = stalled_check(true).await;
    browser.send(b"\x1bs");
    browser.until(&[
        ("Connected to", "\t\t\r"),
        ("Returned to the local directory", ""),
    ]);
    timeout(LIMIT, closes.recv()).await.unwrap().unwrap();
    browser.send(b"\t\x1bl");
    browser.finish(&[("Go to directory", "\x1b[H\r"), ("root-marker", "q")]);
    assert_eq!(peer.attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
    peer.server_finished().await.unwrap();
    drop(release);
}

struct StalledCheck {
    peer: Peer,
    home: Home,
    browser: Browser,
    release: oneshot::Sender<()>,
    closes: mpsc::UnboundedReceiver<ChannelId>,
    received: mpsc::UnboundedReceiver<Event>,
}

async fn stalled_check(pooled: bool) -> StalledCheck {
    let (events, mut received) = mpsc::unbounded_channel();
    let (closed, closes) = mpsc::unbounded_channel();
    let (release, blocked) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        list_gates: if pooled {
            [None, None, Some(blocked)].into()
        } else {
            [None, Some(blocked)].into()
        },
        listing_closes: Some(closed),
        ..Subsystem::default()
    })
    .await;
    let home = pooling::listing_home(&peer);
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", if pooled { "\t\x1bs" } else { "ys" }),
    ]);
    if pooled {
        browser.until(&[
            ("Authentication", &home.password()),
            ("SSH read-only", "ys"),
        ]);
    }
    tokio::time::timeout(LIMIT, async {
        while let Some(event) = received.recv().await {
            if event == Event::ListingBlocked {
                return;
            }
        }
        panic!("remote relative base check did not reach OPENDIR");
    })
    .await
    .unwrap();
    StalledCheck {
        peer,
        home,
        browser,
        release,
        closes,
        received,
    }
}
