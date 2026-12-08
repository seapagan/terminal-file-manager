use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_retires_the_connection_with_metadata_still_blocked() {
    let (events, mut received) = mpsc::unbounded_channel();
    let (release, gate) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        metadata_gates: [None, Some(gate)].into(),
        max_sessions: Some(1),
        ..Subsystem::default()
    })
    .await;
    let home = browser::pooling::listing_home(&peer);
    let mut terminal = crate::proxy::Browser::new(home.command(), b"\x1b[?1049l");
    terminal.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &home.password()),
        ("SSH read-only", "\x1b[F\x1bo"),
        ("Resolving", ""),
    ]);
    timeout(LIMIT, async {
        while received.recv().await.unwrap() != Event::MetadataBlocked {}
    })
    .await
    .expect("server did not receive the metadata lookup");
    terminal.send(b"\x1b");
    terminal.finish(&[("other-local", "q")]);
    peer.server_finished().await.unwrap();
    drop(release);
}

#[tokio::test]
async fn one_slot_resumes_metadata_after_foreground_listing() {
    let (events, mut received) = mpsc::unbounded_channel();
    let (release, gate) = oneshot::channel();
    let (handoff, eof) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        max_sessions: Some(1),
        metadata_gates: [Some(gate)].into(),
        handoff: Some(handoff),
        ..Subsystem::default()
    })
    .await;
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let path = [HOME, b"/entry-\xff"].concat();
    let (details, (listing, ())) = timeout(LIMIT, async {
        tokio::join!(session.inspect_sftp(&path, None), async {
            expect_event(&mut received, Event::MetadataBlocked).await;
            tokio::join!(session.list_sftp(Some(HOME)), async {
                let (channel, server) = eof.await.unwrap();
                release.send(()).unwrap();
                server.close(channel).await.unwrap();
            })
        })
    })
    .await
    .expect("one-slot SFTP handoff stalled");
    assert!(listing.unwrap().1.any(|row| row.path().as_bytes() == path));
    let details = details.expect("inspection must resume on the shared SSH connection");
    assert_eq!(details.attributes.size, Some(5));
    assert_eq!(
        details.canonical.unwrap().as_bytes(),
        b"/canonical-metadata-marker"
    );
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}
