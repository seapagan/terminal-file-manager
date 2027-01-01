#[path = "metadata.rs"]
mod metadata;
mod relative;

use super::*;
use crate::app::{NavigationTarget, PatternMode, PatternOperation, PatternSelection};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

const AREA: Rect = Rect::new(0, 0, 80, 24);

fn key(c: &mut Controller, key: KeyCode) -> Vec<Request> {
    let g = ui::geometry(&c.app, AREA);
    c.handle(
        Event::Key(KeyEvent::new(key, KeyModifiers::NONE)),
        &g,
        Default::default(),
    )
}

pub(super) fn click(c: &mut Controller, g: &ui::Geometry, area: Rect) -> Vec<Request> {
    c.handle(
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: area.x,
            row: area.y,
            modifiers: KeyModifiers::NONE,
        }),
        g,
        Default::default(),
    )
}

#[test]
fn shortened_ssh_header_and_picker_send_exact_ancestor_bytes() {
    let mut app = remote_app();
    let path: SftpString = b"/raw-\xff/long-directory-with-a-back\\slash/leaf"
        .as_slice()
        .into();
    app.install_remote_rows(1, path, Vec::new());
    let mut c = controller(app);
    let mut terminal = Terminal::new(TestBackend::new(AREA.width, AREA.height)).unwrap();
    let mut g = ui::geometry(&c.app, AREA);
    terminal
        .draw(|frame| {
            g = ui::render(
                frame,
                &c.app,
                &Theme::new(colored_text::ColorLevel::NoColor),
            );
        })
        .unwrap();
    let ellipsis = g
        .path_controls
        .iter()
        .find(|control| control.pane == 1 && control.target.is_none())
        .unwrap();
    assert_eq!(
        terminal.backend().buffer()[(ellipsis.area.x, ellipsis.area.y)].symbol(),
        "…"
    );
    assert!(click(&mut c, &g, ellipsis.area).is_empty());
    let g = ui::geometry(&c.app, AREA);
    let ancestor = NavigationTarget::Sftp(b"/raw-\xff".as_slice().into());
    let control = g
        .path_picker
        .as_ref()
        .unwrap()
        .controls
        .iter()
        .find(|(control, _)| control.target.as_ref() == Some(&ancestor))
        .unwrap();
    let requests = click(&mut c, &g, control.0.area);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].kind,
        RequestKind::SftpListing(b"/raw-\xff".as_slice().into())
    );
    assert!(requests[0].native_path().is_none());
    assert!(c.app.path_picker.is_none());
}

#[test]
fn ssh_header_preserves_the_unicode_leaf_and_connection_state_within_its_border() {
    let mut app = App::new("/local".into());
    app.install_remote_rows(
        1,
        "/long-parent/another-parent/界e\u{301}".into(),
        Vec::new(),
    );
    app.active = 1;
    for (state, suffix) in [
        (Link::Online, ""),
        (Link::Reconnecting, " [reconnecting]"),
        (Link::Disconnected, " [disconnected]"),
        (Link::Stale, " [stale]"),
    ] {
        app.ssh_unavailable(1, state);
        let header = remote_header(&app, 40);
        assert!(header.starts_with("> SSH files "), "{header:?}");
        assert!(
            header
                .trim_end_matches('═')
                .ends_with(&format!("…/界 e\u{301}{suffix}")),
            "{header:?}"
        );
    }
    app.ssh_unavailable(1, Link::Reconnecting);
    assert_eq!(remote_header(&app, 15), "[reconnecting");
}

fn remote_header(app: &App, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
    let theme = Theme::new(colored_text::ColorLevel::NoColor);
    let mut pane = Rect::default();
    terminal
        .draw(|frame| pane = ui::render(frame, app, &theme).panes[1].unwrap())
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(pane.x, pane.y)].symbol(), "╔");
    assert_eq!(buffer[(pane.right() - 1, pane.y)].symbol(), "╗");
    (pane.x + 1..pane.right() - 1)
        .map(|column| buffer[(column, pane.y)].symbol())
        .collect()
}

#[test]
fn header_parent_keeps_cursor_and_old_hits_expire_on_same_path_replacement() {
    let mut app = remote_app();
    let path: SftpString = b"/name-\xff".as_slice().into();
    app.install_remote_rows(1, path.clone(), Vec::new());
    let mut c = controller(app);
    let g = ui::geometry(&c.app, AREA);
    let root = g
        .path_controls
        .iter()
        .find(|control| control.pane == 1 && control.text == "/")
        .unwrap()
        .area;
    let request = click(&mut c, &g, root).pop().unwrap();
    assert!(c.app.complete_sftp(&request, Ok(vec![directory()])));
    assert_eq!(
        c.app.panes[1].current().unwrap().remote_path(),
        Some(path.as_bytes())
    );

    c.app.install_remote_rows(1, path.clone(), Vec::new());
    let current = ui::geometry(&c.app, AREA);
    c.dispatch(Action::FullPath, &current);
    assert!(c.app.path_picker.is_some());
    c.app.install_remote_rows(1, path, Vec::new());
    assert!(c.app.path_picker.is_none());
    assert!(click(&mut c, &current, root).is_empty());
}

fn clipboard_app() -> App {
    let mut app = remote_app();
    let metadata = FileAttributes {
        permissions: Some(0o100644),
        size: Some(42),
        uid: Some(1002),
        gid: Some(1003),
        ..Default::default()
    };
    app.install_remote_rows(
        1,
        REMOTE_PATH.into(),
        vec![
            entry(b"a-%\xff.txt", metadata.clone(), 0),
            entry(b"b.txt", metadata.clone(), 1),
            entry(b".hidden.txt", metadata, 2),
        ],
    );
    app.identify_sftp(
        1,
        crate::ssh::endpoint::Endpoint::parse("user@domain@[::1]:2222").unwrap(),
        ssh_identity(),
    );
    app
}

fn ssh_identity() -> crate::ssh::FilesystemIdentity {
    crate::ssh::FilesystemIdentity {
        host_key: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
            .parse()
            .unwrap(),
        authentication: crate::ssh::Authentication::Password,
    }
}

fn press(c: &mut Controller, keys: &str) {
    for ch in keys.chars() {
        assert!(key(c, KeyCode::Char(ch)).is_empty());
    }
}

fn copy(c: &mut Controller, keys: &str) -> Result<String, String> {
    press(c, keys);
    c.path_copy_request.take().unwrap().prepare()
}

#[test]
fn ssh_copy_uses_visible_marks_and_lossless_endpoint_qualified_references() {
    let mut c = controller(clipboard_app());
    c.app.panes[1].select_all();
    assert!(
        copy(&mut c, "ymf")
            .unwrap_err()
            .contains("Choose u (SFTP URL)")
    );
    let text = copy(&mut c, "ymu").unwrap();
    assert_eq!(
        text,
        concat!(
            "sftp://user%40domain@[::1]:2222/remote-%FF/a-%25%FF.txt\n",
            "sftp://user%40domain@[::1]:2222/remote-%FF/b.txt",
        )
    );
    assert!(copy(&mut c, "ymn").unwrap_err().contains("Unicode"));
    assert_eq!(
        copy(&mut c, "ycu").unwrap(),
        "sftp://user%40domain@[::1]:2222/remote-%FF"
    );
    assert!(c.app.panes[1].marks.is_empty());
    assert!(c.app.panes[1].eligible().is_empty());
}

#[test]
fn ssh_full_path_and_default_copy_literal_absolute_paths() {
    let mut app = remote_app();
    app.install_remote_rows(
        1,
        "/remote space".into(),
        vec![Entry::from_sftp_metadata(
            "/remote space/100% café.txt".into(),
            "100% café.txt".into(),
            FileAttributes::default(),
            0,
        )],
    );
    let mut c = controller(app);
    c.app.panes[1].focus_row(1);
    assert_eq!(copy(&mut c, "yhf").unwrap(), "/remote space/100% café.txt");

    key(&mut c, KeyCode::Char('y'));
    key(&mut c, KeyCode::Char('c'));
    let choices = &c.app.footer_workflow.as_ref().unwrap().stage().choices;
    assert!(
        choices
            .iter()
            .any(|choice| choice.id == "sftp-url" && choice.key == 'u')
    );
    assert!(
        choices
            .iter()
            .any(|choice| choice.id == "relative" && choice.disabled.is_none())
    );
    key(&mut c, KeyCode::Enter);
    assert_eq!(
        c.path_copy_request.take().unwrap().prepare().unwrap(),
        "/remote space"
    );
}

#[test]
fn ssh_selection_uses_raw_names_and_copy_respects_filters() {
    let mut c = controller(clipboard_app());
    let pane = &mut c.app.panes[1];
    let mut pattern = PatternSelection::new(pane, 1);
    pattern.set_mode(PatternMode::Regex);
    pattern.set_expression(r"(?-u:\xFF)\.txt$".into());
    assert_eq!(
        pattern.apply(pane, PatternOperation::Mark).unwrap().matches,
        1
    );
    pane.move_cursor(1, 20);
    pane.extend_range(1, 20);
    assert_eq!(pane.selection_counts().visible, 2);
    pane.set_filter("b.txt".into());
    assert_eq!(pane.selection_counts().filtered, 1);
    assert_eq!(copy(&mut c, "ymn").unwrap(), "b.txt");
}

#[test]
fn ssh_metadata_uses_cached_listing_and_clears_on_parent_focus() {
    let mut c = controller(clipboard_app());
    c.app.panes[1].focus_row(1);
    let g = ui::geometry(&c.app, AREA);
    assert!(c.dispatch(Action::Metadata, &g).is_empty());
    assert!(c.app.popup);
    let request = c.app.request_metadata(1).unwrap();
    assert!(request.native_path().is_none());
    let entry = c.app.details[1].entry.as_ref().unwrap();
    assert_eq!(entry.size, Some(42));
    assert_eq!(entry.owner_display(Default::default()), "1002:1003");
    let mut terminal = Terminal::new(TestBackend::new(100, 38)).unwrap();
    terminal
        .draw(|frame| {
            ui::render(
                frame,
                &c.app,
                &Theme::new(colored_text::ColorLevel::NoColor),
            );
        })
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("/remote-�/a-%�.txt"));
    assert!(text.contains("1002:1003"));
    assert!(text.contains("user@domain@[::1]:2222"));

    c.app.panes[1].focus_row(0);
    assert!(c.app.request_metadata(1).is_none());
    assert!(c.app.details[1].entry.is_none());
}

#[test]
fn ssh_extension_and_refresh_keep_marks_only_for_surviving_entries() {
    let mut c = controller(clipboard_app());
    let pane = &mut c.app.panes[1];
    pane.focus_row(1);
    pane.mark_extension(&[], true);
    assert_eq!(pane.selection_counts().visible, 2);
    pane.toggle_mark();
    assert_eq!(pane.selection_counts().visible, 1);
    pane.toggle_mark();
    let surviving = pane.current().unwrap().clone();
    let request = navigate(&mut c, Action::Refresh);
    assert!(c.app.complete_sftp(&request, Ok(vec![surviving])));
    assert_eq!(c.app.panes[1].selection_counts().visible, 1);
    c.app.panes[1].clear_visible();
    assert_eq!(c.app.panes[1].selection_counts().visible, 0);
    assert!(c.app.panes[1].marks.is_empty());
}
#[test]
fn save_refuses_remote_panes_and_preserves_the_existing_session() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::session::SessionStore {
        path: root.path().join("session.toml"),
    };
    let mut app = App::new(root.path().into());
    store.save(&app).unwrap();
    let before = std::fs::read(&store.path).unwrap();
    app.install_remote_rows(1, b"/remote".as_slice().into(), vec![]);
    assert_eq!(
        store.save(&app).unwrap_err(),
        "An SSH pane cannot be saved as a session"
    );
    assert_eq!(std::fs::read(&store.path).unwrap(), before);
}
