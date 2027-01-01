use super::*;
use crossterm::event::KeyCode;

fn transfer_screen(c: &Controller, width: u16) -> (String, Rect) {
    let mut terminal = Terminal::new(TestBackend::new(width, 32)).unwrap();
    let theme = Theme::new(colored_text::ColorLevel::NoColor);
    let mut field = Rect::default();
    terminal
        .draw(|frame| {
            let geometry = ui::render(frame, &c.app, &theme);
            field = geometry
                .operation_controls
                .iter()
                .find(|control| control.target == ui::OperationTarget::Field(0))
                .unwrap()
                .area;
        })
        .unwrap();
    let backend = terminal.backend();
    assert!(backend.cursor_visible());
    assert!(field.contains(backend.cursor_position()));
    let text = backend
        .buffer()
        .content()
        .iter()
        .map(Cell::symbol)
        .collect();
    (text, field)
}

#[test]
fn relay_uses_one_qualified_destination_and_stays_put_for_sha256() {
    let root = tempfile::tempdir().unwrap();
    let mut c = same_endpoint_controller(root.path());
    let (_, identity, _) = c.app.panes[1].sftp_operation_location().unwrap();
    c.app.identify_sftp(
        0,
        crate::ssh::endpoint::Endpoint::parse("user@domain@[::1]:2201").unwrap(),
        identity.clone(),
    );
    transfer_key(&mut c, KeyCode::F(5));
    let (text, before) = transfer_screen(&c, 140);
    assert!(text.contains("From: sftp://user@fixture:22/remote-%FF"));
    assert!(text.contains("To:   sftp://user%40domain@[::1]:2201/destination"));
    assert!(!text.contains("Destination:"));
    assert!(text.contains("Route: Client relay (SSH → client → SSH)"));
    assert!(!text.contains("File data enters"));
    assert!(text.contains("Verification: Metadata"));
    assert!((65..=70).contains(&(before.width + 4)));
    transfer_key(&mut c, KeyCode::F(2));
    let (text, after) = transfer_screen(&c, 140);
    assert_eq!(before, after);
    assert!(text.contains("Verification: SHA-256 + metadata"));
    assert!(!text.contains("reread"));
    replace_destination(&mut c, "/other");
    assert!(
        transfer_screen(&c, 140)
            .0
            .contains("To:   sftp://user%40domain@[::1]:2201/other")
    );
    transfer_key(&mut c, KeyCode::Enter);
    let request = c.app.transfer.request.unwrap();
    assert_eq!(
        request.destination.to_string(),
        "sftp://user%40domain@[::1]:2201/other"
    );
    assert!(request.options.checksum);
}

#[test]
fn same_endpoint_route_switch_keeps_the_destination_and_controls_in_place() {
    let root = tempfile::tempdir().unwrap();
    for key in [KeyCode::F(5), KeyCode::F(6)] {
        let mut c = same_endpoint_controller(root.path());
        c.app.transfer.copy_data = true;
        transfer_key(&mut c, key);
        let area = Rect::new(0, 0, 144, 32);
        let before = ui::geometry(&c.app, area);
        assert!(before.operation_enabled(KeyCode::Enter));
        transfer_key(&mut c, KeyCode::F(4));
        let after = ui::geometry(&c.app, area);
        assert!(after.operation_enabled(KeyCode::Enter));
        assert!(
            before
                .operation_controls
                .iter()
                .map(|b| (b.target, b.area))
                .eq(after.operation_controls.iter().map(|b| (b.target, b.area)))
        );
    }
}

#[test]
fn raw_ssh_directory_and_relative_input_keep_one_endpoint() {
    let root = tempfile::tempdir().unwrap();
    let mut c = transfer_controller(root.path());
    transfer_key(&mut c, KeyCode::F(5));
    transfer_key(&mut c, KeyCode::F(3));
    let to = "To:   sftp://user@fixture:22/remote-%FF";
    assert!(transfer_screen(&c, 140).0.contains(to));
    replace_destination(&mut c, "child");
    assert!(transfer_screen(&c, 140).0.contains(&format!("{to}/child")));
    transfer_key(&mut c, KeyCode::F(3));
    assert!(!transfer_screen(&c, 140).0.contains("sftp://"));
}

#[test]
fn narrow_ssh_editor_scrolls_the_directory_without_displacing_the_endpoint() {
    let root = tempfile::tempdir().unwrap();
    let mut c = same_endpoint_controller(root.path());
    transfer_key(&mut c, KeyCode::F(6));
    let prefix = "To:   sftp://user@fixture:22";
    let path = format!("/{}tail", "long/".repeat(12));
    replace_destination(&mut c, &path);
    let (text, _) = transfer_screen(&c, 48);
    assert!(text.contains(prefix) && text.contains("tail"));
    transfer_key(&mut c, KeyCode::Home);
    transfer_key(&mut c, KeyCode::Backspace);
    assert!(
        transfer_screen(&c, 48)
            .0
            .contains(&format!("{prefix}/long/"))
    );
    transfer_key(&mut c, KeyCode::Enter);
    assert_eq!(
        c.app.transfer.request.unwrap().destination.to_string(),
        format!("sftp://user@fixture:22{path}")
    );
}
