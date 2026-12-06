use super::*;
use crate::sftp::{HOME, completed_listing};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deferred_metadata_path_is_not_sent_to_a_replacement_host() {
    let (first, _events) = super::super::peer_with_sftp().await;
    let (requests, mut received) = mpsc::unbounded_channel();
    let (events, _second_events) = mpsc::unbounded_channel();
    let (trace, mut listings) = mpsc::unbounded_channel();
    let second = Peer::start_with(Subsystem {
        events: Some(events),
        metadata_requests: Some(requests),
        listing_trace: Some(("replacement", trace)),
        listing_marker: Some("replacement-marker"),
        ..Subsystem::default()
    })
    .await;
    let home = pooling::listing_home(&first);
    let mut trust = fs::read_to_string(home.known_hosts()).unwrap();
    trust.push_str(&format!(
        "[127.0.0.1]:{} {}\n",
        second.port,
        second.host_key.to_openssh().unwrap()
    ));
    fs::write(home.known_hosts(), trust).unwrap();
    let next = format!("{USER}@127.0.0.1:{}\t\x1b[D\t{PASSWORD}\r", second.port);
    let mut browser = crate::proxy::Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\x1b[B"),
        ("entry-", "\x1bs"),
        ("Connected to", "\t\r"),
        ("Authentication", &next),
    ]);
    completed_listing(&mut listings, "replacement", HOME).await;
    browser.until(&[
        ("replacement-marker", "\x1bp\x1bi"),
        ("Metadata — wheel scrolls", ""),
    ]);
    tokio::time::sleep(Duration::from_millis(160)).await;
    browser.send(b"q");
    browser.finish(&[]);
    first.server_finished().await.unwrap();
    second.server_finished().await.unwrap();
    let observed: Vec<_> = std::iter::from_fn(|| received.try_recv().ok()).collect();
    assert!(
        observed.is_empty(),
        "replacement host received {observed:?}"
    );
}
