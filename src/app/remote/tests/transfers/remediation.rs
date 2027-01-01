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
    select_remote_links(&mut controller, false);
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
fn upload_refuses_link_checksums_without_changing_local_approval() {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;

    let root = tempfile::tempdir().unwrap();
    let link = root.path().join("link");
    symlink("local-file", &link).unwrap();
    for mixed in [false, true] {
        let mut c = transfer_controller(root.path());
        c.app.panes[0].cursor = Some(link.clone());
        if mixed {
            c.app.panes[0].select_all();
        }
        transfer_key(&mut c, KeyCode::F(5));
        transfer_key(&mut c, KeyCode::F(2));
        assert!(ui::geometry(&c.app, Rect::new(0, 0, 167, 28)).operation_enabled(KeyCode::Enter));
        transfer_key(&mut c, KeyCode::F(3));
        assert_link_checksum_refused(&mut c, SftpRoute::Upload, mixed);
    }
}

#[test]
fn remote_link_checksums_are_refused_for_single_and_mixed_selections() {
    let root = tempfile::tempdir().unwrap();
    for mixed in [false, true] {
        for route in [
            SftpRoute::Download,
            SftpRoute::Relay,
            SftpRoute::SameEndpoint,
            SftpRoute::SameEndpointStream,
        ] {
            let mut c = same_endpoint_controller(root.path());
            if route == SftpRoute::Relay {
                let (_, identity, _) = c.app.panes[1].sftp_operation_location().unwrap();
                c.app.identify_sftp(
                    0,
                    crate::ssh::endpoint::Endpoint::parse("user@other").unwrap(),
                    identity.clone(),
                );
            }
            c.app.dual = route != SftpRoute::Download;
            select_remote_links(&mut c, mixed);
            transfer_key(&mut c, KeyCode::F(6));
            match route {
                SftpRoute::Download => transfer_key(&mut c, KeyCode::F(3)),
                SftpRoute::SameEndpointStream => transfer_key(&mut c, KeyCode::F(4)),
                _ => {}
            }
            transfer_key(&mut c, KeyCode::F(2));
            assert_link_checksum_refused(&mut c, route, mixed);
        }
    }
}

fn select_remote_links(c: &mut Controller, mixed: bool) {
    let pane = &mut c.app.panes[1];
    let attrs = FileAttributes {
        permissions: Some(0o120777),
        ..Default::default()
    };
    if mixed {
        pane.entries.push(entry(b"link", attrs, 1));
        pane.refilter();
        pane.select_all();
    } else {
        pane.entries[0] = entry(b"raw-\xff", attrs, 0);
    }
}

fn assert_link_checksum_refused(c: &mut Controller, route: SftpRoute, mixed: bool) {
    assert_eq!(c.app.transfer.form.as_ref().unwrap().route(), Some(route));
    assert!(!ui::geometry(&c.app, Rect::new(0, 0, 167, 28)).operation_enabled(KeyCode::Enter));
    transfer_key(c, KeyCode::Enter);
    assert!(c.app.transfer.request.is_none(), "{route:?}");
    assert!(
        c.app
            .status
            .to_string()
            .contains("SHA-256 is unavailable for symbolic links"),
        "{route:?}: {}",
        c.app.status
    );
    transfer_key(c, KeyCode::F(2));
    transfer_key(c, KeyCode::Enter);
    let request = c.app.transfer.request.take().unwrap();
    assert_eq!(request.route, route);
    assert!(!request.options.checksum);
    assert_eq!(request.plan.operands.len(), if mixed { 2 } else { 1 });
    assert!(
        request
            .plan
            .operands
            .iter()
            .any(|entry| entry.kind == fs::EntryKind::Link)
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

#[test]
fn clipped_ssh_route_blocks_keyboard_and_mouse_until_resize() {
    use super::super::parity::click;
    let root = tempfile::tempdir().unwrap();
    for route in [SftpRoute::Relay, SftpRoute::SameEndpointStream] {
        let mut c = same_endpoint_controller(root.path());
        if route == SftpRoute::Relay {
            let (_, identity, _) = c.app.panes[1].sftp_operation_location().unwrap();
            c.app.identify_sftp(
                0,
                crate::ssh::endpoint::Endpoint::parse("user@other").unwrap(),
                identity.clone(),
            );
        }
        transfer_key(&mut c, KeyCode::F(5));
        if route == SftpRoute::SameEndpointStream {
            transfer_key(&mut c, KeyCode::F(4));
        }
        transfer_key(&mut c, KeyCode::F(2));
        let short = ui::geometry(&c.app, Rect::new(0, 0, 80, 12));
        click(&mut c, &short, enter_button(&short));
        assert!(c.app.transfer.request.is_none());
        c.handle(
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            &short,
            Default::default(),
        );
        assert!(c.app.transfer.request.is_none());
        assert!(!short.operation_enabled(KeyCode::Enter));

        let tall = ui::geometry(&c.app, Rect::new(0, 0, 80, 28));
        click(&mut c, &tall, enter_button(&tall));
        let approved = c.app.transfer.request.unwrap();
        assert_eq!(approved.route, route);
        assert!(approved.options.checksum);
    }
}

fn enter_button(geometry: &ui::Geometry) -> Rect {
    geometry
        .operation_controls
        .iter()
        .find(|control| control.target == ui::OperationTarget::Key(KeyCode::Enter))
        .unwrap()
        .area
}

#[test]
fn cross_account_relay_explains_the_local_copy_workaround() {
    let root = tempfile::tempdir().unwrap();
    let mut c = same_endpoint_controller(root.path());
    let (_, identity, _) = c.app.panes[1].sftp_operation_location().unwrap();
    c.app.identify_sftp(
        0,
        crate::ssh::endpoint::Endpoint::parse("other@fixture").unwrap(),
        identity.clone(),
    );
    transfer_key(&mut c, KeyCode::F(6));
    assert!(!ui::geometry(&c.app, Rect::new(0, 0, 120, 30)).operation_enabled(KeyCode::Enter));
    transfer_key(&mut c, KeyCode::Enter);
    assert!(c.app.transfer.request.is_none());
    assert!(c.app.status.to_string().contains("local copy"));
}
