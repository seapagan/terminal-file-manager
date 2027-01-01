use super::*;

pub(super) fn check_browser_same_endpoint_snapshot(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::{OperationPath, QueueTestDriver, SftpRoute};

    let mut app = selected_raw_paths(session);
    app.dual = true;
    app.active = 1;
    let mut c = Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    );
    browser_key(&mut c, KeyCode::F(6));
    assert!(c.app.transfer.request.is_none());
    let approval = screen(&c);
    assert!(approval.contains("Server-side rename"));
    assert!(approval.contains("SHA-256 unavailable for rename"));
    browser_key(&mut c, KeyCode::Enter);
    assert!(c.app.transfer.request.is_some());
    // A listing completion after approval cannot replace the approved operands.
    c.app.panes[1].entries.clear();
    c.app.panes[1].visible.clear();

    let mut driver = QueueTestDriver::new();
    crate::browser::operations::submit_with_pool(&mut c, &mut driver.queue, pool);
    let job = &c.app.operations.history[0];
    assert_eq!(
        job.plan.approved_sftp_route().unwrap().0,
        SftpRoute::SameEndpoint
    );
    assert_eq!(job.plan.operands.len(), RAW_NAMES.len());
    for (entry, name) in job.plan.operands.iter().zip(RAW_NAMES) {
        let (_, Some(OperationPath::Sftp(target))) = job.plan.operation_paths(entry).unwrap()
        else {
            panic!("expected frozen remote target");
        };
        assert_eq!(
            target.as_bytes(),
            [b"/destination/".as_slice(), name].concat()
        );
    }
    let id = job.id;
    assert_jobs_route(&mut c, "SSH → SSH (server-side)", "/destination/item-%FF");
    driver.queue.cancel(id);
    driver.pump();
    assert_eq!(
        finished_record(&mut driver.queue, id).entries.len(),
        RAW_NAMES.len()
    );
}

pub(super) fn check_browser_edited_and_stale_approvals(
    session: &Session,
    pool: &crate::workers::Pool,
) {
    check_edited_stream(session, pool);
    check_stale_source(session, pool);
    check_plan_admission_failures(session, pool);
    check_mismatched_listing_identity(session, pool);
    check_cross_endpoint_edited_target(session, pool);
    check_edited_download(session, pool);
}

fn controller(app: App) -> Controller {
    Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    )
}

fn check_edited_stream(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::{OperationPath, QueueTestDriver, SftpRoute};

    let mut c = controller(selected_raw_paths(session));
    c.app.active = 1;
    browser_key(&mut c, KeyCode::F(5));
    replace_destination(&mut c, "/other");
    browser_key(&mut c, KeyCode::F(4));
    browser_key(&mut c, KeyCode::F(2));
    let approval = screen(&c);
    assert!(approval.contains("Client streaming (downloads and uploads file data)"));
    assert!(approval.contains("Verification: SHA-256 + metadata"));
    assert!(!approval.contains("reread"));
    browser_key(&mut c, KeyCode::Enter);
    let request = c.app.transfer.request.as_ref().unwrap();
    assert!(
        request.destination_pane.is_none(),
        "edited paths use the approved source connection"
    );

    let mut driver = QueueTestDriver::new();
    crate::browser::operations::submit_with_pool(&mut c, &mut driver.queue, pool);
    let job = &c.app.operations.history[0];
    let (route, options) = job.plan.approved_sftp_route().unwrap();
    assert_eq!(route, SftpRoute::SameEndpointStream);
    assert!(options.checksum);
    let (_, Some(OperationPath::Sftp(target))) =
        job.plan.operation_paths(&job.plan.operands[0]).unwrap()
    else {
        panic!("expected a frozen remote destination");
    };
    assert_eq!(target.as_bytes(), b"/other/item-\xff");
    let id = job.id;
    assert_jobs_route(&mut c, "SSH → SSH (client streaming)", "/other/item-%FF");
    driver.queue.cancel(id);
    driver.pump();
    assert_eq!(
        finished_record(&mut driver.queue, id).entries.len(),
        RAW_NAMES.len()
    );
}

fn check_stale_source(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::QueueTestDriver;

    let mut c = controller(selected_raw_paths(session));
    c.app.dual = true;
    c.app.active = 1;
    browser_key(&mut c, KeyCode::F(6));
    browser_key(&mut c, KeyCode::Enter);
    assert!(c.app.transfer.request.is_some());
    install(&mut c.app, session, "/elsewhere".into(), std::iter::empty()).unwrap();

    let mut driver = QueueTestDriver::new();
    crate::browser::operations::submit_with_pool(&mut c, &mut driver.queue, pool);
    assert!(c.app.operations.history.is_empty());
    assert_eq!(
        c.app.operations.last_error.as_deref(),
        Some("Source directory changed. Reopen the transfer.")
    );
    driver.pump();
    assert!(driver.queue.next(std::time::Duration::ZERO).is_none());
}

fn check_plan_admission_failures(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::{Operation, Options, Plan, SftpRoute};

    let mut app = selected_raw_paths(session);
    // A regular-file operand needs advertised copy-data even if the input form is bypassed.
    app.panes[1].entries[0].kind = crate::fs::EntryKind::File;
    let error = Plan::capture_sftp_transfer(
        &app,
        pool,
        1,
        0,
        Operation::Copy,
        SftpRoute::SameEndpoint,
        Options::default(),
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("copy-data is unconfirmed"));

    let error = Plan::capture_sftp_transfer(
        &app,
        pool,
        1,
        0,
        Operation::Move,
        SftpRoute::Relay,
        Options::default(),
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("route does not match"));

    app.panes[1].error = Some("Listing denied".into());
    let error = Plan::capture_transfer_source(&app.panes[1], Operation::Copy).unwrap_err();
    assert!(error.to_string().contains("successful SFTP listing"));
}

fn check_edited_download(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::{OperationPath, Plan};

    let local = tempfile::tempdir().unwrap();
    let mut c = controller(download_app(&selected_raw_paths(session), local.path()));
    c.app.active = 1;
    browser_key(&mut c, KeyCode::F(5));
    browser_key(&mut c, KeyCode::F(3));
    replace_destination(&mut c, "edited");
    browser_key(&mut c, KeyCode::Enter);

    let request = c.app.transfer.request.take().unwrap();
    assert!(request.destination_pane.is_none());
    let approval = Plan::approve_sftp_request(request, &c.app, pool).unwrap();
    let plan = approval.plan();
    let (_, destination) = plan.operation_paths(&plan.operands[0]).unwrap();
    assert_eq!(
        destination,
        Some(OperationPath::Local(local.path().join("edited/report.txt")))
    );
}

fn replace_destination(c: &mut Controller, text: &str) {
    for event in [
        Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)),
        Event::Paste(text.into()),
    ] {
        let geometry = ui::geometry(&c.app, Rect::new(0, 0, 170, 40));
        c.handle(event, &geometry, Default::default());
    }
}

fn assert_jobs_route(c: &mut Controller, route: &str, target: &str) {
    c.app.operations.show_history = true;
    assert!(screen(c).contains(route));
    c.app.operations.jobs_evidence = true;
    let evidence = screen(c);
    assert!(evidence.contains(route), "{evidence}");
    assert!(evidence.contains(target), "{evidence}");
}

fn screen(c: &Controller) -> String {
    let mut terminal = Terminal::new(TestBackend::new(170, 50)).unwrap();
    let theme = crate::color::Theme::new(colored_text::ColorLevel::NoColor);
    terminal
        .draw(|frame| {
            ui::render(frame, &c.app, &theme);
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect()
}

fn check_mismatched_listing_identity(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::{Operation, Options, Plan, SftpRoute};

    let mut app = selected_raw_paths(session);
    let mut identity = session.filesystem_identity();
    identity.authentication = crate::ssh::Authentication::Interactive;
    app.identify_sftp(1, session.direct_endpoint().unwrap(), identity);
    let error = Plan::capture_sftp_transfer(
        &app,
        pool,
        1,
        0,
        Operation::Move,
        SftpRoute::SameEndpoint,
        Options::default(),
    )
    .err()
    .unwrap();

    assert!(
        error
            .to_string()
            .contains("listing does not belong to this authenticated session")
    );
}

fn check_cross_endpoint_edited_target(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::{OperationPath, Plan, SftpPath};
    use crate::ssh::endpoint::Endpoint;

    let mut c = controller(selected_raw_paths(session));
    c.app.active = 1;
    browser_key(&mut c, KeyCode::F(6));
    replace_destination(&mut c, "/other");
    browser_key(&mut c, KeyCode::Enter);
    let mut request = c.app.transfer.request.take().unwrap();
    assert!(request.destination_pane.is_none());
    request.destination = OperationPath::Sftp(
        SftpPath::new(
            Endpoint::parse("preview@other").unwrap(),
            session.filesystem_identity(),
            b"/other",
        )
        .unwrap(),
    );

    let error = Plan::approve_sftp_request(request, &c.app, pool)
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("Destination SSH endpoint changed")
    );
}
