use super::*;
use crate::ssh::test_sftp::{self, copy_peer::*};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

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

#[tokio::test]
async fn the_second_relay_slot_wait_is_bounded_and_cancellable() {
    let (left, _) = adapter_peer(State::default());
    let (right, _) = adapter_peer(State::default());
    let (first, first_peer) = test_sftp::connect(left).await;
    let (second, second_peer) = test_sftp::connect(right).await;
    let held = second.capacity.acquire(Work::Bulk).await;
    check_second_slot_refusal(&first, &second, true).await;
    // The scripted peer allows one outstanding raw OPEN. Use a fresh
    // connection for the deadline case after closing the first raw channel.
    test_sftp::finish(first, first_peer).await;
    let (left, _) = adapter_peer(State::default());
    let (first, first_peer) = test_sftp::connect(left).await;
    check_second_slot_refusal(&first, &second, false).await;
    drop(held);
    test_sftp::finish(first, first_peer).await;
    test_sftp::finish(second, second_peer).await;
}

async fn check_second_slot_refusal(first: &Session, second: &Session, cancel: bool) {
    let opened = first.acquire_sftp(Work::Bulk, &mut None).await.unwrap();
    let (stop, signal) = oneshot::channel();
    let mut cancelled = Some(signal);
    let wait = acquire_second((first, opened), second, &mut cancelled);
    tokio::pin!(wait);
    tokio::select! {
        biased;
        _ = &mut wait => panic!("relay bypassed the second session's held slot"),
        () = std::future::ready(()) => {}
    }
    let (budget, expected) = if cancel {
        stop.send(()).unwrap();
        (DISCONNECT_TIMEOUT, io::ErrorKind::Interrupted)
    } else {
        (
            CONNECT_TIMEOUT + DISCONNECT_TIMEOUT,
            io::ErrorKind::TimedOut,
        )
    };
    let Err(error) = timeout(budget, &mut wait).await.unwrap() else {
        panic!("relay obtained the held slot");
    };
    assert_eq!(error.kind(), expected);
    if !cancel {
        assert!(
            error
                .to_string()
                .contains("Waiting for an SSH channel slot")
        );
    }
    let free = timeout(DISCONNECT_TIMEOUT, first.capacity.acquire(Work::Browse))
        .await
        .expect("relay must release the first slot");
    drop(free);
}

#[tokio::test]
async fn relay_observes_second_transport_retirement_while_first_is_busy() {
    let (wire, _) = adapter_peer(State::default());
    let side = || test_sftp::connect_controlled(wire.clone(), Arc::default(), Default::default());
    let ((left, left_peer), (right, right_peer)) = tokio::join!(side(), side());
    let (first, first_peer, second, second_peer) =
        if std::ptr::from_ref(&left).addr() < std::ptr::from_ref(&right).addr() {
            (&left, left_peer, &right, right_peer)
        } else {
            (&right, right_peer, &left, left_peer)
        };
    let held = first.capacity.acquire(Work::Browse).await;
    let mut cancelled = None;
    let pair = acquire_pair(first, second, &mut cancelled);
    tokio::pin!(pair);
    wait_pending(&mut pair).await;
    test_sftp::disconnect_peer(&second_peer).await;
    assert_eq!(
        pair_failure(timeout(DISCONNECT_TIMEOUT, pair).await.unwrap()).kind(),
        io::ErrorKind::BrokenPipe
    );
    assert!(!first.is_closed());
    drop(held);
    first
        .handle
        .disconnect(russh::Disconnect::ByApplication, "fixture finished", "")
        .await
        .unwrap();
    first_peer.await.unwrap();
    second_peer.await.unwrap();
}

#[tokio::test]
async fn relay_observes_either_retirement_after_holding_the_first_channel() {
    for retire_first in [false, true] {
        observe_relay_retirement(retire_first).await;
    }
}

async fn observe_relay_retirement(retire_first: bool) {
    let (wire, _) = adapter_peer(State::default());
    let control = test_sftp::ChannelControl::default();
    let mut first_closes = control.closes();
    let (first, first_peer) =
        test_sftp::connect_controlled(wire.clone(), Arc::default(), control).await;
    let second_opens = Arc::new(AtomicUsize::new(0));
    let (second, second_peer) =
        test_sftp::connect_controlled(wire, second_opens.clone(), Default::default()).await;
    let held = second.capacity.acquire(Work::Browse).await;
    let opened = first.acquire_sftp(Work::Bulk, &mut None).await.unwrap();
    let mut cancelled = None;
    let pair = acquire_second((&first, opened), &second, &mut cancelled);
    tokio::pin!(pair);
    wait_pending(&mut pair).await;
    if retire_first {
        test_sftp::disconnect_peer(&first_peer).await;
    } else {
        test_sftp::disconnect_peer(&second_peer).await;
    }
    assert_eq!(
        pair_failure(timeout(DISCONNECT_TIMEOUT, pair).await.unwrap()).kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(second_opens.load(Ordering::Relaxed), 0);
    drop(held);
    if !retire_first {
        timeout(
            DISCONNECT_TIMEOUT,
            first_closes.wait_for(|count| *count == 1),
        )
        .await
        .unwrap()
        .unwrap();
    }
    let surviving = if retire_first { &second } else { &first };
    surviving
        .handle
        .disconnect(russh::Disconnect::ByApplication, "fixture finished", "")
        .await
        .unwrap();
    first_peer.await.unwrap();
    second_peer.await.unwrap();
}

#[tokio::test]
async fn relay_retirement_leaves_the_second_late_open_owned_until_close() {
    let (wire, _) = adapter_peer(State::default());
    let (first, first_peer) = test_sftp::connect(wire.clone()).await;
    let control = test_sftp::ChannelControl::default();
    let (seen, release) = control.hold_open();
    let mut closes = control.closes();
    let opens = Arc::new(AtomicUsize::new(0));
    let (second, second_peer) = test_sftp::connect_controlled(wire, opens.clone(), control).await;
    {
        let first_channel = first.acquire_sftp(Work::Bulk, &mut None).await.unwrap();
        let mut cancelled = None;
        let pair = acquire_second((&first, first_channel), &second, &mut cancelled);
        tokio::pin!(pair);
        tokio::select! {
            seen = seen => seen.unwrap(),
            _ = &mut pair => panic!("relay completed before the second OPEN was confirmed"),
        }
        test_sftp::disconnect_peer(&first_peer).await;
        assert_eq!(
            pair_failure(timeout(DISCONNECT_TIMEOUT, pair).await.unwrap()).kind(),
            io::ErrorKind::BrokenPipe
        );
        wait_pending(second.capacity.acquire(Work::Browse)).await;
    }
    assert_eq!(opens.load(Ordering::Relaxed), 1);
    release.send(()).unwrap();
    timeout(DISCONNECT_TIMEOUT, closes.wait_for(|count| *count == 1))
        .await
        .unwrap()
        .unwrap();
    drop(
        timeout(DISCONNECT_TIMEOUT, second.capacity.acquire(Work::Browse))
            .await
            .unwrap(),
    );
    test_sftp::finish(second, second_peer).await;
    first_peer.await.unwrap();
}

async fn wait_pending(future: impl Future) {
    tokio::select! {
        biased;
        _ = future => panic!("relay acquired both channels before the barrier"),
        () = std::future::ready(()) => {}
    }
}

fn pair_failure(result: io::Result<(OpenedSession, OpenedSession)>) -> io::Error {
    result.err().expect("pair acquisition should fail")
}
