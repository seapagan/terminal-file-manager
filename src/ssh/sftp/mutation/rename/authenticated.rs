use super::*;
use crate::ssh::test_sftp;

#[tokio::test]
async fn session_rename_opens_one_subsystem_only_for_the_guarded_wire_request() {
    let expected = attrs(0o120777);
    let rename = Rename::new(SOURCE, &expected, Some(TARGET), DESTINATION, None).unwrap();
    let steps = parent_stats()
        .into_iter()
        .chain(guard(&rename, Err(StatusCode::NoSuchFile)))
        .chain([Step::Rename {
            posix: false,
            status: StatusCode::Ok,
        }]);
    let steps = Arc::new(Mutex::new(steps.collect()));
    let subsystems = Arc::new(AtomicUsize::new(0));
    let wire = Peer {
        steps: steps.clone(),
        stopping: Arc::default(),
        destination: DESTINATION.into(),
        advertise_posix: true,
        subsystems: subsystems.clone(),
    };
    let (session, peer) = test_sftp::connect(wire).await;
    assert_rejected_before_channel(&session, &expected).await;
    assert_eq!(subsystems.load(Ordering::Relaxed), 0);

    session
        .rename_sftp_operation(SOURCE, &expected, Some(TARGET), DESTINATION, None, None)
        .await
        .unwrap();
    assert_eq!(subsystems.load(Ordering::Relaxed), 1);
    assert!(steps.lock().unwrap().is_empty());

    test_sftp::finish(session, peer).await;
}

async fn assert_rejected_before_channel(session: &Session, expected: &FileAttributes) {
    let invalid = session
        .rename_sftp_operation(SOURCE, expected, None, DESTINATION, None, None)
        .await;
    assert_failed(invalid, io::ErrorKind::InvalidInput);
    let (cancel, cancelled) = oneshot::channel();
    cancel.send(()).unwrap();
    let cancelled = session
        .rename_sftp_operation(
            SOURCE,
            expected,
            Some(TARGET),
            DESTINATION,
            None,
            Some(cancelled),
        )
        .await;
    assert_failed(cancelled, io::ErrorKind::Interrupted);
}
