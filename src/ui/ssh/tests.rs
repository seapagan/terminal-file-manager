use super::*;

#[test]
fn removal_cannot_be_confirmed_when_the_host_name_does_not_fit() {
    let mut dialog = Dialog::default();
    dialog.management = Some(Management::Remove(Entry {
        section: Section::Managed,
        host: crate::ssh::dialog::Host::Managed(crate::ssh::profiles::Profile {
            name: "long-managed-host".repeat(3),
            endpoint: "user@host:22".into(),
            authentication: Method::Agent,
            identity_file: None,
        }),
    }));
    let narrow = layout(&dialog, Rect::new(0, 0, 24, 5));
    assert_eq!(narrow.action(0), None);
    let ready = layout(&dialog, Rect::new(0, 0, 100, 24));
    assert_eq!(ready.action(0), Some(Intent::SaveHost));
}

#[test]
fn mouse_selects_authentication_method_and_exact_search_result() {
    let mut controller = crate::input::Controller::new(
        crate::app::App::new("ssh-dialogue-fixture".into()),
        crate::input::Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    controller.app.ssh_dialog = Some(Dialog::default());
    let area = Rect::new(0, 0, 100, 24);
    let body = layout(controller.app.ssh_dialog.as_ref().unwrap(), area)
        .shell
        .body;
    click_dialogue(&mut controller, area, body.x, body.y + 1);
    assert_eq!(
        controller.app.ssh_dialog.as_ref().unwrap().focus,
        Field::Method
    );
    click_dialogue(&mut controller, area, body.x, body.y + 1);
    let dialog = controller.app.ssh_dialog.as_mut().unwrap();
    assert_eq!(dialog.focus, Field::Method);
    assert!(matches!(dialog.method, Method::Key));
    let form = layout(dialog, area);
    let browse = form
        .shell
        .actions
        .iter()
        .find(|region| region.action.intent == Intent::Browse)
        .unwrap()
        .area;
    click_dialogue(&mut controller, area, browse.x, browse.y);
    let dialog = controller.app.ssh_dialog.as_mut().unwrap();
    assert!(matches!(dialog.picker, Some(Picker::Requested)));
    dialog.picker = Some(Picker::Search(Search::new(
        ["first", "second"].map(std::path::PathBuf::from).to_vec(),
        |path| path.display().to_string(),
    )));
    let picker = layout(dialog, area);
    let body = picker.shell.body;
    click_dialogue(&mut controller, area, body.x, body.y + 1);
    let dialog = controller.app.ssh_dialog.as_ref().unwrap();
    assert_eq!(dialog.identity, "second");
    assert!(dialog.picker.is_none());
    let close = layout(dialog, area).shell.close.unwrap();
    click_dialogue(&mut controller, area, close.x, close.y);
    assert!(controller.app.ssh_dialog.is_none());
}

fn click_dialogue(c: &mut crate::input::Controller, area: Rect, column: u16, row: u16) {
    use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let geometry = crate::ui::geometry(&c.app, area);
    c.handle(
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }),
        &geometry,
        Default::default(),
    );
}

#[test]
fn fingerprints_remain_complete_and_hidden_confirmation_cannot_be_used() {
    let fingerprint = "SHA256:0123456789012345678901234567890123456789012";
    let challenge = crate::ssh::dialog::Challenge {
        identity: "test.example.com".into(),
        endpoint: "alice@test.example.com".into(),
        algorithm: "ssh-ed25519".into(),
        fingerprint: fingerprint.into(),
    };
    let mut dialog = Dialog::default();
    dialog.trust = Some(challenge);
    let narrow = layout(&dialog, Rect::new(0, 0, 45, 30));
    assert_eq!(narrow.action(0), Some(Intent::Trust(false)));
    assert!(
        narrow
            .rows
            .iter()
            .map(|r| r.text.as_str())
            .collect::<String>()
            .contains(fingerprint)
    );
    assert_eq!(layout(&dialog, Rect::new(0, 0, 45, 7)).action(0), None);
}

#[test]
fn a_secret_field_only_supplies_masked_text_to_the_renderer() {
    let mut dialog = Dialog::default();
    dialog.change_method(-1);
    dialog.step(-1, std::iter::empty());
    dialog.append_secret("møøse", 40);
    let layout = layout(&dialog, Rect::new(0, 0, 100, 24));
    let field = layout
        .rows
        .iter()
        .find(|row| row.field == Some(Field::Secret))
        .unwrap();
    assert_eq!(field.text, "*****");
    assert!(cursor(&layout).is_some());
    dialog.erase_secret();
    assert_eq!(dialog.secret_text(), "møøs");
    dialog.change_method(1);
    assert!(dialog.secret_text().is_empty());
}
