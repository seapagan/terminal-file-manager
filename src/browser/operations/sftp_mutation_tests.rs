use super::{
    tests::{acknowledge, fixture, key},
    *,
};
use crate::operations::{Decision, JobState, Operation};
use crossterm::event::{Event as InputEvent, KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use russh_sftp::{
    protocol::{Attrs, FileAttributes, SftpString, Status, StatusCode},
    server::{Handler, StatusReply},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

mod recovery;
pub(super) use recovery::screen;
mod trash;

const FILE: &[u8] = b"/remote/item";

#[derive(Clone, Default)]
struct DeletionPeer {
    removed: Arc<AtomicBool>,
    owner: Arc<AtomicU32>,
    withhold_remove: Option<Arc<tokio::sync::Notify>>,
}

impl DeletionPeer {
    fn attributes(&self) -> FileAttributes {
        FileAttributes {
            permissions: Some(0o100640),
            size: Some(5),
            uid: Some(self.owner.load(Ordering::Relaxed)),
            gid: Some(50),
            atime: Some(9),
            mtime: Some(10),
            ..Default::default()
        }
    }
}

impl Handler for DeletionPeer {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected SFTP request in deletion review");
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let attrs = match path.as_bytes() {
            b"/" | b"/remote" => FileAttributes {
                permissions: Some(0o40755),
                ..Default::default()
            },
            FILE if !self.removed.load(Ordering::Relaxed) => self.attributes(),
            FILE => return Err(StatusCode::NoSuchFile.into()),
            _ => panic!("unexpected lookup of {path:?}"),
        };
        Ok(Attrs { id, attrs })
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        assert_eq!(path.as_bytes(), FILE);
        assert!(!self.removed.swap(true, Ordering::Relaxed));
        if let Some(reached) = &self.withhold_remove {
            reached.notify_one();
            return std::future::pending().await;
        }
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
}

#[tokio::test]
async fn remote_delete_recounts_changed_ownership_before_explicit_confirmation() {
    use crate::ssh::test_sftp::connect_at;

    let peer = DeletionPeer::default();
    let (session, ssh) = connect_at(peer.clone(), "fixture@host").await;
    tokio::time::timeout(Duration::from_secs(20), async {
        tokio::task::spawn_blocking(move || review_deletion(session, peer))
            .await
            .unwrap();
        ssh.await.unwrap();
    })
    .await
    .expect("remote deletion fixture did not finish");
}

fn review_deletion(session: crate::ssh::Session, peer: DeletionPeer) {
    let (_root, mut c, mut queue, _) = fixture();
    c.app.install_sftp(
        1,
        "/remote".into(),
        std::iter::empty(),
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
    );
    install_operand(&mut c, &peer);
    c.app.active = 1;
    let mut pool = Pool::new(Default::default()).unwrap();
    pool.install_ssh(1, session);
    check_queued_remote_creation(&pool.operation_lease(1).unwrap(), &pool);

    open_delete(&mut c);
    complete_preview(&mut c, &mut queue, &pool);
    assert_lost_listing_invalidates_preview(&mut c);
    open_delete(&mut c);
    let previous = complete_preview(&mut c, &mut queue, &pool);
    check_delete_retry(&pool, operation_dialog(&c).plan.clone());
    assert!(c.app.operations.history.is_empty());
    assert!(!peer.removed.load(Ordering::Relaxed));

    peer.owner.store(41, Ordering::Relaxed);
    install_operand(&mut c, &peer);
    key(&mut c, KeyCode::Char('D'));
    assert!(c.app.operations.history.is_empty());
    assert!(operation_dialog(&c).plan.preview.is_none());
    let current = complete_preview(&mut c, &mut queue, &pool);
    assert_ne!(current, previous);

    confirm_deletion(&mut c, &mut queue, &pool, &peer);
    pool.shutdown_ssh().unwrap();
}

fn open_delete(c: &mut Controller) {
    c.handle(
        InputEvent::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::SHIFT)),
        &crate::ui::geometry(&c.app, Rect::new(0, 0, 120, 32)),
        Duration::ZERO,
    );
}

fn assert_lost_listing_invalidates_preview(c: &mut Controller) {
    c.app.panes[1].listing = true;
    key(c, KeyCode::Char('D'));
    let dialog = operation_dialog(c);
    assert!(!dialog.ready);
    assert!(dialog.preview_id.is_none());
    assert!(dialog.plan.preview.is_none());
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap()
            .contains("current authenticated SFTP listing")
    );
    assert!(
        c.app
            .operations
            .outbox
            .iter()
            .all(|intent| matches!(intent, Intent::Cancel(_)))
    );
    c.app.panes[1].listing = false;
    key(c, KeyCode::Esc);
}

fn check_delete_retry(pool: &Pool, plan: Plan) {
    let (_root, mut c, mut preview_queue, _) = fixture();
    let mut driver = crate::operations::QueueTestDriver::new();
    c.app
        .operations
        .outbox
        .push(Intent::Submit(plan, Options::default()));
    super::submit_with_pool(&mut c, &mut driver.queue, pool);
    let id = c.app.operations.history[0].id;
    driver.queue.cancel(id);
    driver.pump();
    assert_eq!(acknowledge(&mut c, &mut driver.queue, Decision::Skip), id);
    assert!(c.app.operations.history[0].can_retry());

    c.app.operations.show_history = true;
    key(&mut c, KeyCode::Char('r'));
    super::submit_with_pool(&mut c, &mut preview_queue, pool);
    let dialog = operation_dialog(&c);
    assert!(!dialog.ready);
    assert!(dialog.plan.preview.is_none());
    assert_eq!(dialog.retry_of, Some(id));
    complete_preview(&mut c, &mut preview_queue, pool);
    key(&mut c, KeyCode::Enter);
    assert!(c.app.operations.dialog.is_none());
    assert_eq!(c.app.operations.history.len(), 1);
}

fn confirm_deletion(c: &mut Controller, queue: &mut Queue, pool: &Pool, peer: &DeletionPeer) {
    key(c, KeyCode::Char('d'));
    assert!(c.app.operations.outbox.is_empty());
    assert!(!peer.removed.load(Ordering::Relaxed));
    submit_confirmed_delete(c, queue, pool);
    let job = &c.app.operations.history[0];
    assert_eq!(
        job.plan.approved_sftp_route().unwrap().0,
        crate::operations::SftpRoute::Standalone
    );
    let id = job.id;
    assert_eq!(acknowledge(c, queue, Decision::Skip), id);
    assert!(peer.removed.load(Ordering::Relaxed));
    assert_eq!(c.app.operations.history[0].state, JobState::Completed);
    c.app.operations.show_history = true;
    let screen = recovery::screen(c, 120);
    assert!(screen.contains("1 entry permanently deleted"), "{screen}");
}

fn submit_confirmed_delete(c: &mut Controller, queue: &mut Queue, pool: &Pool) {
    key(c, KeyCode::Char('D'));
    super::submit_with_pool(c, queue, pool);
}

fn complete_preview(c: &mut Controller, queue: &mut Queue, pool: &Pool) -> u64 {
    super::submit_with_pool(c, queue, pool);
    let id = operation_dialog(c)
        .preview_id
        .expect("SFTP preview accepted");
    assert_eq!(acknowledge(c, queue, Decision::Skip), id);
    let dialog = operation_dialog(c);
    assert!(dialog.ready, "{:?}", dialog.error);
    let preview = dialog.plan.preview.as_ref().unwrap();
    assert_eq!(
        (preview.files, preview.directories, preview.bytes),
        (1, 0, 5)
    );
    id
}

fn install_operand(c: &mut Controller, peer: &DeletionPeer) {
    let pane = &mut c.app.panes[1];
    pane.entries = vec![crate::fs::Entry::from_sftp_metadata(
        FILE.into(),
        "item".into(),
        peer.attributes(),
        0,
    )];
    pane.visible = vec![0];
    pane.select_all();
}

fn operation_dialog(c: &Controller) -> &crate::operations::OperationDialog {
    let Some(Dialog::Operation(dialog)) = &c.app.operations.dialog else {
        panic!("expected delete preview dialog")
    };
    dialog
}

#[test]
fn disconnected_remote_preview_surfaces_an_error_and_cannot_be_confirmed() {
    let (_root, mut c, mut queue, _) = fixture();
    c.app.install_sftp(
        1,
        "/remote".into(),
        std::iter::empty(),
        crate::ssh::endpoint::Endpoint::parse("fixture@offline").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
    );
    install_operand(&mut c, &DeletionPeer::default());
    c.app.active = 1;
    let geometry = crate::ui::geometry(&c.app, Rect::new(0, 0, 120, 30));
    c.dispatch(crate::input::Action::Delete, &geometry);
    let pool = Pool::new(Default::default()).unwrap();
    super::submit_with_pool(&mut c, &mut queue, &pool);

    let dialog = operation_dialog(&c);
    assert!(!dialog.ready);
    assert!(dialog.preview_id.is_none());
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap()
            .contains("approved authenticated SSH endpoint")
    );
    key(&mut c, KeyCode::Char('D'));
    assert!(c.app.operations.outbox.is_empty());
    let unreviewed = operation_dialog(&c).plan.clone();
    c.app
        .operations
        .outbox
        .push(Intent::Submit(unreviewed, Options::default()));
    super::submit_with_pool(&mut c, &mut queue, &pool);
    assert!(
        c.app
            .operations
            .last_error
            .as_deref()
            .unwrap()
            .contains("confirm an SSH deletion preview")
    );
    assert_disconnected_creation(&mut c, &mut queue, &pool, &geometry);
    assert!(c.app.operations.history.is_empty());
    assert!(queue.next(Duration::ZERO).is_none());
}

fn assert_disconnected_creation(
    c: &mut Controller,
    queue: &mut Queue,
    pool: &Pool,
    geometry: &crate::ui::Geometry,
) {
    key(c, KeyCode::Esc);
    c.dispatch(crate::input::Action::CreateFile, geometry);
    c.handle(
        InputEvent::Paste("new-file".into()),
        geometry,
        Duration::ZERO,
    );
    key(c, KeyCode::Enter);
    assert!(matches!(
        c.app.operations.outbox.as_slice(),
        [Intent::Submit(..)]
    ));
    super::submit_with_pool(c, queue, pool);
    assert!(
        c.app
            .operations
            .last_error
            .as_deref()
            .unwrap()
            .contains("approved authenticated SSH endpoint")
    );
    c.app.operations.show_history = true;
    c.app.operations.jobs_evidence = true;
    let screen = recovery::screen(c, 160);
    assert!(screen.contains("Latest request not started"), "{screen}");
    assert!(
        screen.contains("approved authenticated SSH endpoint"),
        "{screen}"
    );
}

fn check_queued_remote_creation(session: &crate::ssh::Session, pool: &Pool) {
    let (_root, mut c, _queue, _) = fixture();
    c.app.install_sftp(
        1,
        "/remote".into(),
        std::iter::empty(),
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
    );
    c.app.active = 1;
    key(&mut c, KeyCode::F(7));
    let geometry = crate::ui::geometry(&c.app, Rect::new(0, 0, 120, 30));
    c.handle(
        InputEvent::Paste("server:name".into()),
        &geometry,
        Duration::ZERO,
    );
    key(&mut c, KeyCode::Enter);

    let mut driver = crate::operations::QueueTestDriver::new();
    super::submit_with_pool(&mut c, &mut driver.queue, pool);
    let job = &c.app.operations.history[0];
    assert_eq!(job.plan.operation, Operation::Mkdir);
    assert_eq!(
        job.plan.approved_sftp_route().unwrap().0,
        crate::operations::SftpRoute::Standalone
    );
    assert!(job.plan.destination.is_none());
    let id = job.id;
    assert_creation_jobs_label(&mut c);

    driver.queue.cancel(id);
    driver.pump();
    assert_eq!(acknowledge(&mut c, &mut driver.queue, Decision::Skip), id);
    assert_eq!(c.app.operations.history[0].state, JobState::Cancelled);
}

fn assert_creation_jobs_label(c: &mut Controller) {
    c.app.operations.show_history = true;
    for evidence in [false, true] {
        c.app.operations.jobs_evidence = evidence;
        let screen = recovery::screen(c, 160);
        assert!(screen.contains("SSH (remote mutation)"), "{screen}");
        assert!(screen.contains("sftp://fixture@host:22/remote"), "{screen}");
        assert!(screen.contains("server:name"), "{screen}");
    }
}
