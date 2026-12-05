use super::*;
use crate::{
    color::Theme,
    fs::{self, IgnoreContext},
    input::{Action, Bindings, Controller},
    listing::Sort,
    settings::Settings,
    ui,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Cell, layout::Rect};
use russh_sftp::protocol::FileAttributes;

const REMOTE_PATH: &[u8] = b"/remote-\xff";

fn entry(name: &[u8], attrs: FileAttributes, order: usize) -> Entry {
    let mut path = REMOTE_PATH.to_vec();
    path.push(b'/');
    path.extend_from_slice(name);
    Entry::from_sftp_metadata(path.into(), name.into(), attrs, order)
}

fn local_app(root: &std::path::Path) -> App {
    let mut app = App::new(root.into());
    let snapshot = fs::list(root, &IgnoreContext::isolated(), &false.into()).unwrap();
    assert!(app.complete_listing(0, 1, Ok(snapshot)));
    app.panes[0].move_cursor(1, 20);
    app
}

fn row(app: &App) -> Vec<Cell> {
    let mut terminal = Terminal::new(TestBackend::new(108, 14)).unwrap();
    let theme = Theme::new(colored_text::ColorLevel::Ansi256);
    let mut pane = Rect::default();
    terminal
        .draw(|frame| {
            pane = ui::render(frame, app, &theme).panes[app.active].unwrap();
        })
        .unwrap();
    let y = pane.y + 2 + app.panes[app.active].row_index().unwrap() as u16;
    let buffer = terminal.backend().buffer();
    (pane.x + 1..pane.right() - 1)
        .map(|x| buffer[(x, y)].clone())
        .collect()
}

#[test]
fn remote_and_local_rows_render_identical_cells_for_equivalent_metadata() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"fixture").unwrap();
    let mut app = local_app(root.path());
    let remote = entry(
        b"file",
        FileAttributes {
            size: Some(2048),
            uid: Some(42),
            gid: Some(43),
            permissions: Some(0o100750),
            mtime: Some(1_700_000_000),
            ..Default::default()
        },
        0,
    );
    let local = &mut app.panes[0].entries[0];
    // Supply equivalent cached POSIX metadata on all hosts, including Windows.
    local.mode = Some(0o100750);
    local.modified = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
    local.size = Some(2048);
    local.executable = true;
    local.windows_attributes = None;
    local.owner = Some(crate::owner::Ownership {
        uid: 42,
        gid: 43,
        user: "42".into(),
        group: "43".into(),
    });
    app.panes[0].refilter();
    app.install_remote_rows(1, REMOTE_PATH.into(), vec![remote]);
    let local_row = row(&app);
    app.active = 1;
    assert_eq!(row(&app), local_row);
    app.panes[1].columns.owner = false;
    assert_ne!(row(&app), local_row);
}

#[test]
fn missing_remote_metadata_uses_the_shared_unavailable_cells() {
    let mut app = App::new("/local".into());
    let remote = entry(b"unknown", FileAttributes::default(), 0);
    app.install_remote_rows(1, REMOTE_PATH.into(), vec![remote]);
    app.active = 1;
    let entry = app.panes[1].current().unwrap();
    assert_eq!(entry.kind, fs::EntryKind::Unknown);
    assert!(entry.identity.is_none());
    assert!(entry.created.is_none());
    assert!(entry.accessed.is_none());
    let rendered: String = row(&app).iter().map(Cell::symbol).collect();
    assert!(rendered.contains("?  unknown"));
    assert_eq!(rendered.matches("unavailable").count(), 4, "{rendered}");
}

#[test]
fn raw_remote_names_distinguish_equal_display_text_through_sort_and_filter() {
    let mut app = App::new("/local".into());
    app.install_remote_rows(
        1,
        REMOTE_PATH.into(),
        vec![
            entry(b"name-\xff", FileAttributes::default(), 0),
            entry(b"name-\xfe", FileAttributes::default(), 1),
        ],
    );
    let pane = &mut app.panes[1];
    assert_eq!(pane.remote_path(), Some(REMOTE_PATH));
    assert_eq!(pane.entries[0].name, pane.entries[1].name);
    pane.move_cursor(1, 1);
    assert_eq!(pane.scroll, 2);
    assert_eq!(
        pane.current().unwrap().remote_name(),
        Some(b"name-\xff".as_slice())
    );
    pane.set_filter("ame".into());
    pane.sort.sort = Sort::Unsorted;
    pane.resort();
    assert_eq!(pane.cursor_index(), Some(0));
    let selected = pane.current().unwrap();
    assert_eq!(
        selected.remote_path(),
        Some(b"/remote-\xff/name-\xff".as_slice())
    );
    assert!(selected.native_path().is_none());
}

#[test]
fn remote_rows_cannot_dispatch_native_work_and_local_navigation_still_works() {
    let root = tempfile::tempdir().unwrap();
    let child = root.path().join("subdir");
    std::fs::create_dir(&child).unwrap();
    let mut app = local_app(root.path());
    app.dual = true;
    app.install_remote_rows(
        1,
        REMOTE_PATH.into(),
        vec![entry(
            b"subdir",
            FileAttributes {
                permissions: Some(0o040750),
                ..Default::default()
            },
            0,
        )],
    );
    let mut controller = Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    );
    let geometry = ui::geometry(&controller.app, Rect::new(0, 0, 167, 20));
    assert!(geometry.panes.iter().all(Option::is_some));
    assert!(
        geometry
            .path_controls
            .iter()
            .filter(|control| control.pane == 1)
            .all(|control| control.source.native_path().is_none())
    );
    controller.dispatch(Action::FocusPane, &geometry);
    assert_remote_actions_blocked(&mut controller, &geometry);
    controller.dispatch(Action::FocusPane, &geometry);
    controller.dispatch(Action::MoveQuick, &geometry);
    assert!(controller.app.operations.outbox.is_empty());
    let requests = controller.dispatch(Action::Enter, &geometry);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].pane, 0);
    assert_eq!(*requests[0].local_path(), child);
}

fn assert_remote_actions_blocked(controller: &mut Controller, geometry: &ui::Geometry) {
    assert_eq!(controller.app.active, 1);
    for action in [
        Action::Count,
        Action::CreateFile,
        Action::Delete,
        Action::CopyQuick,
        Action::SaveQuit,
    ] {
        assert!(
            controller.dispatch(action, geometry).is_empty(),
            "{action:?}"
        );
    }
    assert!(controller.app.operations.dialog.is_none());
    assert!(controller.app.operations.outbox.is_empty());
    assert!(!controller.quit);
    assert!(controller.app.panes[1].eligible().is_empty());
    let request = controller.app.request_metadata(1).unwrap();
    assert!(request.native_path().is_none());
    assert!(matches!(request.kind, RequestKind::SftpMetadata(_)));
}

fn remote_app() -> App {
    let mut app = App::new("/local".into());
    app.dual = true;
    app.install_remote_rows(1, b"/".as_slice().into(), vec![directory()]);
    app.active = 1;
    app
}

fn directory() -> Entry {
    Entry::from_sftp_metadata(
        b"/name-\xff".as_slice().into(),
        b"name-\xff".as_slice().into(),
        FileAttributes {
            permissions: Some(0o040755),
            ..Default::default()
        },
        0,
    )
}

fn controller(app: App) -> Controller {
    Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    )
}

fn navigate(c: &mut Controller, action: Action) -> Request {
    let geometry = ui::geometry(&c.app, Rect::new(0, 0, 140, 22));
    let mut requests = c.dispatch(action, &geometry);
    assert_eq!(requests.len(), 1);
    let request = requests.pop().unwrap();
    assert!(request.native_path().is_none());
    request
}

#[test]
fn navigates_raw_child_parent_and_history_with_cursor_restoration() {
    let mut c = controller(remote_app());
    assert!(c.app.parent().is_none());
    let child = navigate(&mut c, Action::Enter);
    assert_eq!(
        child.kind,
        RequestKind::SftpListing(b"/name-\xff".as_slice().into())
    );
    assert!(c.app.complete_sftp(&child, Ok(vec![])));
    assert!(c.app.panes[1].parent_focused());

    let parent = navigate(&mut c, Action::Enter);
    assert_eq!(
        parent.kind,
        RequestKind::SftpListing(b"/".as_slice().into())
    );
    assert!(c.app.complete_sftp(&parent, Ok(vec![directory()])));
    assert_eq!(
        c.app.panes[1].current().unwrap().remote_name(),
        Some(b"name-\xff".as_slice())
    );

    let back = navigate(&mut c, Action::Back);
    assert_eq!(back.kind, child.kind);
    assert!(c.app.complete_sftp(&back, Ok(vec![])));
    assert!(c.app.panes[1].parent_focused());
    let forward = navigate(&mut c, Action::Forward);
    assert_eq!(forward.kind, parent.kind);
    assert!(c.app.complete_sftp(&forward, Ok(vec![directory()])));
    let refresh = navigate(&mut c, Action::Refresh);
    assert_eq!(refresh.kind, parent.kind);
    assert!(c.app.complete_sftp(&refresh, Ok(vec![directory()])));
    assert_eq!(
        c.app.panes[1].current().unwrap().remote_path(),
        Some(b"/name-\xff".as_slice())
    );
}

#[test]
fn newest_navigation_wins_and_failure_retains_listing_and_notifies() {
    let mut c = controller(remote_app());
    let obsolete = navigate(&mut c, Action::Enter);
    let newest = navigate(&mut c, Action::Enter);
    assert!(!c.app.complete_sftp(&obsolete, Err("obsolete".into())));
    assert!(c.app.notifications.history.is_empty());
    assert!(
        c.app
            .complete_sftp(&newest, Err("Permission denied".into()))
    );
    assert_eq!(c.app.panes[1].remote_path(), Some(b"/".as_slice()));
    assert!(c.app.panes[1].current().is_some());
    let notice = c.app.notifications.history.last().unwrap();
    assert!(notice.text.contains("Permission denied"));
    assert!(c.app.history(false).is_none());
    assert!(!c.app.complete_sftp(&newest, Ok(vec![])));
}

#[test]
fn remote_double_click_uses_the_same_navigation_action() {
    use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut c = controller(remote_app());
    let geometry = ui::geometry(&c.app, Rect::new(0, 0, 140, 22));
    let pane = geometry.panes[1].unwrap();
    let click = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pane.x + 2,
        row: pane.y + 2,
        modifiers: KeyModifiers::NONE,
    });
    assert!(
        c.handle(click.clone(), &geometry, std::time::Duration::ZERO)
            .is_empty()
    );
    let requests = c.handle(click, &geometry, std::time::Duration::from_millis(1));
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].kind,
        RequestKind::SftpListing(b"/name-\xff".as_slice().into())
    );
}

#[test]
fn file_link_activation_finishes_like_a_local_file_without_navigating() {
    let mut app = remote_app();
    app.panes[1].entries[0].kind = fs::EntryKind::Link;
    let mut c = controller(app);
    let request = navigate(&mut c, Action::Enter);
    assert_eq!(
        request.kind,
        RequestKind::SftpActivate(b"/name-\xff".as_slice().into())
    );
    assert!(c.app.complete_sftp_file(&request));
    assert!(!c.app.complete_sftp_file(&request));
    assert!(
        c.app
            .status
            .contains("The file viewer is not available yet.")
    );
    assert_eq!(c.app.panes[1].remote_path(), Some(b"/".as_slice()));
    assert_eq!(
        c.app.panes[1].current().unwrap().remote_name(),
        Some(b"name-\xff".as_slice())
    );
    assert!(c.app.history(false).is_none());
    assert!(c.app.notifications.history.is_empty());
}

#[test]
fn latest_listing_installs_after_two_requests_are_superseded() {
    let mut c = controller(remote_app());
    let first = navigate(&mut c, Action::Enter);
    let second = navigate(&mut c, Action::Enter);
    let latest = navigate(&mut c, Action::Enter);

    assert!(!c.app.complete_sftp(&first, Err("obsolete".into())));
    assert!(c.app.complete_sftp(&latest, Ok(vec![])));
    assert!(!c.app.complete_sftp(&second, Ok(vec![directory()])));
    assert_eq!(c.app.panes[1].remote_path(), Some(b"/name-\xff".as_slice()));
    assert!(c.app.panes[1].entries.is_empty());
    assert!(c.app.notifications.history.is_empty());
}

#[test]
fn leaving_a_replaced_ssh_pane_restores_its_own_local_directory() {
    let root = tempfile::tempdir().unwrap();
    let left = root.path().join("left");
    let right = root.path().join("right");
    let mut app = App::with_locations([left.clone(), right]);
    app.panes[0].set_filter("local filter".into());

    app.install_remote_rows(0, b"/first".as_slice().into(), vec![]);
    app.install_remote_rows(1, b"/opposite".as_slice().into(), vec![]);
    app.install_remote_rows(0, b"/replacement".as_slice().into(), vec![]);
    let obsolete = app
        .request_remote_entry(0, b"/obsolete".as_slice().into())
        .unwrap();
    let opposite = app
        .request_remote_entry(1, b"/still-open".as_slice().into())
        .unwrap();

    let refresh = app.leave_sftp(0).unwrap();
    assert_eq!(refresh.pane, 0);
    assert_eq!(refresh.native_path(), Some(&left));
    assert_eq!(app.panes[0].local_path(), &left);
    assert_eq!(app.panes[0].filter, "local filter");
    assert!(refresh.generation > obsolete.generation);
    assert!(!app.complete_sftp(&obsolete, Ok(Vec::new())));
    assert!(app.complete_sftp(&opposite, Ok(Vec::new())));
    assert_eq!(app.panes[1].remote_path(), Some(b"/still-open".as_slice()));
}

#[test]
fn ssh_pane_borders_and_footer_follow_focus_at_each_colour_depth() {
    use crate::color::Role;
    use colored_text::ColorLevel;
    use ratatui::style::Color;

    let mut app = App::new("/local".into());
    app.install_remote_rows(1, REMOTE_PATH.into(), Vec::new());
    app.dual = true;
    app.panes[1].error = Some("SSH listing error".into());
    let configured = Settings::parse("ssh_pane_border = '#c060d0'").unwrap();
    for level in [
        ColorLevel::NoColor,
        ColorLevel::Ansi16,
        ColorLevel::Ansi256,
        ColorLevel::TrueColor,
    ] {
        let default = Theme::new(level);
        let mut theme = Theme::new(level);
        theme.apply_settings(&configured).unwrap();
        let default_ssh = (level != ColorLevel::NoColor).then_some(Color::LightGreen);
        assert_eq!(default.style(Role::SshPaneBorder).fg, default_ssh);
        assert_eq!(
            theme.style(Role::SshPaneBorder).fg,
            theme.resolve("#c060d0").unwrap()
        );
        for role in [Role::Status, Role::Header, Role::InactivePaneBorder] {
            assert_eq!(theme.style(role), default.style(role));
        }
        for active in [0, 1] {
            app.active = active;
            assert_pane_chrome(&app, &theme);
        }
    }
}

fn assert_pane_chrome(app: &App, theme: &Theme) {
    use crate::color::Role;
    use ratatui::style::Color;

    let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
    let mut panes = [None, None];
    terminal
        .draw(|frame| panes = ui::render(frame, app, theme).panes)
        .unwrap();
    let buffer = terminal.backend().buffer();
    let [left, right] = panes.map(Option::unwrap);
    let inactive = Role::InactivePaneBorder;
    let (local, ssh) = if app.active == 0 {
        (Role::Header, inactive)
    } else {
        (inactive, Role::SshPaneBorder)
    };
    for (area, glyph, role) in [(left, "┌", local), (right, "╔", ssh)] {
        let corner = &buffer[(area.x, area.y)];
        assert_eq!(corner.symbol(), glyph);
        assert_eq!(corner.fg, theme.style(role).fg.unwrap_or(Color::Reset));
    }
    let line = |area: Rect, y| -> String {
        (area.x..area.right())
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    };
    for (id, area, corner, title) in [
        (0, left, "┌", "/local"),
        (1, right, "╔", "SSH read-only /remote-�"),
    ] {
        let marker = if app.active == id { "> " } else { "  " };
        assert!(line(area, area.y).starts_with(&format!("{corner}{marker}{title}")));
    }
    assert!(line(right, right.bottom() - 1).contains("SSH · Alt+s Manage"));
    assert!(line(right, right.bottom() - 2).contains("SSH listing error"));
    assert!(!line(left, left.bottom() - 1).contains("SSH ·"));
}

#[test]
fn ssh_pane_border_setting_validates_and_round_trips() {
    assert!(
        Settings::parse("ssh_pane_border = 'invalid'")
            .unwrap_err()
            .contains("ssh_pane_border")
    );
    let settings = Settings::parse("ssh_pane_border = '#c060d0'").unwrap();
    let saved = toml::to_string(&settings).unwrap();
    assert_eq!(
        Settings::parse(&saved).unwrap().ssh_pane_border,
        settings.ssh_pane_border
    );
}

mod layout;
mod parity;

#[test]
fn recovery_preserves_pane_state_and_rejects_a_result_from_the_lost_connection() {
    let mut app = remote_app();
    let child_path = b"/name-\xff".as_slice();
    let child = app.request_remote_entry(1, child_path.into()).unwrap();
    assert!(app.complete_sftp(
        &child,
        Ok(vec![entry(b"keep", FileAttributes::default(), 0)])
    ));
    app.panes[1].set_filter("keep".into());
    app.panes[1].move_cursor(1, 12);
    let cursor = app.panes[1]
        .current()
        .unwrap()
        .remote_name()
        .unwrap()
        .to_owned();
    let obsolete = app.remote_refresh(1).unwrap();
    app.ssh_unavailable(1, Link::Reconnecting);
    assert!(!app.complete_sftp(&obsolete, Ok(vec![])));
    assert!(app.request_sftp_ignore(1).is_none());
    assert!(app.remote_history(false).is_none());
    assert_eq!(app.panes[1].filter, "keep");

    let refresh = app.refresh_recovered_ssh(1).unwrap();
    assert_eq!(refresh.kind.sftp_path().unwrap().as_bytes(), child_path);
    assert!(app.complete_sftp(&refresh, Err("No such file".into())));
    assert_eq!(app.panes[1].ssh_link().unwrap().suffix(), " [stale]");
    assert_eq!(
        app.panes[1].current().unwrap().remote_name(),
        Some(cursor.as_slice())
    );

    let back = app.remote_history(false).unwrap();
    assert!(app.complete_sftp(&back, Ok(vec![directory()])));
    assert_eq!(app.panes[1].ssh_link().unwrap().suffix(), "");
}

#[test]
fn narrow_ssh_pane_headers_keep_the_disconnection_label_visible() {
    let mut app = remote_app();
    app.dual = false;
    app.ssh_unavailable(1, Link::Disconnected);
    let mut terminal = Terminal::new(TestBackend::new(28, 14)).unwrap();
    let theme = Theme::new(colored_text::ColorLevel::NoColor);
    terminal
        .draw(|frame| {
            ui::render(frame, &app, &theme);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let header = (0..28).map(|x| buffer[(x, 0)].symbol()).collect::<String>();
    assert!(header.contains("[disconnected]"), "{header}");
}
