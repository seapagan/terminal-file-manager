use super::*;
use crate::ssh::test_sftp::{self, copy_peer::*};

#[tokio::test]
async fn source_initialization_rejection_leaves_destination_unmutated() {
    let mut denied = State::default();
    denied.fault = Fault::InitDenied;
    let (read, _) = adapter_peer(denied);
    let (write, observed) = adapter_peer(State::default());
    let (source, source_peer) = test_sftp::connect(read).await;
    let (destination, destination_peer) = test_sftp::connect(write).await;
    let expected = source_attrs(CONTENT.len() as u64);
    let Err(error) = destination
        .stage_sftp_relay(
            (&source, SOURCE, &expected),
            (FINAL, &private_sibling(FINAL).unwrap()),
            SftpStageOptions::default(),
            (None, None),
        )
        .await
    else {
        panic!("source initialization failed but relay reported success");
    };

    assert_eq!(error.writer, SftpWriterState::Absent);
    assert_eq!(error.acknowledged_bytes, 0);
    assert!(
        matches!(error.error, SftpMutation::Failed(error) if error.to_string().contains("source initialization"))
    );
    assert_eq!(observed.lock().unwrap().writes, 0);
    test_sftp::finish(source, source_peer).await;
    test_sftp::finish(destination, destination_peer).await;
}

#[tokio::test]
async fn failure_acquiring_second_channel_releases_first_session_slot() {
    let (left, _) = adapter_peer(State::default());
    let (right, _) = adapter_peer(State::default());
    let (left, left_peer) = test_sftp::connect(left).await;
    let (right, right_peer) = test_sftp::connect(right).await;

    let (first, first_peer, second, second_peer) =
        if std::ptr::from_ref(&left).addr() < std::ptr::from_ref(&right).addr() {
            (&left, left_peer, &right, right_peer)
        } else {
            (&right, right_peer, &left, left_peer)
        };
    second
        .handle
        .disconnect(russh::Disconnect::ByApplication, "fixture closed", "")
        .await
        .unwrap();
    timeout(CONNECT_TIMEOUT, second_peer)
        .await
        .unwrap()
        .unwrap();

    assert!(acquire_pair(first, second, &mut None).await.is_err());
    let free = timeout(DISCONNECT_TIMEOUT, first.capacity.acquire(Work::Browse))
        .await
        .expect("failed pair must return its first slot");
    drop(free);
    if std::ptr::eq(first, &left) {
        test_sftp::finish(left, first_peer).await;
    } else {
        test_sftp::finish(right, first_peer).await;
    }
}
