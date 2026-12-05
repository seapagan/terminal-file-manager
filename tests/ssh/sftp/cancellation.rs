use super::*;

#[tokio::test]
async fn replacement_listing_waits_for_the_peer_to_release_its_only_slot() {
    let (events, rx) = mpsc::unbounded_channel();
    let (release, listing_gate) = oneshot::channel();
    let (handoff, eof) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        max_sessions: Some(1),
        list_gates: [Some(listing_gate)].into(),
        handoff: Some(handoff),
        hold_session_until_eof: true,
        ..Subsystem::default()
    })
    .await;
    let ssh = std::sync::Arc::new(peer.connect(Credentials::Password(PASSWORD)).await.unwrap());
    let worker = ssh.clone();
    let mut browsing = tokio::task::spawn_blocking(move || replace_listing(worker, rx));
    let (channel, server) = tokio::select! {
        signal = timeout(LIMIT, eof) => signal.unwrap().unwrap(),
        completed = &mut browsing => {
            completed.unwrap();
            panic!("replacement completed before the peer released its slot");
        }
    };
    release.send(()).unwrap();
    server.close(channel).await.unwrap();
    browsing.await.unwrap();
    std::sync::Arc::into_inner(ssh)
        .unwrap()
        .disconnect()
        .await
        .unwrap();
    peer.server_finished().await.unwrap();
}

fn replace_listing(
    session: std::sync::Arc<terminal_file_manager::ssh::Session>,
    mut events: UnboundedReceiver<Event>,
) {
    use terminal_file_manager::{
        app::{Request, RequestKind},
        fs::IgnoreContext,
        workers::{Pool, Value},
    };
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.attach_sftp(session);
    let request = |generation, path: &[u8]| Request {
        pane: 1,
        generation,
        path: None,
        kind: RequestKind::SftpListing(path.into()),
    };
    pool.submit(request(1, b"/empty-\xfe"));
    tokio::runtime::Handle::current().block_on(expect_event(&mut events, Event::ListingBlocked));
    pool.submit(request(2, HOME));
    for _ in 0..2 {
        let completion = pool.next(LIMIT).expect("listing completion");
        match (completion.request.generation, completion.value) {
            (1, Value::Cancelled) => {}
            (2, Value::SftpListing(result)) => {
                let entries = result.expect("replacement listing succeeded");
                assert_eq!(entries[0].remote_name(), Some(b"entry-\xff".as_slice()));
            }
            _ => panic!("unexpected listing result"),
        }
    }
    assert_eq!(pool.active_count(), 0);
    assert_eq!(pool.pending_count(), 0);
    assert!(pool.next(Duration::from_millis(100)).is_none());
}

#[tokio::test]
async fn delayed_sftp_listing_leaves_native_listing_lane_available() {
    let (events, rx) = mpsc::unbounded_channel();
    let (release, list_gate) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        list_gates: [Some(list_gate)].into(),
        ..Subsystem::default()
    })
    .await;
    let ssh = std::sync::Arc::new(peer.connect(Credentials::Password(PASSWORD)).await.unwrap());
    let worker_session = ssh.clone();
    tokio::task::spawn_blocking(move || drive_listing_lanes(worker_session, rx, release))
        .await
        .unwrap();
    std::sync::Arc::into_inner(ssh)
        .unwrap()
        .disconnect()
        .await
        .unwrap();
    peer.server_finished().await.unwrap();
}

fn drive_listing_lanes(
    ssh: std::sync::Arc<terminal_file_manager::ssh::Session>,
    mut events: UnboundedReceiver<Event>,
    release: oneshot::Sender<()>,
) {
    use terminal_file_manager::{
        app::{Request, RequestKind},
        fs::IgnoreContext,
        workers::{Pool, Value},
    };
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.attach_sftp(ssh);
    pool.submit(Request {
        pane: 1,
        generation: 1,
        path: None,
        kind: RequestKind::SftpListing(HOME.into()),
    });
    tokio::runtime::Handle::current().block_on(expect_event(&mut events, Event::ListingBlocked));
    let local = tempfile::tempdir().unwrap();
    pool.submit(Request {
        pane: 0,
        generation: 1,
        path: Some(local.path().into()),
        kind: RequestKind::Listing,
    });
    let completed = pool.next(LIMIT).unwrap();
    assert_eq!(completed.request.pane, 0);
    assert_eq!(completed.request.generation, 1);
    assert!(matches!(completed.value, Value::Listing(Ok(listing)) if listing.path == local.path()));

    release.send(()).unwrap();
    let completed = pool.next(LIMIT).unwrap();
    assert_eq!(completed.request.pane, 1);
    assert_eq!(completed.request.generation, 1);
    let Value::SftpListing(Ok(entries)) = completed.value else {
        panic!("expected a successful SFTP listing");
    };
    assert_eq!(entries[0].remote_name(), Some(b"entry-\xff".as_slice()));
    assert!(entries.iter().all(|entry| entry.native_path().is_none()));
}

#[tokio::test]
async fn superseded_sftp_listings_close_both_channels_and_release_the_latest_request() {
    let (events, rx) = mpsc::unbounded_channel();
    let (listing_closes, mut closes) = mpsc::unbounded_channel();
    let (trace, mut listings) = mpsc::unbounded_channel();
    let (released, release_gate) = std::sync::mpsc::channel();
    let (release_first, first) = oneshot::channel();
    let (release_second, second) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        listing_trace: Some(("superseded", trace)),
        list_gates: [Some(first), Some(second)].into(),
        listing_closes: Some(listing_closes),
        max_sessions: Some(1),
        ..Subsystem::default()
    })
    .await;
    let ssh = std::sync::Arc::new(peer.connect(Credentials::Password(PASSWORD)).await.unwrap());
    let worker_session = ssh.clone();
    let worker = tokio::task::spawn_blocking(move || {
        supersede_listings(worker_session, rx, release_gate);
    });
    let (first, second) = assert_replacement_channels(&mut listings, &mut closes).await;
    // Keep each handler stalled until the client has sent EOF and the peer has closed both channels.
    drop((release_first, release_second));
    let events = [
        received_listing(&mut listings).await,
        received_listing(&mut listings).await,
    ];
    assert_cancelled_subsystems(events, first, second);
    released.send(()).unwrap();
    worker.await.unwrap();
    std::sync::Arc::into_inner(ssh)
        .unwrap()
        .disconnect()
        .await
        .unwrap();
    peer.server_finished().await.unwrap();
}

async fn assert_replacement_channels(
    listings: &mut UnboundedReceiver<ListingEvent>,
    closes: &mut UnboundedReceiver<ChannelId>,
) -> (ChannelId, ChannelId) {
    let first = listing_event(
        listings,
        "superseded",
        b"/empty-\xfe",
        ListingStatus::Opened,
    )
    .await;
    let second = listing_event(listings, "superseded", b"/denied", ListingStatus::Opened).await;
    assert_eq!(timeout(LIMIT, closes.recv()).await.unwrap(), Some(first));
    assert_eq!(timeout(LIMIT, closes.recv()).await.unwrap(), Some(second));
    assert_ne!(first, second);
    let newest = completed_listing(listings, "superseded", HOME).await;
    assert_ne!(first, newest);
    assert_ne!(second, newest);
    (first, second)
}

fn supersede_listings(
    ssh: std::sync::Arc<terminal_file_manager::ssh::Session>,
    mut events: UnboundedReceiver<Event>,
    released: std::sync::mpsc::Receiver<()>,
) {
    use terminal_file_manager::{
        app::{Request, RequestKind},
        fs::IgnoreContext,
        workers::Pool,
    };

    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.attach_sftp(ssh);
    let runtime = tokio::runtime::Handle::current();
    let request = |generation, path: &[u8]| Request {
        pane: 1,
        generation,
        path: None,
        kind: RequestKind::SftpListing(path.into()),
    };
    for (generation, path) in [(1, b"/empty-\xfe".as_slice()), (2, b"/denied")] {
        pool.submit(request(generation, path));
        runtime.block_on(expect_event(&mut events, Event::ListingBlocked));
    }
    pool.submit(request(3, HOME));
    assert_eq!(pool.active_count(), 2);
    assert_eq!(pool.pending_count(), 1);
    assert_exact_completions(&mut pool);
    released.recv_timeout(LIMIT).unwrap();
    assert_eq!(pool.active_count(), 0);
    assert_eq!(pool.pending_count(), 0);
    assert!(pool.next(Duration::from_millis(100)).is_none());
}

fn assert_exact_completions(pool: &mut terminal_file_manager::workers::Pool) {
    use terminal_file_manager::workers::Value;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut finished = (0..3)
        .map(|_| {
            pool.next(deadline.saturating_duration_since(std::time::Instant::now()))
                .unwrap()
        })
        .collect::<Vec<_>>();
    finished.sort_by_key(|item| item.request.generation);
    let generations: Vec<_> = finished
        .iter()
        .map(|item| item.request.generation)
        .collect();
    assert_eq!(generations, [1, 2, 3]);
    assert!(matches!(finished[0].value, Value::Cancelled));
    assert!(matches!(finished[1].value, Value::Cancelled));
    let latest = finished.pop().unwrap();
    assert_eq!(latest.request.generation, 3);
    let Value::SftpListing(Ok(entries)) = latest.value else {
        panic!("expected latest SFTP listing to succeed");
    };
    assert_eq!(entries[0].remote_name(), Some(b"entry-\xff".as_slice()));
}

async fn received_listing(trace: &mut UnboundedReceiver<ListingEvent>) -> ListingEvent {
    timeout(LIMIT, trace.recv()).await.unwrap().unwrap()
}

fn assert_cancelled_subsystems(mut events: [ListingEvent; 2], first: ChannelId, second: ChannelId) {
    events.sort_by_key(|event| event.channel);
    for (event, (channel, path)) in events
        .into_iter()
        .zip([(first, b"/empty-\xfe".as_slice()), (second, b"/denied")])
    {
        assert_eq!(event.connection, "superseded");
        assert_eq!(event.status, ListingStatus::SubsystemEnded);
        assert_eq!(event.channel, channel);
        assert_eq!(event.path.as_bytes(), path);
    }
}
