use super::{Action, Controller};
use crate::{
    ssh::{
        dialog::{
            Dialog, EditSource, Field, Host, Management, Method, Search, SessionAction, hosts,
        },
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
use std::{sync::Arc, time::Duration};

mod stage;
pub(super) use stage::StageInput;

const LIMIT: usize = 4096;

pub(super) fn action(controller: &mut Controller, action: Action) -> bool {
    if action != Action::ConnectSsh {
        return false;
    }
    let pane = controller.app.active;
    let mut dialog = Dialog::default();
    dialog.pane = pane;
    dialog.session_menu = controller.app.panes[pane].is_remote();
    dialog.link = controller.app.panes[pane].ssh_link();
    dialog.connected = controller.app.panes[pane].ssh_endpoint().cloned();
    dialog.choice = 2;
    controller.app.ssh_dialog = Some(dialog);
    controller.last_click = None;
    true
}

pub(super) fn handle(
    controller: &mut Controller,
    event: &Event,
    geometry: &Geometry,
    now: Duration,
) -> bool {
    let Some(dialog) = &mut controller.app.ssh_dialog else {
        return false;
    };
    if matches!(event, Event::Resize(..)) {
        return false;
    }
    if super::operations::interrupt(event) {
        controller.app.ssh_dialog = None;
        controller.app.context_help = None;
        super::operations::exit(controller, false);
        return true;
    }
    if escape(event) {
        cancel(controller);
        return true;
    }
    if !geometry
        .ssh
        .as_ref()
        .is_some_and(|layout| Arc::ptr_eq(&layout.input_stage, &dialog.input_stage))
    {
        return true;
    }
    let intent = response(dialog, event, geometry);
    if controller
        .ssh_input
        .accepts(event, intent, &dialog.input_stage, now)
        && let Some(intent) = intent
    {
        dialog.input_stage = Default::default();
        apply(controller, intent);
    }
    true
}

fn escape(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press && (key.modifiers - KeyModifiers::SHIFT).is_empty())
}

fn apply(controller: &mut Controller, intent: Intent) {
    match intent {
        Intent::Cancel => cancel(controller),
        Intent::Hosts => controller.open_ssh_hosts(),
        Intent::Connect => submit(controller),
        Intent::Disconnect => disconnect(controller),
        Intent::Recovery(start) => {
            controller.ssh_session_action = Some(if start {
                SessionAction::Reconnect
            } else {
                let pane = controller
                    .app
                    .ssh_dialog
                    .as_ref()
                    .expect("SSH dialogue")
                    .pane;
                SessionAction::CancelReconnect {
                    pane,
                    context: controller.app.panes[pane].context,
                }
            })
        }
        other => apply_dialog(controller, other),
    }
}

fn disconnect(controller: &mut Controller) {
    controller.ssh_session_action = controller
        .app
        .ssh_dialog
        .take()
        .map(|dialog| SessionAction::Disconnect(dialog.pane));
}

fn apply_dialog(controller: &mut Controller, intent: Intent) {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    match intent {
        Intent::Another => dialog.session_menu = false,
        Intent::Browse => dialog.picker = Some(Picker::Requested),
        Intent::Manage(action) => manage(dialog, action),
        Intent::SaveHost => match dialog.change() {
            Ok(change) => {
                let receipt = std::sync::Arc::new(());
                dialog.save_pending = Some(receipt.clone());
                controller.ssh_profile_change = Some(crate::ssh::persistence::Command::Edit(
                    Box::new(change),
                    receipt,
                ));
            }
            Err(error) => dialog.error = Some(error),
        },
        Intent::Trust(_) | Intent::Answer => submit_offer(dialog, intent),
        Intent::Pick(index) => pick(dialog, index),
        _ => unreachable!("dialogue-only SSH action"),
    }
}

fn submit_offer(dialog: &mut Dialog, intent: Intent) {
    let decision = match intent {
        Intent::Trust(remember) => {
            dialog.trust = None;
            remember
        }
        Intent::Answer => {
            if let Some(round) = dialog.round.take() {
                round.submit();
            }
            return;
        }
        _ => unreachable!("SSH offer action"),
    };
    confirm(dialog, decision);
}

fn confirm(dialog: &mut Dialog, answer: bool) {
    if let Some(reply) = dialog.confirm.take() {
        let _ = reply.send(answer);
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
        dialog.input_stage = Default::default();
        dialog.save_pending = None;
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
    if dialog.save_pending.is_some() {
        return saving_response(dialog, event, geometry);
    }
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

fn saving_response(dialog: &mut Dialog, event: &Event, geometry: &Geometry) -> Option<Intent> {
    match event {
        Event::Key(key) if key.kind == KeyEventKind::Press && key.code == KeyCode::Esc => {
            Some(Intent::Cancel)
        }
        Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => geometry
            .ssh
            .as_ref()
            .and_then(|layout| layout.click(dialog, mouse.column, mouse.row))
            .filter(|intent| matches!(intent, Intent::Cancel)),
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
    route_key(dialog, key, geometry.ssh.as_ref())
}

fn route_key(
    dialog: &mut Dialog,
    key: KeyEvent,
    layout: Option<&crate::ui::ssh::Layout>,
) -> Option<Intent> {
    if dialog.choosing_action() {
        return choose_action(dialog, key, layout);
    }
    if let Some(search) = &mut dialog.hosts {
        return HostAction::shortcut(key.code)
            .filter(|_| key.kind == KeyEventKind::Press)
            .map_or_else(
                || search_key(search, key),
                |action| Some(Intent::Manage(action)),
            );
    }
    if let Some(picker) = &mut dialog.picker {
        return match picker {
            Picker::Search(search) => search_key(search, key),
            _ => None,
        };
    }
    form_key(dialog, key, layout)
}

fn choose_action(
    dialog: &mut Dialog,
    key: KeyEvent,
    layout: Option<&crate::ui::ssh::Layout>,
) -> Option<Intent> {
    let layout = layout?;
    if dialog.trust.is_some() && key.kind != KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Left | KeyCode::BackTab => dialog.choice = next_button(layout, dialog.choice, -1),
        KeyCode::Right | KeyCode::Tab => dialog.choice = next_button(layout, dialog.choice, 1),
        KeyCode::Enter if key.kind == KeyEventKind::Press => return layout.action(dialog.choice),
        KeyCode::PageUp | KeyCode::PageDown if dialog.session_menu => {
            dialog.session_scroll = layout.page(key.code == KeyCode::PageDown);
        }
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
    if dialog.connecting && dialog.round.is_none() {
        return pending_key(dialog, key, layout);
    }
    match key.code {
        KeyCode::Enter if key.kind == KeyEventKind::Press => {
            return activate_form(dialog, layout);
        }
        _ => {
            if key.kind == KeyEventKind::Press
                && let Some(intent) = form_shortcut(dialog, key.code)
            {
                return Some(intent);
            }
            form_navigation(dialog, key, layout);
        }
    }
    None
}

fn form_shortcut(dialog: &Dialog, code: KeyCode) -> Option<Intent> {
    match code {
        KeyCode::F(3) if dialog.can_pick_host() => Some(Intent::Hosts),
        KeyCode::F(4) if dialog.can_pick_key() => Some(Intent::Browse),
        _ => None,
    }
}

fn activate_form(dialog: &Dialog, layout: &crate::ui::ssh::Layout) -> Option<Intent> {
    match dialog.focus {
        Field::Button(index) => layout.action(index),
        _ if dialog.management.is_some() || dialog.round.is_some() => layout.action(0),
        _ => Some(Intent::Connect),
    }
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
        KeyCode::PageUp | KeyCode::PageDown if dialog.round.is_some() => {
            if let Some(round) = &mut dialog.round {
                round.scroll = Some(layout.page(key.code == KeyCode::PageDown));
            }
        }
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
    } else if matches!(dialog.focus, Field::Secret | Field::Answer(_)) {
        match key.code {
            KeyCode::Backspace => dialog.erase_secret(),
            KeyCode::Char(character) => insert(dialog, character.encode_utf8(&mut [0; 4])),
            _ => {}
        }
    }
}

fn insert(dialog: &mut Dialog, text: &str) {
    if dialog.connecting && dialog.round.is_none()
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
    } else if matches!(dialog.focus, Field::Secret | Field::Answer(_)) {
        dialog.append_secret(text, LIMIT);
    }
}

#[cfg(test)]
mod tests;
