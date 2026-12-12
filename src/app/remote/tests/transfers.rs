use super::*;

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
    let geometry = ui::geometry(&controller.app, Rect::new(0, 0, 167, 28));
    controller.handle(
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
        &geometry,
        Default::default(),
    );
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
    assert_eq!(request.operation, Operation::Copy);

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
    transfer_key(&mut controller, KeyCode::Enter);
    assert!(controller.app.transfer.request.is_none());
    transfer_key(&mut controller, KeyCode::F(3));
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.destination.as_local(), Some(root.path()));
    assert_eq!(request.operation, Operation::Move);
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
    assert_eq!(download.operation, Operation::Move);
    assert!(controller.app.operations.dialog.is_none());
}
