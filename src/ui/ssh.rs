//! SSH connection, private-key search and host confirmation share the modal shell.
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
    let fits = shell.body.width > 0 && rows <= usize::from(shell.body.height);
    let trust_visible = dialog.trust.is_some() && fits && shell.actions.len() == 3;
    let hide_removal = matches!(dialog.management, Some(Management::Remove(_)))
        && (!fits || shell.actions.len() < 2);
    let hide_save = hide_removal || dialog.draft_note.is_some() && !fits;
    for region in &mut shell.actions {
        match region.action.intent {
            Intent::Trust(_) if !trust_visible => region.action.enabled = false,
            Intent::SaveHost if hide_save => region.action.enabled = false,
            _ => {}
        }
    }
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
        return host_rows(search, width);
    }
    if let Some(picker) = &dialog.picker {
        return picker_rows(picker, width);
    }
    if dialog.duplicate_pending {
        return prose("Reading OpenSSH connection settings…", Role::Muted, width);
    }
    if let Some(Management::Remove(entry)) = &dialog.management {
        let location = if entry.section == Section::Recent {
            "recent history"
        } else {
            "saved hosts"
        };
        return prose(
            &format!("Remove {} from {location}?", entry.host.label(false)),
            Role::Warning,
            width,
        );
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

fn host_rows(search: &Search<Entry>, width: u16) -> Vec<Row<Field>> {
    let mut rows = Vec::new();
    let mut current = None;
    for (index, (entry, label)) in search.matches().enumerate() {
        if current != Some(entry.section) {
            rows.push(
                Row::styled(entry.section.title(), Role::Muted)
                    .single_line()
                    .wrap(width)
                    .pop()
                    .expect("one heading"),
            );
            current = Some(entry.section);
        }
        rows.push(result_row(
            &format!("  {label}"),
            index,
            search.selected,
            width,
        ));
    }
    if rows.is_empty() {
        return prose("No matching SSH hosts.", Role::Muted, width);
    }
    rows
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
    let focused = dialog.focus == field;
    let field_row = |label, value| {
        let marker = if focused { "›" } else { " " };
        Row::field(&format!("{marker} {label}"), value, field, focused)
            .label_width(if width >= 34 { 19 } else { 0 })
    };
    match field {
        Field::Name => {
            let Some(Management::Edit { name, editor, .. }) = &dialog.management else {
                unreachable!("managed host form")
            };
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
mod tests {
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
}
