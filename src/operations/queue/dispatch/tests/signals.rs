use super::*;

#[test]
fn disconnected_coordinator_cannot_authorise_a_conflict_or_owned_stage() {
    let fixture = StageFixture::new();
    let (events, receive) = mpsc::sync_channel(1);
    drop(receive);
    let cancel = AtomicBool::new(false);
    assert!(matches!(
        conflict(13, fixture.conflict(), &events, &cancel),
        Decision::Cancel
    ));
    assert!(matches!(fixture.claim(&events, &cancel), Decision::Cancel));
}

#[test]
fn abandoning_conflict_prompt_cancels_the_waiting_worker() {
    let fixture = StageFixture::new();
    let (events, receive) = mpsc::sync_channel(1);
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| conflict(13, fixture.conflict(), &events, &cancel));
        drop(conflict_reply(&receive));
        assert!(matches!(worker.join().unwrap(), Decision::Cancel));
    });
}

#[test]
fn cancelling_a_waiting_conflict_works_while_the_prompt_keeps_its_reply_channel() {
    let fixture = StageFixture::new();
    let (events, receive) = mpsc::sync_channel(1);
    let (finished, result) = mpsc::sync_channel(1);
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            finished
                .send(conflict(13, fixture.conflict(), &events, &cancel))
                .unwrap();
        });
        let reply = conflict_reply(&receive);
        assert_waiting(&result);
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            result.recv_timeout(Duration::from_secs(5)).unwrap(),
            Decision::Cancel
        ));
        assert!(reply.send(Decision::Replace).is_err());
    });
}

#[test]
fn denied_or_abandoned_stage_claim_cannot_authorise_a_write() {
    let fixture = StageFixture::new();
    for decision in [Some(false), None] {
        let (events, receive) = mpsc::sync_channel(1);
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| fixture.claim(&events, &cancel));
            let reply = fixture.claim_reply(&receive);
            if let Some(approved) = decision {
                reply.send(approved).unwrap();
            }
            drop(reply);
            assert!(matches!(worker.join().unwrap(), Decision::Cancel));
        });
    }
}

#[test]
fn cancelling_a_waiting_stage_claim_refuses_late_approval() {
    let fixture = StageFixture::new();
    let (events, receive) = mpsc::sync_channel(1);
    let (finished, result) = mpsc::sync_channel(1);
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| finished.send(fixture.claim(&events, &cancel)).unwrap());
        let reply = fixture.claim_reply(&receive);
        assert_waiting(&result);
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            result.recv_timeout(Duration::from_secs(5)).unwrap(),
            Decision::Cancel
        ));
        assert!(reply.send(true).is_err());
    });
}

fn assert_waiting(result: &mpsc::Receiver<Decision>) {
    // Hold the reply channel across several production polling intervals.
    assert!(matches!(
        result.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
}

fn conflict_reply(receive: &mpsc::Receiver<Message>) -> mpsc::SyncSender<Decision> {
    let Message::Update(Update::Conflict { id, event, reply }) =
        receive.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected conflict prompt");
    };
    assert_eq!(id, 13);
    assert!(matches!(event, Event::Conflict { .. }));
    reply
}

struct StageFixture {
    _temp: tempfile::TempDir,
    root: crate::fs::Entry,
    payload: crate::fs::Entry,
}

impl StageFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("owned-stage");
        std::fs::create_dir(&root).unwrap();
        let payload = root.join("payload");
        std::fs::write(&payload, b"stage evidence").unwrap();
        Self {
            root: crate::fs::inspect(&root),
            payload: crate::fs::inspect(&payload),
            _temp: temp,
        }
    }

    fn conflict(&self) -> Event {
        Event::Conflict {
            source: Box::new(self.payload.clone()),
            destination: Box::new(self.root.clone()),
            paths: None,
            replace_available: true,
            newer_available: false,
        }
    }

    fn claim(&self, events: &mpsc::SyncSender<Message>, cancel: &AtomicBool) -> Decision {
        claim(
            17,
            Box::new(self.root.clone()),
            Box::new(self.payload.clone()),
            events,
            cancel,
        )
    }

    fn claim_reply(&self, receive: &mpsc::Receiver<Message>) -> mpsc::SyncSender<bool> {
        let Message::Claim {
            id,
            root,
            payload,
            accepted,
        } = receive.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected owned-stage claim");
        };
        assert_eq!(id, 17);
        assert_eq!(root.local_path(), self.root.local_path());
        assert_eq!(payload.local_path(), self.payload.local_path());
        accepted
    }
}
