use super::*;

mod presentation;
mod remediation;

fn transfer_controller(root: &std::path::Path) -> Controller {
    std::fs::write(root.join("local-file"), b"source").unwrap();
    let mut app = local_app(root);
    app.install_remote_rows(
        1,
        REMOTE_PATH.into(),
        vec![entry(
            b"raw-\xff",
            FileAttributes {
                permissions: Some(0o100644),
                ..Default::default()
            },
            0,
        )],
    );
    app.identify_sftp(
        1,
        crate::ssh::endpoint::Endpoint::parse("user@fixture").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
    );
    app.panes[1].move_cursor(1, 20);
    Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    )
}

fn transfer_key(controller: &mut Controller, code: crossterm::event::KeyCode) {
    use crossterm::event::{Event, KeyEvent, KeyModifiers};
    transfer_event(
        controller,
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
    );
}

fn transfer_event(controller: &mut Controller, event: crossterm::event::Event) {
    let geometry = ui::geometry(&controller.app, Rect::new(0, 0, 167, 28));
    controller.handle(event, &geometry, Default::default());
}

#[test]
fn single_pane_transfer_defaults_to_its_source_and_can_select_ssh_or_local() {
    use crate::operations::{Dialog, Operation, OperationPath};
    use crossterm::event::KeyCode;

    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    transfer_key(&mut controller, KeyCode::F(5));
    let Some(Dialog::Operation(dialog)) = &controller.app.operations.dialog else {
        panic!("expected transfer form");
    };
    assert_eq!(dialog.native_target, root.path());
    transfer_key(&mut controller, KeyCode::F(3));
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    let OperationPath::Sftp(path) = request.destination else {
        panic!("expected SSH destination");
    };
    assert_eq!(path.as_bytes(), REMOTE_PATH);
    assert_eq!(request.plan.operation, Operation::Copy);

    controller.app.active = 1;
    transfer_key(&mut controller, KeyCode::F(6));
    assert!(
        controller
            .app
            .transfer
            .form
            .as_ref()
            .unwrap()
            .target()
            .is_remote()
    );
    let area = Rect::new(0, 0, 167, 28);
    let geometry = ui::geometry(&controller.app, area);
    assert!(geometry.operation_enabled(KeyCode::Enter));
    assert!(geometry.operation_enabled(KeyCode::F(3)));
    transfer_key(&mut controller, KeyCode::F(3));
    assert!(ui::geometry(&controller.app, area).operation_enabled(KeyCode::Enter));
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.destination.as_local(), Some(root.path()));
    assert_eq!(request.plan.operation, Operation::Move);
}

#[test]
fn visible_dual_panes_use_the_opposite_backend_without_destination_selection() {
    use crate::operations::Operation;
    use crossterm::event::KeyCode;

    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    controller.app.dual = true;
    transfer_key(&mut controller, KeyCode::F(5));
    let upload = controller.app.transfer.request.take().unwrap();
    assert_eq!((upload.source, upload.destination_pane), (0, Some(1)));
    assert!(controller.app.operations.dialog.is_none());

    controller.app.active = 1;
    transfer_key(&mut controller, KeyCode::F(6));
    let download = controller.app.transfer.request.take().unwrap();
    assert_eq!((download.source, download.destination_pane), (1, Some(0)));
    assert_eq!(download.plan.operation, Operation::Move);
    assert!(controller.app.operations.dialog.is_none());
}

fn replace_destination(controller: &mut Controller, path: &str) {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    transfer_event(
        controller,
        Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)),
    );
    transfer_event(controller, Event::Paste(path.into()));
}

#[test]
fn editing_ssh_destination_preserves_endpoint_checksum_and_incoming_name() {
    use crate::operations::OperationPath;
    use crossterm::event::{Event, KeyCode};

    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::F(3));
    replace_destination(&mut controller, "");
    transfer_key(&mut controller, KeyCode::Enter);
    assert!(
        controller
            .app
            .status
            .to_string()
            .contains("Enter a destination path")
    );
    assert!(controller.app.transfer.request.is_none());

    replace_destination(&mut controller, "child $dir");
    transfer_key(&mut controller, KeyCode::F(2));
    transfer_key(&mut controller, KeyCode::Tab);
    transfer_event(&mut controller, Event::Paste("new-name".into()));
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    let OperationPath::Sftp(path) = request.destination else {
        panic!("edited text must remain on SSH");
    };
    let expected = [REMOTE_PATH, b"/child $dir"].concat();
    assert_eq!(path.as_bytes(), expected);
    assert_eq!(
        OperationPath::Sftp(path).to_string(),
        "sftp://user@fixture:22/remote-%FF/child%20%24dir"
    );
    assert_eq!(request.destination_pane, None);
    assert!(request.options.checksum);
    assert_eq!(request.plan.incoming_name.unwrap(), "new-name");
    assert!(controller.app.transfer.form.is_none());
}

#[test]
fn transfer_scope_change_requires_a_second_approval_and_clears_single_item_name() {
    use crate::operations::Dialog;
    use crossterm::event::{Event, KeyCode};

    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("extra"), b"extra").unwrap();
    let mut controller = transfer_controller(root.path());
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::F(3));
    transfer_key(&mut controller, KeyCode::Tab);
    transfer_event(&mut controller, Event::Paste("single-name".into()));
    controller.app.panes[0].select_all();
    transfer_key(&mut controller, KeyCode::Enter);
    let Some(Dialog::Operation(dialog)) = &controller.app.operations.dialog else {
        panic!("changed selection must remain open for review");
    };
    assert_eq!(dialog.plan.operands.len(), 2);
    assert!(dialog.incoming.is_empty());
    assert_eq!(dialog.field, 0);
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap()
            .contains("Selection changed")
    );
    assert!(controller.app.transfer.request.is_none());

    transfer_key(&mut controller, KeyCode::Enter);
    assert!(
        controller
            .app
            .transfer
            .request
            .take()
            .unwrap()
            .plan
            .incoming_name
            .is_none()
    );
}

#[test]
fn offline_opposite_pane_cannot_be_selected_and_escape_discards_the_form() {
    use crate::operations::{Dialog, Intent};
    use crossterm::event::KeyCode;

    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    controller.app.panes[1].listing = true;
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::F(3));
    let Some(Dialog::Operation(dialog)) = &controller.app.operations.dialog else {
        panic!("expected local transfer form");
    };
    assert_eq!(dialog.native_target, root.path());
    transfer_key(&mut controller, KeyCode::Esc);
    assert!(controller.app.transfer.form.is_none());
    assert!(controller.app.operations.outbox.is_empty());

    transfer_key(&mut controller, KeyCode::F(5));
    replace_destination(&mut controller, "local-child");
    transfer_key(&mut controller, KeyCode::Enter);
    assert!(controller.app.transfer.request.is_none());
    assert!(matches!(
        controller.app.operations.outbox.as_slice(),
        [Intent::Submit(plan, _)] if plan.destination == Some(root.path().join("local-child"))
    ));
}

#[test]
fn editing_an_ssh_destination_requires_its_original_listing() {
    use crate::operations::Dialog;
    use crossterm::event::KeyCode;

    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::F(3));
    replace_destination(&mut controller, "child");
    controller.app.panes[1].remote.as_mut().unwrap().path = "/new-location".into();
    transfer_key(&mut controller, KeyCode::Enter);
    assert!(controller.app.transfer.request.is_none());
    let Some(Dialog::Operation(dialog)) = &controller.app.operations.dialog else {
        panic!("stale destination must keep the form open");
    };
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap()
            .contains("SSH destination changed")
    );
}

#[test]
fn different_ssh_endpoints_require_explicit_relay_approval_even_with_shift() {
    use crate::operations::SftpRoute;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    let (_, identity, _) = controller.app.panes[1].sftp_operation_location().unwrap();
    let (endpoint, identity) = (
        crate::ssh::endpoint::Endpoint::parse("user@other").unwrap(),
        identity.clone(),
    );
    controller
        .app
        .install_sftp(0, "/other".into(), std::iter::empty(), endpoint, identity);
    controller.app.active = 1;
    controller.app.dual = true;
    transfer_event(
        &mut controller,
        Event::Key(KeyEvent::new(KeyCode::F(6), KeyModifiers::SHIFT)),
    );
    assert!(controller.app.transfer.request.is_none());
    assert!(controller.app.operations.dialog.is_some());
    transfer_key(&mut controller, KeyCode::Esc);
    assert!(controller.app.transfer.request.is_none());
    transfer_key(&mut controller, KeyCode::F(6));
    transfer_key(&mut controller, KeyCode::Enter);
    let relay = controller.app.transfer.request.take().unwrap();
    assert_eq!(relay.route, SftpRoute::Relay);
    assert_eq!(relay.destination_pane, Some(0));

    controller.app.dual = false;
    transfer_key(&mut controller, KeyCode::F(6));
    transfer_key(&mut controller, KeyCode::F(3));
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.destination.as_local(), Some(root.path()));
    assert_eq!(request.destination_pane, None);
}

fn same_endpoint_controller(root: &std::path::Path) -> Controller {
    let mut controller = transfer_controller(root);
    let (endpoint, identity, _) = controller.app.panes[1].sftp_operation_location().unwrap();
    controller.app.install_sftp(
        0,
        "/destination".into(),
        std::iter::empty(),
        endpoint.clone(),
        identity.clone(),
    );
    controller.app.active = 1;
    controller.app.dual = true;
    controller
}

#[test]
fn shift_copy_still_requires_explicit_client_stream_approval_when_copy_data_is_unconfirmed() {
    use crate::operations::SftpRoute;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    let root = tempfile::tempdir().unwrap();
    let mut controller = same_endpoint_controller(root.path());
    transfer_event(
        &mut controller,
        Event::Key(KeyEvent::new(KeyCode::F(5), KeyModifiers::SHIFT)),
    );
    assert!(controller.app.transfer.request.is_none());
    transfer_key(&mut controller, KeyCode::Enter);
    assert!(controller.app.transfer.request.is_none());
    assert!(controller.app.status.to_string().contains("copy-data"));

    transfer_key(&mut controller, KeyCode::F(4));
    transfer_event(
        &mut controller,
        Event::Key(KeyEvent::new_with_kind(
            KeyCode::F(4),
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Repeat,
        )),
    );
    assert!(controller.app.transfer.request.is_none());
    transfer_key(&mut controller, KeyCode::F(2));
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.route, SftpRoute::SameEndpointStream);
    assert!(request.options.checksum);
    assert_eq!(request.destination_pane, Some(0));
    assert_eq!(
        request.plan.operands[0].remote_path().unwrap(),
        b"/remote-\xff/raw-\xff"
    );
}

#[test]
fn native_move_refuses_checksum_without_switching_routes() {
    use crate::operations::SftpRoute;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    let root = tempfile::tempdir().unwrap();
    let mut controller = same_endpoint_controller(root.path());
    transfer_event(
        &mut controller,
        Event::Key(KeyEvent::new(KeyCode::F(6), KeyModifiers::SHIFT)),
    );
    assert!(controller.app.transfer.request.is_none());
    transfer_key(&mut controller, KeyCode::F(2));
    transfer_key(&mut controller, KeyCode::Enter);
    assert!(controller.app.transfer.request.is_none());
    assert!(
        controller
            .app
            .status
            .to_string()
            .contains("no independent SHA-256")
    );
    let form = controller.app.transfer.form.as_ref().unwrap();
    assert_eq!(form.route(), Some(SftpRoute::SameEndpoint));

    transfer_key(&mut controller, KeyCode::F(2));
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.route, SftpRoute::SameEndpoint);
    assert!(!request.options.checksum);
}

#[test]
fn advertised_native_copy_accepts_independent_checksum() {
    use crate::operations::SftpRoute;
    use crossterm::event::KeyCode;

    let root = tempfile::tempdir().unwrap();
    let mut controller = same_endpoint_controller(root.path());
    controller.app.transfer.copy_data = true;
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::F(2));
    transfer_key(&mut controller, KeyCode::Enter);

    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.route, SftpRoute::SameEndpoint);
    assert!(request.options.checksum);
}
