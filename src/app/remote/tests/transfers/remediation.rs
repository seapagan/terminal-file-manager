use super::*;
use crate::operations::{Operation, Plan, SftpRoute};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

#[test]
fn local_to_ssh_batch_still_distinguishes_ordinary_and_quick_approval() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("second"), b"second").unwrap();
    let mut controller = transfer_controller(root.path());
    controller.app.dual = true;
    controller.app.panes[0].select_all();

    transfer_key(&mut controller, KeyCode::F(5));
    assert!(controller.app.transfer.form.is_some());
    assert!(controller.app.transfer.request.is_none());
    transfer_key(&mut controller, KeyCode::Esc);
    transfer_event(
        &mut controller,
        Event::Key(KeyEvent::new(KeyCode::F(5), KeyModifiers::SHIFT)),
    );

    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.route, SftpRoute::Upload);
    assert_eq!(request.plan.operands.len(), 2);
    assert!(controller.app.operations.dialog.is_none());
}

#[test]
fn source_navigation_during_review_requires_a_new_approval() {
    let root = tempfile::tempdir().unwrap();
    let mut controller = same_endpoint_controller(root.path());
    transfer_key(&mut controller, KeyCode::F(6));
    controller.app.panes[1].remote.as_mut().unwrap().path = "/newly-listed".into();
    transfer_key(&mut controller, KeyCode::Enter);

    assert!(controller.app.transfer.request.is_none());
    assert!(controller.app.transfer.form.is_some());
    assert!(
        controller
            .app
            .status
            .to_string()
            .contains("Source directory changed")
    );
}

#[test]
fn symlink_selection_refuses_requested_file_checksum_for_both_copy_routes() {
    let root = tempfile::tempdir().unwrap();
    let mut controller = same_endpoint_controller(root.path());
    controller.app.panes[1].entries[0] = entry(
        b"raw-\xff",
        FileAttributes {
            permissions: Some(0o120777),
            ..Default::default()
        },
        0,
    );
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::F(2));
    for route in [SftpRoute::SameEndpoint, SftpRoute::SameEndpointStream] {
        assert_eq!(
            controller.app.transfer.form.as_ref().unwrap().route(),
            Some(route)
        );
        transfer_key(&mut controller, KeyCode::Enter);
        assert!(controller.app.transfer.request.is_none());
        assert!(
            controller
                .app
                .status
                .to_string()
                .contains("SHA-256 is unavailable for symbolic links")
        );
        transfer_key(&mut controller, KeyCode::F(4));
    }
    transfer_key(&mut controller, KeyCode::F(2));
    transfer_key(&mut controller, KeyCode::Enter);
    assert_eq!(
        controller.app.transfer.request.take().unwrap().route,
        SftpRoute::SameEndpoint
    );
}

#[test]
fn remote_selection_requires_resolved_ignore_scope_and_an_eligible_operand() {
    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    let pane = &mut controller.app.panes[1];
    pane.ignore = crate::app::IgnoreMode::Hide;
    let error = Plan::capture_transfer_source(pane, Operation::Copy).unwrap_err();
    assert!(error.to_string().contains("Ignore scope unresolved"));

    pane.entries.clear();
    pane.visible.clear();
    let error = Plan::capture_transfer_source(pane, Operation::Copy).unwrap_err();
    assert!(error.to_string().contains("No eligible SFTP operands"));
}

#[test]
fn single_pane_local_copy_with_another_name_keeps_the_original_directory() {
    use crate::operations::Intent;

    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::Tab);
    transfer_event(&mut controller, Event::Paste("duplicate".into()));
    transfer_key(&mut controller, KeyCode::Enter);

    let [Intent::Submit(plan, _)] = controller.app.operations.outbox.as_slice() else {
        panic!("expected an approved local copy");
    };
    assert_eq!(plan.destination.as_deref(), Some(root.path()));
    assert_eq!(
        plan.incoming_name.as_deref(),
        Some(std::ffi::OsStr::new("duplicate"))
    );
    assert!(controller.app.transfer.request.is_none());
}

#[test]
fn transfer_incoming_name_uses_the_selected_destination_rules() {
    let root = tempfile::tempdir().unwrap();
    let mut controller = transfer_controller(root.path());
    transfer_key(&mut controller, KeyCode::F(5));
    transfer_key(&mut controller, KeyCode::F(3));
    transfer_key(&mut controller, KeyCode::Tab);
    transfer_event(&mut controller, Event::Paste("name/".into()));
    transfer_key(&mut controller, KeyCode::Enter);
    assert!(controller.app.transfer.request.is_none());
    assert!(controller.app.transfer.form.is_some());

    let name = r"new\name";
    replace_destination(&mut controller, name);
    transfer_key(&mut controller, KeyCode::Enter);
    let request = controller.app.transfer.request.take().unwrap();
    assert_eq!(request.route, SftpRoute::Upload);
    assert_eq!(request.plan.incoming_name.unwrap(), name);
}
