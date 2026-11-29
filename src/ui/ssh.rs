//! SSH connection, private-key search and host confirmation share the modal shell.
mod hosts;

use super::{
    modal::{self, Row, actions::Action},
    text_input::Cursor,
};
use crate::{
    color::{Role, Theme},
    ssh::{
        dialog::{
            Dialog, Field, Management, Method, Search,
            hosts::{Entry, Section},
        },
        key_picker::Picker,
    },
};
use crossterm::event::KeyCode;
use ratatui::{
    Frame,
    layout::{Position, Rect},
    widgets::Paragraph,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Intent {
    Connect,
    Another,
    Disconnect,
    Cancel,
    Browse,
    Hosts,
    Manage(HostAction),
    SaveHost,
    Pick(usize),
    Trust(bool),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HostAction {
    New,
    Save,
    Edit,
    Duplicate,
    Remove,
}

impl HostAction {
    const BUTTONS: [(Self, u8, &'static str); 5] = [
        (Self::New, 3, "F3 New"),
        (Self::Save, 4, "F4 Save"),
        (Self::Edit, 5, "F5 Edit"),
        (Self::Duplicate, 6, "F6 Duplicate"),
        (Self::Remove, 8, "F8 Remove"),
    ];

    pub(crate) fn shortcut(key: KeyCode) -> Option<Self> {
        Self::BUTTONS
            .iter()
            .find(|(_, number, _)| key == KeyCode::F(*number))
            .map(|(action, _, _)| *action)
    }

    pub(crate) fn enabled(self, entry: Option<&Entry>) -> bool {
        self == Self::New || entry.is_some_and(|entry| entry.actions()[self as usize - 1])
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Layout {
    shell: modal::Layout<Intent>,
    rows: Vec<Row<Field>>,
    query: Option<Row<Field>>,
    title: &'static str,
    selection: Option<usize>,
}

pub(crate) fn layout(dialog: &Dialog, area: Rect) -> Layout {
    let (title, actions, selection) = action_group(dialog);
    let query = search_field(dialog);
    let spec = modal::Spec {
        title,
        help: true,
        content_width: 62,
        pinned_rows: u16::from(query.is_some()),
        footer_rows: 0,
        actions: &actions,
    };
    let mut shell = spec.measure(area, |width| rows(dialog, width).len());
    let rows = rows(dialog, shell.body.width);
    protect_confirmation(dialog, &mut shell, rows.len());
    let start = start(dialog, &shell, &rows);
    let rows = rows
        .into_iter()
        .skip(start)
        .take(usize::from(shell.body.height))
        .collect();
    Layout {
        shell,
        rows,
        query,
        title,
        selection,
    }
}

fn protect_confirmation(dialog: &Dialog, shell: &mut modal::Layout<Intent>, rows: usize) {
    let Some(buttons) = confirmation_buttons(dialog) else {
        return;
    };
    if shell.body.width > 0
        && rows <= usize::from(shell.body.height)
        && shell.actions.len() >= buttons
    {
        return;
    }
    for region in &mut shell.actions {
        if matches!(region.action.intent, Intent::Trust(_) | Intent::SaveHost) {
            region.action.enabled = false;
        }
    }
}

fn confirmation_buttons(dialog: &Dialog) -> Option<usize> {
    if dialog.trust.is_some() {
        return Some(3);
    }
    if matches!(dialog.management, Some(Management::Remove(_))) {
        return Some(2);
    }
    dialog.draft_note.as_ref().map(|_| 1)
}

fn action_group(dialog: &Dialog) -> (&'static str, Vec<Action<Intent>>, Option<usize>) {
    let cancel = Action::custom("Cancel", Intent::Cancel, KeyCode::Esc);
    if dialog.trust.is_some() {
        return (
            "Verify SSH host",
            vec![
                Action::custom("Trust once", Intent::Trust(false), KeyCode::Enter),
                Action::custom("Trust and remember", Intent::Trust(true), KeyCode::Enter),
                cancel,
            ],
            Some(dialog.choice),
        );
    }
    if dialog.hosts.is_some() {
        return host_actions(dialog, cancel);
    }
    if let Some(Management::Remove(_)) = &dialog.management {
        return (
            "Remove SSH host",
            vec![
                Action::custom("Remove", Intent::SaveHost, KeyCode::Enter),
                cancel,
            ],
            Some(dialog.choice),
        );
    }
    if dialog.duplicate_pending {
        return ("Copy OpenSSH host", vec![cancel], None);
    }
    if dialog.picker.is_some() {
        return ("Choose a private key", vec![cancel], None);
    }
    if dialog.session_menu {
        return (
            "SSH connection",
            vec![
                Action::custom("Connect to another host", Intent::Another, KeyCode::Enter),
                Action::custom("Disconnect", Intent::Disconnect, KeyCode::Enter),
                cancel,
            ],
            Some(dialog.choice),
        );
    }
    form_actions(dialog, cancel)
}

fn host_actions(
    dialog: &Dialog,
    cancel: Action<Intent>,
) -> (&'static str, Vec<Action<Intent>>, Option<usize>) {
    let selection = dialog.selected_host();
    let mut actions = HostAction::BUTTONS
        .into_iter()
        .map(|(action, key, label)| {
            let mut button = Action::custom(label, Intent::Manage(action), KeyCode::F(key));
            button.enabled = action.enabled(selection);
            button
        })
        .collect::<Vec<_>>();
    actions.push(cancel);
    ("SSH hosts", actions, None)
}

fn form_actions(
    dialog: &Dialog,
    cancel: Action<Intent>,
) -> (&'static str, Vec<Action<Intent>>, Option<usize>) {
    let editing = matches!(dialog.management, Some(Management::Edit { .. }));
    let mut connect = if editing {
        Action::custom("Save", Intent::SaveHost, KeyCode::Enter)
    } else {
        Action::custom("Connect", Intent::Connect, KeyCode::Enter)
    };
    connect.enabled = !dialog.connecting;
    let mut actions = vec![connect];
    if !dialog.connecting && !editing {
        actions.push(Action::custom("F3 Hosts", Intent::Hosts, KeyCode::F(3)));
    }
    if !dialog.connecting && matches!(dialog.method, Method::Key) {
        actions.push(Action::custom(
            "F4 Browse keys",
            Intent::Browse,
            KeyCode::F(4),
        ));
    }
    actions.push(cancel);
    let title = if editing {
        "Manage SSH host"
    } else if dialog.pane == 0 {
        "Connect to SSH · Left pane"
    } else {
        "Connect to SSH · Right pane"
    };
    let selected = match dialog.focus {
        Field::Button(index) => Some(index),
        _ => None,
    };
    (title, actions, selected)
}

fn search_field(dialog: &Dialog) -> Option<Row<Field>> {
    if let Some(search) = &dialog.hosts {
        return Some(query_row(search));
    }
    match &dialog.picker {
        Some(Picker::Search(search)) => Some(query_row(search)),
        _ => None,
    }
}

fn query_row<T>(search: &Search<T>) -> Row<Field> {
    Row::field("Search", &search.query, Field::Search, true).editor(&search.editor)
}

fn rows(dialog: &Dialog, width: u16) -> Vec<Row<Field>> {
    if let Some(trust) = &dialog.trust {
        return trust_rows(trust, width);
    }
    if let Some(search) = &dialog.hosts {
        return hosts::rows(search, width);
    }
    if let Some(picker) = &dialog.picker {
        return picker_rows(picker, width);
    }
    if dialog.duplicate_pending {
        return prose("Reading OpenSSH connection settings…", Role::Muted, width);
    }
    if let Some(Management::Remove(entry)) = &dialog.management {
        return removal_rows(entry, width);
    }
    if dialog.session_menu {
        return match &dialog.connected {
            Some(endpoint) => prose(&format!("Connected to {endpoint}"), Role::Value, width),
            None => prose("Connected over SSH", Role::Value, width),
        };
    }
    if dialog.connecting {
        return prose(
            "Verifying the host and opening the remote directory…",
            Role::Value,
            width,
        );
    }
    form_rows(dialog, width)
}

fn removal_rows(entry: &Entry, width: u16) -> Vec<Row<Field>> {
    let location = if entry.section == Section::Recent {
        "recent history"
    } else {
        "saved hosts"
    };
    prose(
        &format!("Remove {} from {location}?", entry.host.label(false)),
        Role::Warning,
        width,
    )
}

fn form_rows(dialog: &Dialog, width: u16) -> Vec<Row<Field>> {
    let mut rows: Vec<_> = dialog
        .fields()
        .iter()
        .flat_map(|&field| row(dialog, field, width).wrap(width))
        .collect();
    rows.push(Row::plain(""));
    let (text, role) = match dialog.error {
        Some(error) => (error, Role::Warning),
        None => (
            "Tab moves between fields and buttons. Left and Right choose authentication.",
            Role::Muted,
        ),
    };
    rows.extend(prose(text, role, width));
    if let Some(note) = &dialog.draft_note {
        rows.extend(prose(note, Role::Warning, width));
    }
    rows
}

fn trust_rows(trust: &crate::ssh::dialog::Challenge, width: u16) -> Vec<Row<Field>> {
    let mut rows = prose(
        "This host is new. Compare the fingerprint with one from a trusted source.",
        Role::Value,
        width,
    );
    // A long host identity or fingerprint is kept in full, even in a narrow terminal.
    for value in [
        &trust.endpoint,
        &trust.identity,
        &trust.algorithm,
        &trust.fingerprint,
    ] {
        rows.extend(
            super::text::wrap_value(&super::clean(value), usize::from(width))
                .into_iter()
                .map(|line| Row::styled(line, Role::Key)),
        );
    }
    rows
}

fn picker_rows(picker: &Picker, width: u16) -> Vec<Row<Field>> {
    let Picker::Search(search) = picker else {
        return prose("Searching ~/.ssh…", Role::Muted, width);
    };
    result_rows(
        search,
        "No matching private keys. Press Esc to enter a path.",
        width,
    )
}

fn result_rows<T>(search: &Search<T>, empty: &str, width: u16) -> Vec<Row<Field>> {
    let mut rows: Vec<_> = search
        .matches()
        .enumerate()
        .map(|(index, (_, label))| result_row(label, index, search.selected, width))
        .collect();
    if rows.is_empty() {
        rows = prose(empty, Role::Muted, width);
    }
    rows
}

fn result_row(label: &str, index: usize, highlight: usize, width: u16) -> Row<Field> {
    let selected = index == highlight;
    let mut row = Row::styled(
        format!("{} {label}", if selected { "›" } else { " " }),
        if selected { Role::Cursor } else { Role::Value },
    )
    .single_line();
    row.field = Some(Field::Result(index));
    row.wrap(width).pop().expect("single line")
}

fn prose(text: &str, role: Role, width: u16) -> Vec<Row<Field>> {
    super::text::wrap_words(text, usize::from(width))
        .into_iter()
        .map(|line| Row::styled(line, role))
        .collect()
}

fn start(dialog: &Dialog, shell: &modal::Layout<Intent>, rows: &[Row<Field>]) -> usize {
    let focused = match &dialog.picker {
        Some(Picker::Search(search)) => Field::Result(search.selected),
        _ => dialog
            .hosts
            .as_ref()
            .map_or(dialog.focus, |search| Field::Result(search.selected)),
    };
    let focus = rows
        .iter()
        .position(|row| row.field == Some(focused))
        .unwrap_or(0);
    focus.min(shell.scroll_limit(rows.len()))
}

fn row(dialog: &Dialog, field: Field, width: u16) -> Row<Field> {
    let field_row = |label, value| labelled_row(dialog.focus == field, width, field, label, value);
    match field {
        Field::Name => {
            let (name, editor) = managed_name(dialog);
            field_row("Name", name).editor(editor)
        }
        Field::Endpoint if dialog.endpoint.is_empty() => {
            field_row("SSH host", "user@host[:port]").placeholder()
        }
        Field::Endpoint => field_row("SSH host", &dialog.endpoint).editor(&dialog.editors[0]),
        Field::Method => field_row("Authentication", &format!("‹ {} ›", dialog.method.label())),
        Field::Identity => field_row("Private key", &dialog.identity).editor(&dialog.editors[1]),
        Field::Secret => {
            let label = if matches!(dialog.method, Method::Key) {
                "Passphrase"
            } else {
                "Password"
            };
            field_row(label, &"*".repeat(dialog.secret_text().chars().count()))
        }
        _ => unreachable!("connection form field"),
    }
}

fn labelled_row(focused: bool, width: u16, field: Field, label: &str, value: &str) -> Row<Field> {
    let marker = if focused { "›" } else { " " };
    Row::field(&format!("{marker} {label}"), value, field, focused).label_width(if width >= 34 {
        19
    } else {
        0
    })
}

fn managed_name(dialog: &Dialog) -> (&str, &crate::editor::Editor) {
    let Some(Management::Edit { name, editor, .. }) = &dialog.management else {
        unreachable!("managed host form")
    };
    (name, editor)
}

impl Layout {
    pub(crate) fn help(&self) -> Option<Rect> {
        self.shell.help
    }

    pub(crate) fn buttons(&self) -> impl Iterator<Item = usize> + '_ {
        self.shell
            .actions
            .iter()
            .filter(|region| region.action.enabled)
            .map(|region| region.index)
    }

    pub(crate) fn action(&self, index: usize) -> Option<Intent> {
        self.shell
            .actions
            .iter()
            .find(|region| region.index == index && region.action.enabled)
            .map(|region| region.action.intent)
    }

    pub(crate) fn click(&self, dialog: &mut Dialog, column: u16, row: u16) -> Option<Intent> {
        let point = Position::new(column, row);
        if self.shell.close.is_some_and(|area| area.contains(point)) {
            return Some(Intent::Cancel);
        }
        if self.shell.body.contains(point)
            && let Some(field) = self
                .rows
                .get(usize::from(row - self.shell.body.y))
                .and_then(|row| row.field)
        {
            if let Field::Result(index) = field {
                return Some(Intent::Pick(index));
            }
            if dialog.focus == field && field == Field::Method {
                dialog.change_method(1);
            }
            dialog.focus = field;
        }
        self.shell.hit(column, row).copied()
    }
}

pub(crate) fn render(frame: &mut Frame, layout: &Layout, theme: &Theme) {
    let shell = &layout.shell;
    modal::render_measured(frame, shell, layout.title, theme, Role::Header);
    if let Some(query) = &layout.query {
        frame.render_widget(
            Paragraph::new(query.line(shell.pinned.width, theme)),
            shell.pinned,
        );
    }
    for (i, row) in layout.rows.iter().enumerate() {
        let area = Rect::new(shell.body.x, shell.body.y + i as u16, shell.body.width, 1);
        frame.render_widget(Paragraph::new(row.line(area.width, theme)), area);
    }
    modal::actions::render(frame, shell, theme, layout.selection);
}

pub(crate) fn cursor(layout: &Layout) -> Option<Cursor> {
    if let Some(query) = &layout.query {
        return row_cursor(query, layout.shell.pinned, 0);
    }
    layout
        .rows
        .iter()
        .enumerate()
        .find_map(|(i, row)| row_cursor(row, layout.shell.body, i as u16))
}

fn row_cursor(row: &Row<Field>, area: Rect, offset: u16) -> Option<Cursor> {
    if area.height == 0 {
        return None;
    }
    let (x, overwrite) = row.cursor(area.width)?;
    Some(Cursor {
        position: Position::new(area.x + x, area.y + offset),
        overwrite,
    })
}

#[cfg(test)]
mod tests;
