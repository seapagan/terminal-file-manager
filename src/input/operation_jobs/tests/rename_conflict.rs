use super::*;
use crate::operations::{Operation, Plan};
use crossterm::event::{KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

mod destination_name;
mod protected;

#[test]
fn standalone_directory_rename_keeps_skip_and_keep_both_available() {
    let root = tempfile::tempdir().unwrap();
    let (mut c, source, destination) = remote_case(root.path());
    let reply = conflict(&mut c, &source, &destination);
    let geometry = geometry(&c);
    for key_code in ['r', 'n'] {
        assert!(!geometry.operation_enabled(KeyCode::Char(key_code)));
        key(&mut c, KeyCode::Char(key_code));
        assert!(matches!(
            reply.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
    }
    assert!(geometry.operation_enabled(KeyCode::Char('k')));
    assert!(geometry.operation_enabled(KeyCode::Char('s')));
    key(&mut c, KeyCode::Enter);
    assert!(matches!(reply.try_recv(), Ok(Decision::Skip)));

    let reply = conflict(&mut c, &source, &destination);
    key(&mut c, KeyCode::Down);
    key(&mut c, KeyCode::Down);
    key(&mut c, KeyCode::Up);
    key(&mut c, KeyCode::Enter);
    assert!(matches!(reply.try_recv(), Ok(Decision::KeepBoth)));
    assert_native_choices(root.path());
}

fn remote_case(root: &std::path::Path) -> (Controller, fs::Entry, fs::Entry) {
    let entry = |name: &str| {
        fs::Entry::from_sftp_metadata(
            format!("/remote/{name}").into(),
            name.into(),
            russh_sftp::protocol::FileAttributes {
                permissions: Some(0o40755),
                mtime: Some(11),
                ..Default::default()
            },
            0,
        )
    };
    let (source, destination) = (entry("source"), entry("destination"));
    let mut app = App::new(root.into());
    app.install_sftp(
        0,
        "/remote".into(),
        std::iter::empty(),
        crate::ssh::endpoint::Endpoint::parse("user@fixture").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
    );
    app.panes[0].entries = vec![source.clone()];
    app.panes[0].visible = vec![0];
    app.panes[0].select_all();
    let plan = Plan::capture_sftp_mutation(&app.panes[0], Operation::Rename).unwrap();
    (controller(app, plan), source, destination)
}

fn assert_native_choices(root: &std::path::Path) {
    let (source, destination) = (root.join("source"), root.join("destination"));
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&destination).unwrap();
    let plan = Plan::paths(
        Operation::Rename,
        vec![source.clone()],
        Some(destination.clone()),
    )
    .unwrap();
    let mut c = controller(App::new(root.into()), plan);
    let (source, destination) = (fs::inspect(&source), fs::inspect(&destination));
    let layout = |c: &Controller| {
        let geometry = geometry(c);
        assert!(geometry.operation_enabled(KeyCode::Char('r')));
        assert!(geometry.operation_enabled(KeyCode::Char('n')));
    };
    let reply = conflict(&mut c, &source, &destination);
    layout(&c);
    key(&mut c, KeyCode::Char('n'));
    assert!(matches!(reply.try_recv(), Ok(Decision::Newer)));
    let reply = conflict(&mut c, &source, &destination);
    key(&mut c, KeyCode::Char('r'));
    assert!(matches!(reply.try_recv(), Ok(Decision::Replace)));
}

fn controller(app: App, plan: Plan) -> Controller {
    let mut c = Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    c.register_operation(7, plan, Default::default(), None);
    c
}

fn conflict(
    c: &mut Controller,
    source: &fs::Entry,
    destination: &fs::Entry,
) -> std::sync::mpsc::Receiver<Decision> {
    let (reply, receiver) = std::sync::mpsc::sync_channel(1);
    c.complete_operation(Update::Conflict {
        id: 7,
        event: JobEvent::Conflict {
            source: Box::new(source.clone()),
            destination: Box::new(destination.clone()),
            paths: None,
            replace_available: true,
            newer_available: true,
        },
        reply,
    });
    receiver
}

fn geometry(c: &Controller) -> Geometry {
    crate::ui::geometry(&c.app, Rect::new(0, 0, 160, 45))
}

fn key(c: &mut Controller, code: KeyCode) {
    c.handle(
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
        &geometry(c),
        Default::default(),
    );
}
