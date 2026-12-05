use super::*;

#[tokio::test]
async fn activation_stats_targets_and_only_lists_directories() {
    let (peer, mut events) = peer_with_sftp().await;
    let ssh = std::sync::Arc::new(peer.connect(Credentials::Password(PASSWORD)).await.unwrap());
    let worker_session = ssh.clone();
    tokio::task::spawn_blocking(move || {
        check_targets(worker_session, &mut events);
    })
    .await
    .unwrap();
    std::sync::Arc::into_inner(ssh)
        .unwrap()
        .disconnect()
        .await
        .unwrap();
    peer.server_finished().await.unwrap();
}

fn check_targets(
    ssh: std::sync::Arc<terminal_file_manager::ssh::Session>,
    events: &mut UnboundedReceiver<Event>,
) {
    use terminal_file_manager::{
        app::{Request, RequestKind},
        fs::IgnoreContext,
        workers::{Pool, Value},
    };
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.attach_sftp(ssh);
    let runtime = tokio::runtime::Handle::current();
    let paths: [(&[u8], &str); 5] = [
        (b"/directory-link-\xff", ""),
        (b"/file-link", ""),
        (b"/broken-link", "No such file"),
        (b"/inaccessible-link", "Permission denied"),
        (b"/unknown", "target type is unavailable"),
    ];
    for (i, (path, error)) in paths.into_iter().enumerate() {
        pool.submit(Request {
            pane: 1,
            generation: i as u64,
            path: None,
            kind: RequestKind::SftpActivate(path.into()),
        });
        runtime.block_on(expect_event(events, Event::TargetStat(path.into())));
        let completed = pool.next(LIMIT).unwrap();
        match (path, completed.value) {
            (b"/directory-link-\xff", Value::SftpListing(Ok(entries))) => {
                assert_eq!(
                    entries[0].remote_path(),
                    Some(b"/directory-link-\xff/entry-\xff".as_slice())
                );
                runtime.block_on(expect_event(events, Event::HandleClosed));
            }
            (b"/file-link", Value::SftpFile) => {}
            (_, Value::SftpListing(Err(message))) if !error.is_empty() => assert!(
                message.contains(error) && !message.starts_with("SFTP directory listing"),
                "{message}"
            ),
            _ => panic!("unexpected completion for {path:?}"),
        }
        runtime.block_on(expect_event(events, Event::SubsystemEnded));
    }
}

#[tokio::test]
async fn activating_a_file_link_preserves_in_flight_metadata() {
    let (events, received) = mpsc::unbounded_channel();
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
    let ssh = std::sync::Arc::new(peer.connect(Credentials::Password(PASSWORD)).await.unwrap());
    let session = ssh.clone();
    let worker =
        tokio::task::spawn_blocking(move || check_metadata_during_activation(session, received));
    let (channel, server) = timeout(LIMIT, eof).await.unwrap().unwrap();
    release.send(()).unwrap();
    server.close(channel).await.unwrap();
    worker.await.unwrap();
    std::sync::Arc::into_inner(ssh)
        .unwrap()
        .disconnect()
        .await
        .unwrap();
    peer.server_finished().await.unwrap();
}

fn check_metadata_during_activation(
    ssh: std::sync::Arc<terminal_file_manager::ssh::Session>,
    mut events: UnboundedReceiver<Event>,
) {
    use terminal_file_manager::{
        app::{Request, RequestKind},
        fs::IgnoreContext,
        workers::{Pool, Value},
    };

    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.attach_sftp(ssh);
    let path = [HOME, b"/entry-\xfe"].concat();
    let request = |generation, kind| Request {
        pane: 1,
        generation,
        path: None,
        kind,
    };
    pool.submit(request(1, RequestKind::SftpMetadata(path.clone().into())));
    tokio::runtime::Handle::current().block_on(expect_event(&mut events, Event::MetadataBlocked));
    pool.submit(request(2, RequestKind::SftpActivate(path.into())));
    let mut completions = [pool.next(LIMIT).unwrap(), pool.next(LIMIT).unwrap()];
    completions.sort_by_key(|completion| completion.request.generation);
    let [metadata, activation] = completions;
    assert!(matches!(activation.value, Value::SftpFile));
    let Value::SftpMetadata(Ok(details)) = metadata.value else {
        panic!("activating a file link must preserve metadata for the selection");
    };
    assert_eq!(
        details.canonical.unwrap().as_bytes(),
        b"/canonical-metadata-marker"
    );
}
