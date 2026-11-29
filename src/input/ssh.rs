use super::{Action, Controller};
use crate::{
    ssh::{
        dialog::{Dialog, EditSource, Field, Host, Management, Method, Search, hosts},
        key_picker::Picker,
    },
    ui::{
        Geometry,
        ssh::{HostAction, Intent},
    },
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};

const LIMIT: usize = 4096;

pub(super) fn action(controller: &mut Controller, action: Action) -> bool {
    if action != Action::ConnectSsh {
        return false;
    }
    let pane = controller.app.active;
    let mut dialog = Dialog::default();
    dialog.pane = pane;
    dialog.session_menu = controller.app.panes[pane].is_remote();
    dialog.connected = controller.app.panes[pane].ssh_endpoint().cloned();
    dialog.choice = 2;
    controller.app.ssh_dialog = Some(dialog);
    controller.last_click = None;
    true
}

pub(super) fn handle(controller: &mut Controller, event: &Event, geometry: &Geometry) -> bool {
    let Some(dialog) = &mut controller.app.ssh_dialog else {
        return false;
    };
    if matches!(event, Event::Resize(..)) {
        return false;
    }
    if let Some(intent) = response(dialog, event, geometry) {
        apply(controller, intent);
    }
    true
}

fn apply(controller: &mut Controller, intent: Intent) {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    match intent {
        Intent::Cancel => cancel(controller),
        Intent::Disconnect => {
            controller.ssh_release = Some(dialog.pane);
            controller.app.ssh_dialog = None;
        }
        Intent::Another => dialog.session_menu = false,
        Intent::Browse => dialog.picker = Some(Picker::Requested),
        Intent::Hosts => controller.open_ssh_hosts(),
        Intent::Manage(action) => manage(dialog, action),
        Intent::SaveHost => match dialog.change() {
            Ok(change) => controller.ssh_profile_change = Some(change),
            Err(error) => dialog.error = Some(error),
        },
        Intent::Trust(remember) => {
            dialog.trust = None;
            controller.ssh_approval = Some(remember);
        }
        Intent::Pick(index) => pick(dialog, index),
        Intent::Connect => submit(controller),
    }
}

fn manage(dialog: &mut Dialog, action: HostAction) {
    if action == HostAction::New {
        dialog.edit_profile(EditSource::New, None);
        return;
    }
    let Some(entry) = dialog
        .selected_host()
        .cloned()
        .filter(|entry| action.enabled(Some(entry)))
    else {
        return;
    };
    if action == HostAction::Remove {
        dialog.hosts = None;
        dialog.choice = 1;
        dialog.management = Some(Management::Remove(entry));
        return;
    }
    match (action, entry.host) {
        (HostAction::Save, Host::Recent(endpoint)) => {
            dialog.edit_profile(EditSource::Promote(endpoint), None)
        }
        (HostAction::Edit, Host::Recent(endpoint)) => {
            dialog.edit_profile(EditSource::Manual(endpoint), None)
        }
        (HostAction::Edit, Host::Managed(profile)) => {
            dialog.edit_profile(EditSource::Managed(profile), None)
        }
        (HostAction::Duplicate, Host::Managed(mut profile)) => {
            profile.name.push_str(" copy");
            dialog.edit_profile(EditSource::New, Some(profile));
        }
        (HostAction::Duplicate, Host::Recent(endpoint)) => dialog.edit_profile(
            EditSource::New,
            Some(crate::ssh::profiles::Profile {
                name: String::new(),
                endpoint: endpoint.to_string(),
                authentication: Method::Agent,
                identity_file: None,
            }),
        ),
        (HostAction::Duplicate, Host::OpenSsh(alias)) => {
            dialog.hosts = None;
            dialog.duplicate_pending = true;
            dialog.duplicate_alias = Some(alias);
        }
        _ => {}
    }
}

impl Controller {
    pub(crate) fn open_ssh_hosts(&mut self) {
        let Some(dialog) = &mut self.app.ssh_dialog else {
            return;
        };
        dialog.end_management();
        dialog.error = None;
        dialog.duplicate_pending = false;
        dialog.duplicate_alias = None;
        let mut search = Search::new(Vec::new(), hosts::Entry::label).fuzzy();
        hosts::rebuild(
            &mut search,
            &self.app.ssh_history,
            &self.app.ssh_profiles,
            &dialog.aliases,
        );
        dialog.hosts = Some(search);
        dialog.discover_hosts = true;
    }
}

fn cancel(controller: &mut Controller) {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    if dialog.picker.take().is_some() || dialog.hosts.take().is_some() {
        return;
    }
    if dialog.management.is_some() || dialog.duplicate_pending {
        controller.open_ssh_hosts();
    } else {
        controller.app.ssh_dialog = None;
    }
}

fn pick(dialog: &mut Dialog, index: usize) {
    if let Some(search) = &dialog.hosts {
        let selected = search
            .matches()
            .nth(index)
            .map(|(entry, _)| entry.host.clone());
        if let Some(host) = selected {
            dialog.pick_host(host);
        }
        return;
    }
    let path = match &dialog.picker {
        Some(Picker::Search(search)) => search.matches().nth(index).map(|(path, _)| path.clone()),
        _ => None,
    };
    if let Some(path) = path {
        dialog.pick(path);
    }
}

fn submit(controller: &mut Controller) {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    if dialog.connecting {
        return;
    }
    match dialog.request() {
        Ok(request) => {
            dialog.connecting = true;
            dialog.error = None;
            controller.ssh_request = Some(request);
        }
        Err(error) => dialog.error = Some(error),
    }
}

fn response(dialog: &mut Dialog, event: &Event, geometry: &Geometry) -> Option<Intent> {
    match event {
        Event::Key(key) => key_input(dialog, *key, geometry),
        Event::Paste(text) => {
            insert(dialog, text);
            None
        }
        Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => geometry
            .ssh
            .as_ref()
            .and_then(|layout| layout.click(dialog, mouse.column, mouse.row)),
        _ => None,
    }
}

fn key_input(dialog: &mut Dialog, key: KeyEvent, geometry: &Geometry) -> Option<Intent> {
    if key.kind == KeyEventKind::Release || !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
        return None;
    }
    if key.code == KeyCode::Esc {
        return Some(Intent::Cancel);
    }
    if dialog.trust.is_some()
        || dialog.session_menu
        || dialog.duplicate_pending
        || matches!(dialog.management, Some(Management::Remove(_)))
    {
        return choose_action(dialog, key, geometry.ssh.as_ref());
    }
    if let Some(search) = &mut dialog.hosts {
        return HostAction::shortcut(key.code).map_or_else(
            || search_key(search, key),
            |action| Some(Intent::Manage(action)),
        );
    }
    if dialog.duplicate_pending {
        return None;
    }
    if let Some(picker) = &mut dialog.picker {
        return match picker {
            Picker::Search(search) => search_key(search, key),
            _ => None,
        };
    }
    form_key(dialog, key, geometry.ssh.as_ref())
}

fn choose_action(
    dialog: &mut Dialog,
    key: KeyEvent,
    layout: Option<&crate::ui::ssh::Layout>,
) -> Option<Intent> {
    let layout = layout?;
    match key.code {
        KeyCode::Left | KeyCode::BackTab => dialog.choice = next_button(layout, dialog.choice, -1),
        KeyCode::Right | KeyCode::Tab => dialog.choice = next_button(layout, dialog.choice, 1),
        KeyCode::Enter if key.kind == KeyEventKind::Press => return layout.action(dialog.choice),
        _ => {}
    }

    None
}

fn next_button(layout: &crate::ui::ssh::Layout, current: usize, delta: isize) -> usize {
    let buttons: Vec<_> = layout.buttons().collect();
    if buttons.is_empty() {
        return current;
    }
    let index = buttons.iter().position(|button| *button == current);
    match index {
        Some(index) => {
            buttons[(index as isize + delta).rem_euclid(buttons.len() as isize) as usize]
        }
        None if delta < 0 => buttons[buttons.len() - 1],
        None => buttons[0],
    }
}

fn search_key<T>(search: &mut Search<T>, key: KeyEvent) -> Option<Intent> {
    match key.code {
        KeyCode::Up => search.step(-1),
        KeyCode::Down => search.step(1),
        KeyCode::Enter if key.kind == KeyEventKind::Press => {
            return Some(Intent::Pick(search.selected));
        }
        _ => {
            if search.editor.key(&mut search.query, key, LIMIT) == crate::editor::Edit::Changed {
                search.selected = 0;
            }
        }
    }
    None
}

fn form_key(
    dialog: &mut Dialog,
    key: KeyEvent,
    layout: Option<&crate::ui::ssh::Layout>,
) -> Option<Intent> {
    let layout = layout?;
    if dialog.connecting {
        return pending_key(dialog, key, layout);
    }
    match key.code {
        KeyCode::Enter if key.kind == KeyEventKind::Press => {
            return match dialog.focus {
                Field::Button(index) => layout.action(index),
                _ if dialog.management.is_some() => layout.action(0),
                _ => Some(Intent::Connect),
            };
        }
        KeyCode::F(3) if dialog.management.is_none() => return Some(Intent::Hosts),
        KeyCode::F(4) if matches!(dialog.method, Method::Key) => return Some(Intent::Browse),
        _ => form_navigation(dialog, key, layout),
    }
    None
}

fn pending_key(
    dialog: &mut Dialog,
    key: KeyEvent,
    layout: &crate::ui::ssh::Layout,
) -> Option<Intent> {
    match (key.code, dialog.focus) {
        (KeyCode::Tab | KeyCode::BackTab, _) => {
            dialog.focus = Field::Button(layout.buttons().next()?)
        }
        (KeyCode::Enter, Field::Button(index)) if key.kind == KeyEventKind::Press => {
            return layout.action(index);
        }
        _ => {}
    }
    None
}

fn form_navigation(dialog: &mut Dialog, key: KeyEvent, layout: &crate::ui::ssh::Layout) {
    match key.code {
        KeyCode::Tab => dialog.step(1, layout.buttons()),
        KeyCode::BackTab => dialog.step(-1, layout.buttons()),
        _ => edit(dialog, key),
    }
}

fn edit(dialog: &mut Dialog, key: KeyEvent) {
    if dialog.focus == Field::Method {
        match key.code {
            KeyCode::Left => dialog.change_method(-1),
            KeyCode::Right => dialog.change_method(1),
            _ => {}
        }
    } else if let Some((text, editor)) = dialog.editor() {
        let edit = editor.key(text, key, LIMIT);
        dialog.field_edited(edit);
    } else if dialog.focus == Field::Secret {
        match key.code {
            KeyCode::Backspace => dialog.erase_secret(),
            KeyCode::Char(character) => insert(dialog, character.encode_utf8(&mut [0; 4])),
            _ => {}
        }
    }
}

fn insert(dialog: &mut Dialog, text: &str) {
    if dialog.connecting
        || dialog.session_menu
        || matches!(dialog.management, Some(Management::Remove(_)))
        || text.len() > LIMIT
        || text.chars().any(char::is_control)
    {
        return;
    }
    if let Some(search) = &mut dialog.hosts {
        insert_query(search, text);
    } else if let Some(Picker::Search(search)) = &mut dialog.picker {
        insert_query(search, text);
    } else if dialog.picker.is_none() {
        insert_form(dialog, text);
    }
}

fn insert_query<T>(search: &mut Search<T>, text: &str) {
    if search.editor.insert(&mut search.query, text, LIMIT) == crate::editor::Edit::Changed {
        search.selected = 0;
    }
}

fn insert_form(dialog: &mut Dialog, text: &str) {
    if let Some((value, editor)) = dialog.editor() {
        let edit = editor.insert(value, text, LIMIT);
        dialog.field_edited(edit);
    } else if dialog.focus == Field::Secret {
        dialog.append_secret(text, LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::layout::Rect;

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
    fn question_mark_opens_ssh_help_and_escape_returns_to_the_same_form() {
        let mut c = opener();
        press(&mut c, KeyCode::Char('?'), KeyModifiers::NONE);
        assert_eq!(
            c.app.context_help.as_ref().unwrap().topic.title(),
            "Connect to SSH Help"
        );
        press(&mut c, KeyCode::Esc, KeyModifiers::NONE);
        assert!(c.app.context_help.is_none());
        assert_eq!(c.app.ssh_dialog.as_ref().unwrap().focus, Field::Endpoint);
        press(&mut c, KeyCode::Char('u'), KeyModifiers::NONE);
        assert_eq!(c.app.ssh_dialog.as_ref().unwrap().endpoint, "u");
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
        assert!(c.ssh_release.is_none());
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
}
