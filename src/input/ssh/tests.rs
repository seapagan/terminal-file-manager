use super::*;
use crossterm::event::KeyModifiers;
use ratatui::layout::Rect;

#[test]
fn control_c_exits_safely_while_the_ssh_dialogue_is_open() {
    let mut c = opener();
    assert!(c.app.ssh_dialog.is_some());
    press(&mut c, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(c.quit);
    assert!(!c.save_session);
    assert!(c.app.ssh_dialog.is_none());
    assert!(c.ssh_request.is_none());
}

fn press(c: &mut Controller, code: KeyCode, modifiers: KeyModifiers) {
    input(c, Event::Key(KeyEvent::new(code, modifiers)));
}

fn input(c: &mut Controller, event: Event) {
    let geometry = crate::ui::geometry(&c.app, Rect::new(0, 0, 100, 24));
    c.handle(event, &geometry, Default::default());
}

fn opener() -> Controller {
    let mut c = Controller::new(
        crate::app::App::new("ssh-dialogue-fixture".into()),
        crate::input::Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    press(&mut c, KeyCode::Char('s'), KeyModifiers::ALT);
    c
}

#[test]
fn form_tabs_between_fields_and_buttons_in_both_directions() {
    let mut c = opener();
    press(&mut c, KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(c.app.ssh_dialog.as_ref().unwrap().focus, Field::Button(2));
    for focus in [
        Field::Endpoint,
        Field::Method,
        Field::Button(0),
        Field::Button(1),
    ] {
        press(&mut c, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(c.app.ssh_dialog.as_ref().unwrap().focus, focus);
    }
    press(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(c.app.ssh_dialog.as_ref().unwrap().hosts.is_some());
    assert!(c.ssh_request.is_none());
}

#[test]
fn endpoint_accepts_a_literal_question_mark_and_f1_returns_to_the_same_form() {
    let mut c = opener();
    press(&mut c, KeyCode::Char('?'), KeyModifiers::SHIFT);
    assert!(c.app.context_help.is_none());
    assert_eq!(c.app.ssh_dialog.as_ref().unwrap().endpoint, "?");
    press(&mut c, KeyCode::F(1), KeyModifiers::NONE);
    assert_eq!(
        c.app.context_help.as_ref().unwrap().topic.title(),
        "Connect to SSH Help"
    );
    press(&mut c, KeyCode::Esc, KeyModifiers::NONE);
    assert!(c.app.context_help.is_none());
    assert_eq!(c.app.ssh_dialog.as_ref().unwrap().focus, Field::Endpoint);
    press(&mut c, KeyCode::Char('u'), KeyModifiers::NONE);
    assert_eq!(c.app.ssh_dialog.as_ref().unwrap().endpoint, "?u");
}

#[test]
fn reconnect_tabs_safely_while_a_resize_hides_every_button() {
    let mut c = opener();
    let dialog = c.app.ssh_dialog.as_mut().unwrap();
    dialog.reconnect = true;
    dialog.focus = Field::Button(0);
    let tiny = crate::ui::geometry(&c.app, Rect::new(0, 0, 9, 4));
    assert_eq!(tiny.ssh.as_ref().unwrap().buttons().count(), 0);
    for (code, modifiers) in [
        (KeyCode::Tab, KeyModifiers::NONE),
        (KeyCode::BackTab, KeyModifiers::SHIFT),
    ] {
        c.handle(Event::Resize(9, 4), &tiny, Default::default());
        c.handle(
            Event::Key(KeyEvent::new(code, modifiers)),
            &tiny,
            Default::default(),
        );
        assert_eq!(c.app.ssh_dialog.as_ref().unwrap().focus, Field::Button(0));
    }
    press(&mut c, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(c.app.ssh_dialog.as_ref().unwrap().focus, Field::Button(1));
}

#[test]
fn recent_host_search_resets_selection_after_paste_and_returns_to_form() {
    let mut c = opener();
    for endpoint in ["user@second.example", "user@first.example"] {
        c.app
            .ssh_history
            .record(crate::ssh::history::Recent::Manual(
                crate::ssh::endpoint::Endpoint::parse(endpoint).unwrap(),
            ));
    }
    press(&mut c, KeyCode::F(3), KeyModifiers::NONE);
    press(&mut c, KeyCode::Down, KeyModifiers::NONE);
    input(&mut c, Event::Paste("FIRST".into()));
    press(&mut c, KeyCode::Up, KeyModifiers::NONE);
    press(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    let dialog = c.app.ssh_dialog.as_ref().unwrap();
    assert!(dialog.hosts.is_none());
    assert_eq!(dialog.endpoint, "user@first.example:22");
    assert!(c.ssh_request.is_none());
}

#[test]
fn password_paste_and_edit_keep_controls_out_of_the_submitted_secret() {
    let mut c = opener();
    press(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(c.app.ssh_dialog.as_ref().unwrap().error.is_some());
    input(&mut c, Event::Paste("user@host".into()));
    for key in [KeyCode::Tab, KeyCode::Left, KeyCode::Tab, KeyCode::Enter] {
        press(&mut c, key, KeyModifiers::NONE);
    }
    assert!(c.ssh_request.is_none());
    input(&mut c, Event::Paste("first\nsecond".into()));
    input(&mut c, Event::Paste("token界".into()));
    press(&mut c, KeyCode::Backspace, KeyModifiers::NONE);
    press(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    let request = c.ssh_request.take().unwrap();
    let crate::ssh::dialog::Auth::Password(password) = request.auth else {
        panic!("expected password authentication");
    };
    assert_eq!(password.as_ref(), b"token");
    assert!(c.app.ssh_dialog.as_ref().unwrap().secret_text().is_empty());
}

#[test]
fn help_tracks_the_active_ssh_dialogue_and_preserves_it_when_closed() {
    let mut c = opener();
    press(&mut c, KeyCode::F(3), KeyModifiers::NONE);
    assert_help(&mut c, "SSH hosts Help");
    assert!(c.app.ssh_dialog.as_ref().unwrap().hosts.is_some());
    press(&mut c, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut c, KeyCode::Tab, KeyModifiers::NONE);
    press(&mut c, KeyCode::Right, KeyModifiers::NONE);
    press(&mut c, KeyCode::F(4), KeyModifiers::NONE);
    assert_help(&mut c, "SSH private key Help");
    assert!(c.app.ssh_dialog.as_ref().unwrap().picker.is_some());
    press(&mut c, KeyCode::Esc, KeyModifiers::NONE);

    let dialog = c.app.ssh_dialog.as_mut().unwrap();
    dialog.trust = Some(crate::ssh::dialog::Challenge {
        identity: "host".into(),
        endpoint: "user@host:22".into(),
        algorithm: "ssh-ed25519".into(),
        fingerprint: "SHA256:fixture".into(),
    });
    assert_help(&mut c, "SSH host verification Help");
    assert!(c.app.ssh_dialog.as_ref().unwrap().trust.is_some());

    let dialog = c.app.ssh_dialog.as_mut().unwrap();
    dialog.trust = None;
    dialog.session_menu = true;
    assert_help(&mut c, "SSH connection Help");
    press(&mut c, KeyCode::Tab, KeyModifiers::NONE);
    press(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!c.app.ssh_dialog.as_ref().unwrap().session_menu);
    assert!(c.ssh_session_action.is_none());
}

#[test]
fn manual_history_actions_keep_source_until_promotion() {
    let mut c = opener();
    use crate::ssh::{endpoint::Endpoint, history::Recent};
    let original = Endpoint::parse("user@host").unwrap();
    c.app.ssh_history.record(Recent::Manual(original.clone()));
    press(&mut c, KeyCode::F(3), KeyModifiers::NONE);
    press(&mut c, KeyCode::F(5), KeyModifiers::NONE);
    let dialog = c.app.ssh_dialog.as_ref().unwrap();
    assert_eq!(dialog.fields(), [Field::Endpoint]);
    assert_eq!(dialog.endpoint, original.to_string());
    assert_help(&mut c, "Manage SSH host Help");
    press(&mut c, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut c, KeyCode::F(4), KeyModifiers::NONE);
    let dialog = c.app.ssh_dialog.as_ref().unwrap();
    assert_eq!(dialog.focus, Field::Name);
    assert_eq!(dialog.endpoint, original.to_string());
    press(&mut c, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut c, KeyCode::F(3), KeyModifiers::NONE);
    assert!(c.app.ssh_dialog.as_ref().unwrap().endpoint.is_empty());
}

fn assert_help(c: &mut Controller, title: &str) {
    press(c, KeyCode::F(1), KeyModifiers::NONE);
    assert_eq!(c.app.context_help.as_ref().unwrap().topic.title(), title);
    press(c, KeyCode::Esc, KeyModifiers::NONE);
    assert!(c.app.context_help.is_none());
}

#[test]
fn pages_connection_details_in_a_short_terminal_without_moving_button_focus() {
    let mut c = opener();
    let dialog = c.app.ssh_dialog.as_mut().unwrap();
    dialog.session_menu = true;
    dialog.choice = 2;
    let area = Rect::new(0, 0, 29, 10);
    for code in [KeyCode::PageDown, KeyCode::PageUp] {
        let geometry = crate::ui::geometry(&c.app, area);
        c.handle(
            Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            &geometry,
            Default::default(),
        );
        let dialog = c.app.ssh_dialog.as_ref().unwrap();
        assert_eq!(dialog.session_scroll > 0, code == KeyCode::PageDown);
        assert_eq!(dialog.choice, 2);
    }
}
