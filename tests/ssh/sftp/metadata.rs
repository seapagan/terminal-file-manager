use super::*;

#[tokio::test]
async fn one_slot_resumes_metadata_after_foreground_listing() {
    let (events, mut received) = mpsc::unbounded_channel();
    let (release, gate) = oneshot::channel();
    let (handoff, eof) = oneshot::channel();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        max_sessions: Some(1),
        metadata_gate: Some(gate),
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
