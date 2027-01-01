use super::*;
use crate::{ssh::test_sftp, workers::Pool};
use russh_sftp::{
    protocol::{Handle, SftpHandle, SftpString, Status, StatusCode, Version},
    server::{Handler, StatusReply},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{runtime::Handle as RuntimeHandle, sync::oneshot, time::timeout};

const BASE: &[u8] = b"/base-\xff";
const CURRENT: &[u8] = b"/base-\xff/child";
const BUDGET: Duration = Duration::from_secs(4);

#[derive(Clone, Default)]
struct Directory(Arc<Mutex<Vec<Vec<u8>>>>);

impl Handler for Directory {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported.into()
    }

    async fn init(
        &mut self,
        _: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        assert_eq!(path.as_bytes(), BASE);
        self.0.lock().unwrap().push(path.as_bytes().to_vec());
        Ok(Handle {
            id,
            handle: b"clipboard-directory".as_slice().into(),
        })
    }

    async fn readdir(
        &mut self,
        _: u32,
        _: SftpHandle,
    ) -> Result<russh_sftp::protocol::Name, Self::Error> {
        Err(StatusCode::Eof.into())
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, Self::Error> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
}

#[derive(Clone, Copy)]
enum AfterAdmission {
    Release,
    Cancel,
    Retire,
}

#[test]
fn queued_remote_relative_copy_obeys_release_cancellation_and_retirement() {
    for action in [
        AfterAdmission::Release,
        AfterAdmission::Cancel,
        AfterAdmission::Retire,
    ] {
        check_queued_copy(action);
    }
}

fn check_queued_copy(action: AfterAdmission) {
    let mut fixture = Fixture::new();
    let lease = fixture.pool.operation_lease(0).unwrap();
    let held = fixture.hold();
    let mut runtime = Runtime::default();
    fixture.submit(&mut runtime, matches!(action, AfterAdmission::Release));
    fixture.runtime.block_on(async {
        timeout(BUDGET, test_sftp::wait_for_browse_waiter(&lease))
            .await
            .unwrap();
    });
    assert_eq!(fixture.opens.load(Ordering::Relaxed), 1);
    assert!(runtime.busy());
    let mut terminal = Vec::new();
    match action {
        AfterAdmission::Release => {
            held.send(()).unwrap();
            assert!(matches!(
                complete(&mut runtime, &mut terminal),
                Ok(Completion::Message(_))
            ));
            assert_eq!(terminal, crate::clipboard::encode_osc52(b"child").unwrap());
            assert_eq!(fixture.paths.0.lock().unwrap().as_slice(), [BASE]);
        }
        AfterAdmission::Cancel | AfterAdmission::Retire => {
            if matches!(action, AfterAdmission::Cancel) {
                fixture.pool.cancel_sftp_validations();
                assert!(matches!(
                    complete(&mut runtime, &mut terminal),
                    Ok(Completion::Cancelled)
                ));
            } else {
                fixture.disconnect_peer();
                assert!(
                    matches!(complete(&mut runtime, &mut terminal), Err(error) if error.contains("SSH transport closed"))
                );
            }
            assert!(terminal.is_empty());
            assert!(fixture.paths.0.lock().unwrap().is_empty());
            assert_eq!(fixture.opens.load(Ordering::Relaxed), 1);
            held.send(()).unwrap();
        }
    }
    assert_base_and_worker(&fixture, &runtime);
    drop(lease);
    fixture.finish();
}

#[test]
fn cancellation_during_successful_directory_teardown_never_delivers_relative_copy() {
    let mut fixture = Fixture::new();
    let lease = fixture.pool.operation_lease(0).unwrap();
    let closes = fixture.control.closes();
    let (seen, release) = fixture.control.hold_close();
    let mut runtime = Runtime::default();
    fixture.submit(&mut runtime, false);
    fixture.runtime.block_on(async {
        timeout(BUDGET, seen).await.unwrap().unwrap();
        timeout(BUDGET, test_sftp::wait_for_release(&lease))
            .await
            .unwrap();
    });
    assert_eq!(fixture.paths.0.lock().unwrap().as_slice(), [BASE]);
    assert_eq!(fixture.opens.load(Ordering::Relaxed), 1);
    assert_eq!(*closes.borrow(), 0);
    let mut terminal = Vec::new();
    assert!(runtime.poll(&mut terminal).is_none());
    fixture.pool.cancel_sftp_validations();
    release.send(()).unwrap();
    assert!(matches!(
        complete(&mut runtime, &mut terminal),
        Ok(Completion::Cancelled)
    ));
    assert!(terminal.is_empty());
    assert_base_and_worker(&fixture, &runtime);
    drop(lease);
    fixture.finish();
}

fn complete(runtime: &mut Runtime, terminal: &mut Vec<u8>) -> Result<Completion, String> {
    runtime
        .shutdown(terminal, BUDGET)
        .expect("clipboard worker result")
}

fn assert_base_and_worker(fixture: &Fixture, runtime: &Runtime) {
    assert!(!runtime.busy());
    assert_eq!(
        fixture.app.panes[0]
            .sftp_relative_base()
            .unwrap()
            .as_bytes(),
        BASE
    );
}

struct Fixture {
    _root: tempfile::TempDir,
    app: crate::app::App,
    pool: Pool,
    runtime: RuntimeHandle,
    paths: Directory,
    opens: Arc<AtomicUsize>,
    control: test_sftp::ChannelControl,
    peer: russh::server::RunningSession<test_sftp::Peer<Directory>>,
}

impl Fixture {
    fn new() -> Self {
        let root = root();
        let mut app = app(root.path());
        let mut pool = Pool::new(crate::fs::IgnoreContext::isolated()).unwrap();
        let runtime = pool.operation_runtime().unwrap();
        let paths = Directory::default();
        let opens = Arc::new(AtomicUsize::new(0));
        let control = test_sftp::ChannelControl::default();
        let (session, peer) = runtime.block_on(test_sftp::connect_controlled(
            paths.clone(),
            opens.clone(),
            control.clone(),
        ));
        pool.install_ssh(0, session);
        let lease = pool.operation_lease(0).unwrap();
        app.install_sftp(
            0,
            CURRENT.into(),
            std::iter::empty(),
            lease.endpoint().unwrap(),
            lease.filesystem_identity(),
        );
        app.panes[0].set_sftp_relative_base(BASE.into());
        Self {
            _root: root,
            app,
            pool,
            runtime,
            paths,
            opens,
            control,
            peer,
        }
    }

    fn hold(&self) -> oneshot::Sender<()> {
        let lease = self.pool.operation_lease(0).unwrap();
        let (held, seen) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        self.runtime.spawn(async move {
            let _ = lease
                .with_sftp_browse(None, async |_| {
                    held.send(()).unwrap();
                    wait.await.unwrap();
                    Ok(())
                })
                .await;
        });
        self.runtime
            .block_on(async { timeout(BUDGET, seen).await.unwrap().unwrap() });
        release
    }

    fn submit(&mut self, runtime: &mut Runtime, should_copy: bool) {
        let crate::path_copy::Outcome::Copy(request) =
            completion_as(&mut self.app, "current", "relative")
        else {
            panic!("remote relative copy request");
        };
        let check = self.pool.sftp_directory_check(0);
        runtime
            .start_preparing(
                request.scope.clone(),
                move || request.prepare_checked(crate::fs::inspect_identity, check),
                move |text| {
                    assert!(
                        should_copy,
                        "a superseded validation reached the clipboard provider"
                    );
                    assert_eq!(text, "child");
                    Ok(Delivery::Terminal(crate::clipboard::encode_osc52(
                        text.as_bytes(),
                    )?))
                },
            )
            .unwrap();
    }

    fn disconnect_peer(&self) {
        self.runtime
            .block_on(test_sftp::disconnect_peer(&self.peer));
    }

    fn finish(mut self) {
        self.pool.shutdown_ssh().unwrap();
        self.runtime.block_on(self.peer).unwrap();
    }
}
