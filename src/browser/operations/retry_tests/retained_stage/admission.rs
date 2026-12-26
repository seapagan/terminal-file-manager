use super::*;
use crate::operations::{Stage, Update};
use std::{
    sync::{Arc, atomic::AtomicUsize},
    time::{Duration, Instant},
};
use tokio::{runtime::Handle, sync::oneshot, time::timeout};
use wire::Reply;

const BUDGET: Duration = Duration::from_secs(4);

struct Upload {
    root: tempfile::TempDir,
    controller: Controller,
    queue: Queue,
    pool: Pool,
    wire: Wire,
    control: test_sftp::ChannelControl,
    runtime: Handle,
    peer: russh::server::RunningSession<test_sftp::Peer<Wire>>,
}

impl Upload {
    fn new() -> Self {
        let (root, controller, queue, _) = fixture();
        let mut pool = Pool::new(Default::default()).unwrap();
        let runtime = pool.operation_runtime().unwrap();
        let wire = Wire::default();
        wire.seed(b"/", 0o040755, b"");
        wire.seed(b"/target", 0o040755, b"");
        let control = test_sftp::ChannelControl::default();
        let (session, peer) = runtime.block_on(test_sftp::connect_controlled(
            wire.clone(),
            Arc::<AtomicUsize>::default(),
            control.clone(),
        ));
        pool.install_ssh(1, session);
        Self {
            root,
            controller,
            queue,
            pool,
            wire,
            control,
            runtime,
            peer,
        }
    }

    fn submit(&mut self, source: &Path, operation: Operation) -> u64 {
        let approval = upload_operation(
            &mut self.controller,
            &self.pool,
            source,
            "/target",
            operation,
        );
        register_sftp(&mut self.controller, &mut self.queue, approval, None).unwrap();
        self.controller.app.operations.history.last().unwrap().id
    }

    fn arm(&self, reply: Reply) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (gate, seen, release) = test_sftp::gate();
        self.wire.hold_reply(reply, gate);
        (seen, release)
    }

    fn wait(&self, signal: oneshot::Receiver<()>) {
        self.runtime.block_on(timeout_signal(signal));
    }

    fn finish(self) {
        drop(self.queue);
        let mut pool = self.pool;
        pool.shutdown_ssh().unwrap();
        self.runtime.block_on(self.peer).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn jobs_retry_after_real_prepublication_refusal_from_an_abandoned_open() {
    let mut upload = Upload::new();
    let link = upload.root.path().join("link");
    std::os::unix::fs::symlink("../missing", &link).unwrap();
    let (stage_reply, release_stage) = upload.arm(Reply::LinkTarget);
    let parent = upload.submit(&link, Operation::Copy);
    upload.wait(stage_reply);
    let release_open = abandon_competing_listing(&upload, release_stage);
    assert_eq!(
        acknowledge(&mut upload.controller, &mut upload.queue, Decision::Cancel),
        parent
    );
    let job = upload.controller.app.operations.history.last().unwrap();
    assert!(
        job.record.as_ref().unwrap().entries[0]
            .detail
            .contains("abandoned channel OPEN")
    );
    let stage = retained_verified_link(&upload.controller);
    assert!(upload.wire.entry(b"/target/link").is_none());
    let original = upload.wire.entry(&stage).unwrap();
    assert_eq!(original.data, b"../missing");

    let mut closed = upload.control.closes();
    let previous = *closed.borrow();
    release_open.send(()).unwrap();
    upload.runtime.block_on(async {
        timeout(BUDGET, closed.wait_for(|count| *count > previous))
            .await
            .unwrap()
            .unwrap();
    });
    let child = retry_from_jobs(&mut upload.controller, &mut upload.queue, &upload.pool);
    assert_completed(&upload.controller, child, parent);
    assert_eq!(
        upload.wire.entry(b"/target/link").unwrap().data,
        b"../missing"
    );
    assert_eq!(upload.wire.entry(&stage).unwrap(), original);
    upload.finish();
}

#[cfg(unix)]
fn abandon_competing_listing(
    upload: &Upload,
    release_stage: oneshot::Sender<()>,
) -> oneshot::Sender<()> {
    let (seen_open, release_open) = upload.control.hold_open();
    let session = upload.pool.operation_lease(1).unwrap();
    upload.runtime.block_on(async {
        let (stop, signal) = oneshot::channel();
        let listing = session.browse_sftp(b"/target", false, signal);
        tokio::pin!(listing);
        // Queue this browse while the writer still owns its raw stage channel.
        tokio::select! {
            biased;
            _ = &mut listing => panic!("competing browse bypassed the worker slot"),
            () = std::future::ready(()) => {}
        }
        release_stage.send(()).unwrap();
        tokio::select! {
            () = timeout_signal(seen_open) => {}
            _ = &mut listing => panic!("competing browse bypassed the held OPEN"),
        }
        // Ensure the browse has been polled before allowing the writer to compete.
        drop(stop);
        let error = timeout(BUDGET, listing)
            .await
            .unwrap()
            .err()
            .expect("browse must cancel");
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    });
    release_open
}

#[test]
fn queued_move_cancelled_after_rename_keeps_the_committed_destination_and_source() {
    let upload = Upload::new();
    let source = upload.root.path().join("file");
    fs::write(&source, b"approved bytes").unwrap();
    check_after_ack(
        upload,
        &source,
        b"/target/file",
        b"approved bytes",
        Reply::Publish,
        true,
    );
}

#[cfg(unix)]
#[test]
fn queued_link_move_cancellation_during_postpublication_readlink_preserves_evidence() {
    for cancel in [false, true] {
        let upload = Upload::new();
        let source = upload.root.path().join("link");
        std::os::unix::fs::symlink("../missing", &source).unwrap();
        check_after_ack(
            upload,
            &source,
            b"/target/link",
            b"../missing",
            Reply::PublishedLinkAttributes,
            cancel,
        );
    }
}

fn check_after_ack(
    mut upload: Upload,
    source: &Path,
    destination: &[u8],
    bytes: &[u8],
    reply: Reply,
    cancel: bool,
) {
    let (verification, release_reply) = upload.arm(reply);
    let job = upload.submit(source, Operation::Move);
    upload.wait(verification);
    let (waiting, release_open) = upload.control.hold_open();
    release_reply.send(()).unwrap();
    upload.wait(waiting);
    assert_committed_progress(&mut upload, job);
    assert_eq!(upload.wire.entry(destination).unwrap().data, bytes);
    if cancel {
        upload.queue.cancel(job);
        assert_eq!(
            acknowledge(&mut upload.controller, &mut upload.queue, Decision::Cancel),
            job
        );
        assert_quarantine(&mut upload, source);
        release_open.send(()).unwrap();
    } else {
        release_open.send(()).unwrap();
        assert_eq!(
            acknowledge(&mut upload.controller, &mut upload.queue, Decision::Cancel),
            job
        );
        assert_eq!(
            upload
                .controller
                .app
                .operations
                .history
                .last()
                .unwrap()
                .state,
            JobState::Completed
        );
        assert!(fs::symlink_metadata(source).is_err());
    }
    assert_eq!(upload.wire.entry(destination).unwrap().data, bytes);
    upload.finish();
}

fn assert_committed_progress(upload: &mut Upload, id: u64) {
    let deadline = Instant::now() + BUDGET;
    loop {
        let delay = deadline.saturating_duration_since(Instant::now());
        let update = upload.queue.next(delay).expect("publication progress");
        let committed = matches!(&update, Update::Progress { id: job, event: crate::operations::Event::Progress { stage: Stage::Committed, .. } } if *job == id);
        upload.controller.complete_operation(update);
        if committed {
            return;
        }
    }
}

fn assert_quarantine(upload: &mut Upload, source: &Path) {
    use crate::ssh::{SftpRequest, SftpRequestIssue};
    let job = upload.controller.app.operations.history.last().unwrap();
    assert_eq!(job.state, JobState::Unknown);
    assert!(!job.can_retry());
    let entry = &job.record.as_ref().unwrap().entries[0];
    assert_eq!(entry.outcome, Outcome::OutcomeUnknown);
    assert!(entry.destination_committed);
    let recovery = entry.recovery.as_ref().and_then(Recovery::sftp).unwrap();
    assert_eq!(
        recovery.last_acknowledged,
        Some(SftpRecoveryPhase::Publication)
    );
    assert_eq!(
        recovery.receipt.issues,
        [(
            SftpRequest::InspectPublication,
            SftpRequestIssue::ObservationFailed
        )]
    );
    assert!(fs::symlink_metadata(source).is_ok());
    assert_quarantined_submission_waits(upload, source);
}

fn assert_quarantined_submission_waits(upload: &mut Upload, source: &Path) {
    let approval = upload_operation(
        &mut upload.controller,
        &upload.pool,
        source,
        "/target",
        Operation::Move,
    );
    let blocked = upload.queue.submit_sftp(approval).unwrap();
    let independent = upload
        .queue
        .submit(
            Plan::mkdir(upload.root.path().join("unrelated")),
            Options::default(),
        )
        .unwrap();
    assert_eq!(
        acknowledge(&mut upload.controller, &mut upload.queue, Decision::Cancel),
        independent
    );
    upload.queue.cancel(blocked);
    let Some(Update::Finished { id, record }) = upload.queue.next(BUDGET) else {
        panic!("quarantined submission was not cancelled")
    };
    assert_eq!(id, blocked);
    assert_eq!(record.entries[0].outcome, Outcome::Cancelled);
    assert_eq!(
        record.entries[0].detail,
        "Queued job cancelled; no mutations submitted"
    );
}

async fn timeout_signal(signal: oneshot::Receiver<()>) {
    timeout(BUDGET, signal).await.unwrap().unwrap();
}
