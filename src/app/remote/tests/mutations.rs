use super::*;
use crate::operations::{Dialog, Intent, Operation, SftpRoute};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

fn mutation_controller() -> Controller {
    let mut app = remote_app();
    app.identify_sftp(
        1,
        crate::ssh::endpoint::Endpoint::parse("user@fixture").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
    );
    app.panes[1].move_cursor(1, 20);
    controller(app)
}

fn send(c: &mut Controller, event: Event) {
    let geometry = ui::geometry(&c.app, Rect::new(0, 0, 140, 40));
    c.handle(event, &geometry, Default::default());
}

fn key(c: &mut Controller, code: KeyCode, modifiers: KeyModifiers) {
    send(c, Event::Key(KeyEvent::new(code, modifiers)));
}

fn dialog(c: &Controller) -> &crate::operations::OperationDialog {
    let Some(Dialog::Operation(dialog)) = &c.app.operations.dialog else {
        panic!("expected an SSH mutation dialog")
    };
    dialog
}

#[test]
fn remote_creation_uses_one_protocol_component_and_no_native_destination() {
    for (modifiers, operation) in [
        (KeyModifiers::NONE, Operation::Mkdir),
        (KeyModifiers::SHIFT, Operation::CreateFile),
    ] {
        let mut c = mutation_controller();
        key(&mut c, KeyCode::F(7), modifiers);
        assert!(dialog(&c).plan.operands.is_empty());
        assert!(c.app.operations.outbox.is_empty());
        send(&mut c, Event::Paste("nested/file".into()));
        key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
        assert!(dialog(&c).error.as_deref().unwrap().contains("SSH name"));
        assert!(c.app.operations.outbox.is_empty());

        key(&mut c, KeyCode::Char('a'), KeyModifiers::CONTROL);
        send(&mut c, Event::Paste("server:name".into()));
        key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
        let [Intent::Submit(plan, _)] = c.app.operations.outbox.as_slice() else {
            panic!("expected one approved remote creation")
        };
        assert_eq!(plan.operation, operation);
        assert_eq!(plan.approved_sftp_route().unwrap().0, SftpRoute::Standalone);
        assert!(plan.destination.is_none());
        assert_eq!(
            plan.incoming_name.as_deref(),
            Some(std::ffi::OsStr::new("server:name"))
        );
    }
}

#[test]
fn rename_requires_a_typed_replacement_for_a_non_utf8_ssh_name() {
    let mut c = mutation_controller();
    key(&mut c, KeyCode::Char('r'), KeyModifiers::ALT);
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        dialog(&c)
            .error
            .as_deref()
            .unwrap()
            .contains("escaped SSH filename")
    );
    assert!(c.app.operations.outbox.is_empty());

    send(&mut c, Event::Paste("new-name".into()));
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    let [Intent::Submit(plan, _)] = c.app.operations.outbox.as_slice() else {
        panic!("expected approved rename");
    };
    let (source, destination) = plan.operation_paths(&plan.operands[0]).unwrap();
    assert!(source.to_string().ends_with("/name-%FF"));
    assert!(destination.unwrap().to_string().ends_with("/new-name"));
    assert!(plan.destination.is_none());
}

#[test]
fn creation_cannot_be_retargeted_by_navigation_while_the_dialog_is_open() {
    let mut c = mutation_controller();
    key(&mut c, KeyCode::F(7), KeyModifiers::NONE);
    send(&mut c, Event::Paste("new".into()));
    c.app.panes[1].remote.as_mut().unwrap().path = "/other".into();
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);

    assert!(c.app.operations.outbox.is_empty());
    assert_eq!(
        dialog(&c).plan.sftp_mutation_root().unwrap().as_bytes(),
        b"/"
    );
    assert!(
        dialog(&c)
            .error
            .as_deref()
            .unwrap()
            .contains("SSH directory or authenticated endpoint changed")
    );
}

#[test]
fn remote_attributes_use_octal_permissions_and_allow_server_qualified_links() {
    let mut c = mutation_controller();
    key(&mut c, KeyCode::Char('a'), KeyModifiers::ALT);
    assert_eq!(dialog(&c).plan.operation, Operation::Permissions(0));
    key(&mut c, KeyCode::Char('a'), KeyModifiers::CONTROL);
    send(&mut c, Event::Paste("0640".into()));
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        matches!(c.app.operations.outbox.as_slice(), [Intent::Submit(plan, _)] if plan.operation == Operation::Permissions(0o640))
    );

    c.app.operations.outbox.clear();
    c.app.panes[1].entries[0].kind = crate::fs::EntryKind::Link;
    c.app.panes[1].entries[0].mode = Some(0o120777);
    key(&mut c, KeyCode::Char('a'), KeyModifiers::ALT);
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(
        c.app.operations.outbox.as_slice(),
        [Intent::Submit(plan, _)]
            if plan.operands[0].kind == crate::fs::EntryKind::Link
    ));

    c.app.operations.outbox.clear();
    c.app.panes[1].entries[0].kind = crate::fs::EntryKind::Fifo;
    key(&mut c, KeyCode::Char('a'), KeyModifiers::ALT);
    assert!(c.app.operations.dialog.is_none());
    assert!(c.app.operations.outbox.is_empty());
}

#[test]
fn remote_shift_delete_requests_only_preview_and_plain_trash_stays_unavailable() {
    let mut c = mutation_controller();
    key(&mut c, KeyCode::F(8), KeyModifiers::NONE);
    assert!(c.app.operations.dialog.is_none());
    assert!(c.app.operations.outbox.is_empty());
    assert!(
        c.app
            .status
            .to_string()
            .contains("Trash is unavailable over SSH")
    );

    key(&mut c, KeyCode::F(8), KeyModifiers::SHIFT);
    key(&mut c, KeyCode::Char('D'), KeyModifiers::NONE);
    assert!(!dialog(&c).ready);
    assert!(
        matches!(c.app.operations.outbox.as_slice(), [Intent::Preview(plan)] if plan.operation == Operation::Delete)
    );
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(c.app.operations.dialog.is_none());
    assert!(c.app.operations.outbox.is_empty());
}

#[test]
fn standalone_refresh_uses_authenticated_current_and_pending_exact_paths() {
    use crate::operations::Plan;

    let mut app = mutation_controller().app;
    let (endpoint, identity, _) = app.panes[1].sftp_operation_location().unwrap();
    let (endpoint, identity) = (endpoint.clone(), identity.clone());
    app.install_sftp(
        1,
        b"/affected".as_slice().into(),
        std::iter::empty(),
        endpoint.clone(),
        identity.clone(),
    );
    let mut plan = Plan::capture_sftp_mutation(&app.panes[1], Operation::Mkdir).unwrap();
    plan.incoming_name = Some("new".into());

    assert!(app.panes[1].sftp_operation_refresh(&plan));
    assert!(!app.panes[0].sftp_operation_refresh(&plan));
    app.install_remote_rows(0, b"/affected".as_slice().into(), Vec::new());
    assert!(!app.panes[0].sftp_operation_refresh(&plan));
    app.identify_sftp(0, endpoint.clone(), identity.clone());
    assert!(app.panes[0].sftp_operation_refresh(&plan));

    app.install_sftp(
        0,
        b"/unrelated".as_slice().into(),
        std::iter::empty(),
        endpoint,
        identity,
    );
    let unrelated = app
        .request_remote(
            0,
            RequestKind::SftpListing(b"/affected-other".as_slice().into()),
            None,
            None,
        )
        .unwrap();
    assert!(!app.panes[0].sftp_operation_refresh(&plan));
    let affected = app
        .request_remote(
            0,
            RequestKind::SftpListing(b"/affected/new".as_slice().into()),
            None,
            None,
        )
        .unwrap();
    assert_ne!(affected.generation, unrelated.generation);
    assert!(app.panes[0].sftp_operation_refresh(&plan));
    assert_eq!(app.panes[0].remote_path(), Some(b"/unrelated".as_slice()));
}

#[test]
fn unchanged_ssh_rename_stays_in_review_until_a_different_name_is_entered() {
    let mut c = mutation_controller();
    c.app.panes[1].entries[0] = crate::fs::Entry::from_sftp_metadata(
        "/item".into(),
        "item".into(),
        FileAttributes {
            permissions: Some(0o100640),
            ..Default::default()
        },
        0,
    );
    c.app.panes[1].select_all();
    key(&mut c, KeyCode::Char('r'), KeyModifiers::ALT);
    assert_eq!(dialog(&c).text, "item");
    let geometry = ui::geometry(&c.app, Rect::new(0, 0, 140, 40));
    assert!(!geometry.operation_enabled(KeyCode::Enter));
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        dialog(&c)
            .error
            .as_deref()
            .unwrap()
            .contains("Enter a different name")
    );
    assert!(c.app.operations.outbox.is_empty());

    key(&mut c, KeyCode::Char('a'), KeyModifiers::CONTROL);
    send(&mut c, Event::Paste("new-name".into()));
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(
        c.app.operations.outbox.as_slice(),
        [Intent::Submit(_, _)]
    ));
}
