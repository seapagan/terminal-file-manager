use crate::{app::App, settings::Configuration, ssh::Session, startup::Startup};
use russh_sftp::{
    client::fs::{DirEntry, ReadDir},
    protocol::SftpString,
};

/// Open the browser on the current local directory and a live SFTP pane.
///
/// # Errors
/// Reports local startup, terminal, or configuration errors.
pub fn run_sftp_preview(
    session: Session,
    path: SftpString,
    entries: ReadDir,
) -> Result<(), String> {
    let mut config = Configuration::open()?;
    let settings = config.preferences();
    // An explicit local path bypasses navigation-session restoration.
    let local = Startup {
        paths: vec![".".into()],
        two_panes: true,
        ..Default::default()
    };
    let mut app = local.prepare(&settings)?;
    super::require_terminal()?;
    install(&mut app, &session, path, entries)?;
    super::browse(app, settings, &mut config, Some(session))
}

fn install(
    app: &mut App,
    session: &Session,
    path: SftpString,
    entries: impl Iterator<Item = DirEntry>,
) -> Result<(), String> {
    let endpoint = session
        .direct_endpoint()
        .ok_or("SSH preview requires a direct connection")?;
    app.install_sftp(1, path, entries, endpoint, session.filesystem_identity());
    Ok(())
}

#[cfg(test)]
mod tests {
    mod same_endpoint;
    use super::*;
    use crate::{
        input::{Action, Bindings, Controller},
        settings::Settings,
        ui,
    };
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    use russh::{
        keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
        server,
    };
    use std::sync::Arc;
    use tokio::net::TcpListener;

    struct PasswordPeer;

    impl server::Handler for PasswordPeer {
        type Error = russh::Error;

        async fn auth_password(
            &mut self,
            user: &str,
            password: &str,
        ) -> Result<server::Auth, Self::Error> {
            assert_eq!((user, password), ("preview", "fixture"));
            Ok(server::Auth::Accept)
        }
    }

    #[tokio::test]
    async fn preview_preserves_the_authenticated_endpoint_for_browser_actions() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[14; 32]));
        let public = key.public_key().clone();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let config = Arc::new(server::Config {
                keys: vec![key],
                ..Default::default()
            });
            server::run_stream(config, stream, PasswordPeer)
                .await
                .unwrap()
                .await
                .unwrap();
        });
        let session = Session::connect(
            "127.0.0.1",
            port,
            "preview",
            public,
            crate::ssh::Credentials::Password("fixture"),
        )
        .await
        .unwrap();
        check_preview(&session, port);
        tokio::task::spawn_blocking(move || check_approved_transfer(session))
            .await
            .unwrap();
        peer.await.unwrap();
    }

    const RAW_NAMES: [&[u8]; 2] = [b"item-\xff", b"item-\xfe"];

    fn selected_raw_paths(session: &Session) -> App {
        use crate::fs::Entry;
        use russh_sftp::protocol::FileAttributes;

        let mut app = App::new("/local".into());
        install(&mut app, session, "/source".into(), std::iter::empty()).unwrap();
        app.install_sftp(
            0,
            "/destination".into(),
            std::iter::empty(),
            session.direct_endpoint().unwrap(),
            session.filesystem_identity(),
        );
        app.panes[1].entries = RAW_NAMES
            .into_iter()
            .enumerate()
            .map(|(order, name)| {
                let path = [b"/source/".as_slice(), name].concat();
                Entry::from_sftp_metadata(
                    path.into(),
                    name.into(),
                    FileAttributes::default(),
                    order,
                )
            })
            .collect();
        app.panes[1].visible = vec![0, 1];
        app.panes[1].select_all();
        assert_eq!(app.panes[1].entries[0].name, app.panes[1].entries[1].name);
        app
    }

    fn check_approved_transfer(session: Session) {
        use crate::{operations::Queue, workers::Pool};

        let mut app = selected_raw_paths(&session);
        let slots = session.usable_session_slots();
        let mut pool = Pool::new(Default::default()).unwrap();
        pool.install_ssh(1, session);
        let owner = pool.operation_lease(1).unwrap();
        check_browser_upload(&app, &pool);
        check_browser_download(&app, &pool);
        pool.install_connection(0, owner.clone());
        same_endpoint::check_browser_same_endpoint_snapshot(&owner, &pool);
        same_endpoint::check_browser_edited_and_stale_approvals(&owner, &pool);
        let plan = approve_transfer(&app, &pool).unwrap();
        let cancelled = approve_transfer(&app, &pool).unwrap();
        assert!(plan.plan().approved_sftp_route().unwrap().1.checksum);
        assert_eq!(owner.usable_session_slots(), slots);

        app.panes[1].listing = true;
        assert!(approve_transfer(&app, &pool).is_err());
        let lease = Arc::downgrade(&owner);
        drop(owner);
        app.leave_sftp(0);
        app.leave_sftp(1);
        pool.release_ssh(0);
        pool.release_ssh(1);
        assert!(
            lease.upgrade().is_some(),
            "approval keeps the original transport alive"
        );

        check_queued_cancellation(cancelled);
        let mut queue = Queue::new().unwrap();
        let id = queue.submit_sftp(plan).unwrap();
        check_transfer_record(&finished_record(&mut queue, id));
        assert!(
            lease.upgrade().is_none(),
            "terminal record releases connection ownership"
        );
        pool.shutdown_ssh().unwrap();
    }

    fn check_browser_upload(ssh_app: &App, pool: &crate::workers::Pool) {
        use crate::{
            fs,
            operations::{OperationPath, QueueTestDriver, SftpRoute, Update},
        };

        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("upload"), b"source").unwrap();
        let snapshot =
            fs::list(root.path(), &fs::IgnoreContext::isolated(), &false.into()).unwrap();
        let mut app = App::new(root.path().into());
        app.complete_listing(0, 1, Ok(snapshot));
        app.panes[0].move_cursor(1, 20);
        let (endpoint, identity, raw) = ssh_app.panes[1].sftp_operation_location().unwrap();
        app.install_sftp(
            1,
            raw.into(),
            std::iter::empty(),
            endpoint.clone(),
            identity.clone(),
        );
        let mut c = Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Settings::default(),
        );
        request_upload(&mut c);
        let mut driver = QueueTestDriver::new();
        super::super::operations::submit_with_pool(&mut c, &mut driver.queue, pool);
        let job = &c.app.operations.history[0];
        assert_eq!(job.plan.approved_sftp_route().unwrap().0, SftpRoute::Upload);
        let (_, target) = job.plan.operation_paths(&job.plan.operands[0]).unwrap();
        let Some(OperationPath::Sftp(target)) = target else {
            panic!("expected SSH target")
        };
        assert_eq!(target.as_bytes(), b"/source/edited/upload");

        let id = job.id;
        driver.queue.cancel(id);
        driver.pump();
        let record = finished_record(&mut driver.queue, id);
        let generation = c.app.panes[1].generation;
        let refresh = c.complete_operation(Update::Finished { id, record });
        assert_eq!(refresh.len(), 1);
        assert_eq!(refresh[0].pane, 1);
        assert_eq!(refresh[0].generation, generation + 1);
    }

    fn check_browser_download(ssh_app: &App, pool: &crate::workers::Pool) {
        use crate::operations::{OperationPath, QueueTestDriver, SftpRoute, Update};

        let root = tempfile::tempdir().unwrap();
        let mut app = download_app(ssh_app, root.path());
        app.dual = true;
        app.active = 1;
        let mut c = Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Settings::default(),
        );
        browser_key(&mut c, KeyCode::F(5));
        let mut driver = QueueTestDriver::new();
        super::super::operations::submit_with_pool(&mut c, &mut driver.queue, pool);
        let job = &c.app.operations.history[0];
        assert_eq!(
            job.plan.approved_sftp_route().unwrap().0,
            SftpRoute::Download
        );
        let (OperationPath::Sftp(source), Some(OperationPath::Local(target))) =
            job.plan.operation_paths(&job.plan.operands[0]).unwrap()
        else {
            panic!("expected an SSH source and a native destination");
        };
        assert_eq!(source.as_bytes(), b"/source/report.txt");
        assert_eq!(target, root.path().join("report.txt"));

        let id = job.id;
        driver.queue.cancel(id);
        driver.pump();
        let record = finished_record(&mut driver.queue, id);
        let refresh = c.complete_operation(Update::Finished { id, record });
        assert_eq!(
            refresh
                .iter()
                .map(|request| request.pane)
                .collect::<Vec<_>>(),
            [0]
        );
        assert!(!target.exists());
        check_download_retry(&mut c, &mut driver, pool, id);
    }

    fn check_download_retry(
        c: &mut Controller,
        driver: &mut crate::operations::QueueTestDriver,
        pool: &crate::workers::Pool,
        previous: u64,
    ) {
        let offline = crate::workers::Pool::new(Default::default()).unwrap();
        browser_key(c, KeyCode::F(9));
        browser_key(c, KeyCode::Char('r'));
        super::super::operations::submit_with_pool(c, &mut driver.queue, &offline);
        assert_eq!(c.app.operations.history.len(), 1);
        assert_eq!(
            c.app.operations.last_error.as_deref(),
            Some("Connect to the approved authenticated SSH endpoint")
        );

        browser_key(c, KeyCode::Char('r'));
        super::super::operations::submit_with_pool(c, &mut driver.queue, pool);
        let jobs = &c.app.operations.history;
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[1].retry_of, Some(previous));
        assert_eq!(
            jobs[1]
                .plan
                .operation_paths(&jobs[1].plan.operands[0])
                .unwrap(),
            jobs[0]
                .plan
                .operation_paths(&jobs[0].plan.operands[0])
                .unwrap()
        );
        let id = jobs[1].id;
        driver.queue.cancel(id);
        driver.pump();
        assert_eq!(
            finished_record(&mut driver.queue, id).entries[0].outcome,
            crate::operations::Outcome::Cancelled
        );
    }

    fn browser_key(c: &mut Controller, code: KeyCode) {
        let geometry = ui::geometry(&c.app, Rect::new(0, 0, 120, 30));
        c.handle(
            Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            &geometry,
            Default::default(),
        );
    }

    fn download_app(ssh_app: &App, local: &std::path::Path) -> App {
        let mut app = App::new(local.into());
        let snapshot =
            crate::fs::list(local, &crate::fs::IgnoreContext::isolated(), &false.into()).unwrap();
        app.complete_listing(0, 1, Ok(snapshot));
        let (endpoint, identity, raw) = ssh_app.panes[1].sftp_operation_location().unwrap();
        app.install_sftp(
            1,
            raw.into(),
            std::iter::empty(),
            endpoint.clone(),
            identity.clone(),
        );
        app.panes[1].entries = vec![crate::fs::Entry::from_sftp_metadata(
            "/source/report.txt".into(),
            "report.txt".into(),
            russh_sftp::protocol::FileAttributes {
                permissions: Some(0o100644),
                ..Default::default()
            },
            0,
        )];
        app.panes[1].visible = vec![0];
        app.panes[1].select_all();
        app
    }

    fn request_upload(c: &mut Controller) {
        let terminal = Rect::new(0, 0, 120, 30);
        let key = |code, modifiers| Event::Key(KeyEvent::new(code, modifiers));
        for event in [
            key(KeyCode::F(5), KeyModifiers::NONE),
            key(KeyCode::F(3), KeyModifiers::NONE),
            key(KeyCode::Char('a'), KeyModifiers::CONTROL),
            Event::Paste("/source/edited".into()),
            key(KeyCode::Enter, KeyModifiers::NONE),
        ] {
            let geometry = ui::geometry(&c.app, terminal);
            c.handle(event, &geometry, Default::default());
        }
    }

    fn check_queued_cancellation(approval: crate::operations::SftpApproval) {
        use crate::operations::{Outcome, QueueTestDriver};

        let mut driver = QueueTestDriver::new();
        let id = driver.queue.submit_sftp(approval).unwrap();
        driver.queue.cancel(id);
        driver.pump();
        let record = finished_record(&mut driver.queue, id);
        assert_eq!(record.entries.len(), RAW_NAMES.len());
        assert!(
            record
                .entries
                .iter()
                .all(|entry| entry.outcome == Outcome::Cancelled)
        );
    }

    fn approve_transfer(
        app: &App,
        pool: &crate::workers::Pool,
    ) -> std::io::Result<crate::operations::SftpApproval> {
        use crate::operations::{Operation, Options, Plan, SftpRoute};
        Plan::capture_sftp_transfer(
            app,
            pool,
            1,
            0,
            Operation::Move,
            SftpRoute::SameEndpointStream,
            Options { checksum: true },
        )
    }

    fn finished_record(
        queue: &mut crate::operations::Queue,
        expected: u64,
    ) -> crate::operations::Record {
        use crate::operations::Update;
        loop {
            if let Update::Finished { id, record } = queue
                .next(std::time::Duration::from_secs(5))
                .expect("transfer completion")
            {
                assert_eq!(id, expected);
                return record;
            }
        }
    }

    fn check_transfer_record(record: &crate::operations::Record) {
        use crate::operations::{OperationPath, Outcome};

        let remote = |path: &OperationPath| match path {
            OperationPath::Sftp(path) => path.as_bytes().to_vec(),
            OperationPath::Local(_) => panic!("expected a protocol path"),
        };
        assert_eq!(record.entries.len(), RAW_NAMES.len());
        for (entry, name) in record.entries.iter().zip(RAW_NAMES) {
            assert_eq!(entry.outcome, Outcome::Failed);
            assert_eq!(
                remote(&entry.source),
                [b"/source/".as_slice(), name].concat()
            );
            assert_eq!(
                remote(entry.destination.as_ref().unwrap()),
                [b"/destination/".as_slice(), name].concat()
            );
        }
    }

    fn check_preview(session: &Session, port: u16) {
        let mut app = App::new("/local".into());
        install(
            &mut app,
            session,
            "/preview folder".into(),
            std::iter::empty(),
        )
        .unwrap();
        app.install_sftp(
            0,
            "/other".into(),
            std::iter::empty(),
            session.direct_endpoint().unwrap(),
            session.filesystem_identity(),
        );
        assert!(app.panes[1].shares_sftp_context(&app.panes[0]));
        app.active = 1;
        let mut c = Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Settings::default(),
        );
        let geometry = ui::geometry(&c.app, Rect::new(0, 0, 112, 30));
        for character in ['y', 'c', 'u'] {
            c.handle(
                Event::Key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE)),
                &geometry,
                Default::default(),
            );
        }
        assert_eq!(
            c.path_copy_request.take().unwrap().prepare().unwrap(),
            format!("sftp://preview@127.0.0.1:{port}/preview%20folder")
        );
        c.dispatch(Action::ConnectSsh, &geometry);
        let dialog = c.app.ssh_dialog.take().unwrap();
        let endpoint = format!("preview@127.0.0.1:{port}");
        assert_eq!(dialog.connected.unwrap().to_string(), endpoint);
        verify_host_metadata(&mut c, &geometry, &endpoint);
    }

    fn verify_host_metadata(c: &mut Controller, geometry: &ui::Geometry, endpoint: &str) {
        c.dispatch(Action::Metadata, geometry);
        let mut terminal = Terminal::new(TestBackend::new(112, 30)).unwrap();
        let theme = crate::color::Theme::new(colored_text::ColorLevel::NoColor);
        terminal
            .draw(|frame| {
                ui::render(frame, &c.app, &theme);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let rendered: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
        assert!(rendered.contains("SSH host"));
        assert!(rendered.contains(endpoint));
    }
}
