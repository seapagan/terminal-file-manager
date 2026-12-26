use super::*;
use crate::ssh::{
    capabilities::Evidence,
    channels::ABANDONED_OPEN,
    test_sftp::{self, ChannelControl},
};
use std::sync::atomic::AtomicUsize;

#[tokio::test]
async fn cancelled_open_refuses_waiters_until_the_late_channel_is_closed() {
    exercise_abandoned_open(true).await;
}

#[tokio::test]
async fn expired_wire_open_refuses_waiters_until_the_late_channel_is_closed() {
    exercise_abandoned_open(false).await;
}

async fn exercise_abandoned_open(cancel: bool) {
    let control = ChannelControl::default();
    let (seen, release) = control.hold_open();
    let mut closes = control.closes();
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) =
        test_sftp::connect_controlled(AdmissionOnly, opens.clone(), control).await;
    exercise_waiters(&session, opens, seen, release, &mut closes, cancel).await;
    test_sftp::finish(session, peer).await;
}

async fn exercise_waiters(
    session: &Session,
    opens: Arc<AtomicUsize>,
    seen: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
    closes: &mut tokio::sync::watch::Receiver<usize>,
    cancel: bool,
) {
    let (stop, signal) = oneshot::channel();
    let mut signal = Some(signal);
    let mut waiting = None;
    let original = session.acquire_sftp(Work::Browse, &mut signal);
    let queued = session.acquire_sftp(Work::Bulk, &mut waiting);
    tokio::pin!(original, queued);
    tokio::select! {
        seen = seen => seen.unwrap(),
        _ = &mut original => panic!("the wire OPEN was not held"),
    }
    assert_pending(&mut queued).await;
    if cancel {
        stop.send(()).unwrap();
    }
    let error = failure(original.await);
    assert_eq!(
        error.kind(),
        if cancel {
            io::ErrorKind::Interrupted
        } else {
            io::ErrorKind::TimedOut
        }
    );
    if !cancel {
        assert!(error.to_string().contains("Opening the SSH channel"));
    }
    let refused = failure(timeout(DISCONNECT_TIMEOUT * 2, queued).await.unwrap());
    assert_refused(&refused);
    let later = failure(
        timeout(
            DISCONNECT_TIMEOUT,
            session.acquire_sftp(Work::Browse, &mut None),
        )
        .await
        .unwrap(),
    );
    assert_refused(&later);
    assert_eq!(opens.load(Ordering::Relaxed), 1);
    assert!(!session.is_closed());
    close_and_reuse(session, &opens, release, closes).await;
}

async fn close_and_reuse(
    session: &Session,
    opens: &AtomicUsize,
    release: oneshot::Sender<()>,
    closes: &mut tokio::sync::watch::Receiver<usize>,
) {
    release.send(()).unwrap();
    timeout(DISCONNECT_TIMEOUT, closes.wait_for(|count| *count == 1))
        .await
        .unwrap()
        .unwrap();
    drop(
        timeout(DISCONNECT_TIMEOUT, session.capacity.acquire(Work::Browse))
            .await
            .unwrap(),
    );
    let reused = session.acquire_sftp(Work::Browse, &mut None).await.unwrap();
    assert_eq!(opens.load(Ordering::Relaxed), 2);
    session.finish_sftp(reused, None, Ok(())).await.unwrap();
}

#[tokio::test]
async fn abandoned_open_leaves_spare_capacity() {
    let control = ChannelControl::default();
    let mut closes = control.closes();
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) =
        test_sftp::connect_controlled(AdmissionOnly, opens, control.clone()).await;
    assert_eq!(
        session.channel_capacity(&mut None).await.unwrap(),
        Evidence::Usable(4)
    );
    timeout(DISCONNECT_TIMEOUT, closes.wait_for(|count| *count == 4))
        .await
        .unwrap()
        .unwrap();
    let (seen, _release) = control.hold_open();
    let (stop, signal) = oneshot::channel();
    let mut signal = Some(signal);
    let original = session.acquire_sftp(Work::Browse, &mut signal);
    tokio::pin!(original);
    tokio::select! {
        seen = seen => seen.unwrap(),
        _ = &mut original => panic!("the wire OPEN was not held"),
    }
    stop.send(()).unwrap();
    assert_eq!(failure(original.await).kind(), io::ErrorKind::Interrupted);
    // Both reserved browse lanes are held, even with physical slots to spare.
    let healthy = session.acquire_sftp(Work::Browse, &mut None).await.unwrap();
    let refused = failure(
        timeout(
            DISCONNECT_TIMEOUT * 2,
            session.acquire_sftp(Work::Browse, &mut None),
        )
        .await
        .unwrap(),
    );
    assert_refused(&refused);
    let bulk = session.acquire_sftp(Work::Bulk, &mut None).await.unwrap();
    test_sftp::disconnect_peer(&peer).await;
    drop((bulk, healthy));
    peer.await.unwrap();
}

#[tokio::test]
async fn retirement_wakes_a_waiter_before_abandoned_open_confirmation() {
    let control = ChannelControl::default();
    let (seen, _release) = control.hold_open();
    let (session, peer) =
        test_sftp::connect_controlled(AdmissionOnly, Arc::default(), control).await;
    let (stop, signal) = oneshot::channel();
    let mut signal = Some(signal);
    let original = session.acquire_sftp(Work::Browse, &mut signal);
    tokio::pin!(original);
    tokio::select! {
        seen = seen => seen.unwrap(),
        _ = &mut original => panic!("the wire OPEN was not held"),
    }
    stop.send(()).unwrap();
    assert_eq!(failure(original.await).kind(), io::ErrorKind::Interrupted);
    let mut signal = None;
    let queued = session.acquire_sftp(Work::Browse, &mut signal);
    tokio::pin!(queued);
    assert_pending(&mut queued).await;
    test_sftp::disconnect_peer(&peer).await;
    assert_eq!(
        failure(timeout(DISCONNECT_TIMEOUT, queued).await.unwrap()).kind(),
        io::ErrorKind::BrokenPipe
    );
    peer.await.unwrap();
}

async fn assert_pending(future: impl Future) {
    tokio::select! {
        biased;
        _ = future => panic!("request finished before its barrier"),
        () = std::future::ready(()) => {}
    }
}

fn assert_refused(error: &io::Error) {
    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    assert_eq!(error.to_string(), ABANDONED_OPEN);
}

fn failure(result: io::Result<OpenedSession>) -> io::Error {
    result.err().expect("channel admission must fail")
}
