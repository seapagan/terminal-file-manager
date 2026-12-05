use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend, layout::Rect};
use terminal_file_manager::{
    app::App,
    color::Theme,
    input::{Action, Bindings, Controller},
    settings::Settings,
    ui,
};

fn controller(path: &std::path::Path) -> Controller {
    let mut app = App::new(path.into());
    let snapshot = terminal_file_manager::fs::list(
        path,
        &terminal_file_manager::fs::IgnoreContext::isolated(),
        &false.into(),
    )
    .unwrap();
    app.complete_listing(0, 1, Ok(snapshot));
    Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    )
}

#[test]
fn parent_row_is_keyboard_accessible_and_never_a_filesystem_operand() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    std::fs::write(&file, "owned").unwrap();
    let mut c = controller(root.path());
    let g = ui::geometry(&c.app, Rect::new(0, 0, 100, 24));
    assert!(c.app.panes[0].parent_focused());
    c.dispatch(Action::Down, &g);
    assert_eq!(c.app.panes[0].current().unwrap().local_path(), &file);
    assert!(
        c.handle(
            Event::Key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE)),
            &g,
            Default::default(),
        )
        .is_empty()
    );
    assert!(
        c.app.panes[0].parent_focused(),
        "Home must focus virtual parent"
    );
    assert!(c.app.panes[0].current().is_none());
    c.dispatch(Action::Mark, &g);
    assert!(c.app.panes[0].marks.is_empty());
    assert!(c.app.panes[0].eligible().is_empty());
    assert_eq!(c.app.panes[0].entries.len(), 1);
    let requests = c.handle(
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        &g,
        Default::default(),
    );
    assert_eq!(*requests[0].local_path(), root.path().parent().unwrap());
}

#[test]
fn filtered_listing_keeps_parent_row_above_empty_and_loading_feedback() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), "owned").unwrap();
    let mut c = controller(root.path());
    c.app.panes[0].set_filter("absent".into());
    assert_eq!(c.app.panes[0].entries.len(), 1);
    assert!(c.app.panes[0].visible.is_empty());
    assert_empty_feedback(&c.app, "No matches — FILTER active");
    c.app.request_listing(0, root.path().into());
    assert_empty_feedback(&c.app, "Loading directory…");
}

#[test]
fn empty_directory_keeps_parent_row_above_empty_and_loading_feedback() {
    let root = tempfile::tempdir().unwrap();
    let mut c = controller(root.path());
    assert!(c.app.panes[0].entries.is_empty());
    assert_empty_feedback(&c.app, "No visible entries");
    c.app.request_listing(0, root.path().into());
    assert_empty_feedback(&c.app, "Loading directory…");
}

fn assert_empty_feedback(app: &App, message: &str) {
    for (width, height) in [(80, 24), (32, 10), (24, 10), (24, 9)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                ui::render(f, app, &Theme::new(colored_text::ColorLevel::NoColor));
            })
            .unwrap();
        let row = |y| {
            (1..width - 1)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect::<String>()
        };
        assert_eq!(row(2).trim(), "..", "{width}x{height}");
        if height == 9 {
            assert_eq!(row(3).trim(), "0 items", "Summary must remain unobscured");
        } else {
            let expected = clipped_cells(message, width - 2);
            assert_eq!(row(3).trim(), expected, "{width}x{height}");
        }
    }
}

fn clipped_cells(text: &str, cells: u16) -> String {
    let mut used = 0;
    ratatui::text::Line::raw(text)
        .styled_graphemes(ratatui::style::Style::default())
        .filter(|grapheme| ui::modal::width(grapheme.symbol) <= cells)
        .take_while(|grapheme| {
            used += ui::modal::width(grapheme.symbol);
            used <= cells
        })
        .map(|grapheme| grapheme.symbol)
        .collect()
}

#[test]
fn empty_feedback_clipping_keeps_wide_and_combining_graphemes_in_display_cells() {
    for (text, width, expected) in [
        ("界e\u{301}界", 1, "e\u{301}"),
        ("界e\u{301}界", 2, "界"),
        ("界e\u{301}界", 3, "界e\u{301}"),
        ("a界b", 2, "a"),
    ] {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(ratatui::widgets::Paragraph::new(text), f.area());
            })
            .unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert_eq!(
            rendered.trim_end(),
            expected.replace('界', "界 ").trim_end()
        );
        assert_eq!(clipped_cells(text, width), expected);
    }
}

fn mouse(
    c: &mut Controller,
    x: u16,
    y: u16,
    kind: crossterm::event::MouseEventKind,
) -> Vec<terminal_file_manager::app::Request> {
    let g = ui::geometry(&c.app, Rect::new(0, 0, 80, 24));
    c.handle(
        Event::Mouse(crossterm::event::MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }),
        &g,
        Default::default(),
    )
}

#[test]
fn clicking_a_header_ancestor_requests_its_native_path() {
    let root = tempfile::tempdir().unwrap();
    let ancestor = root.path().join("named-ancestor");
    let path = ancestor.join("child");
    std::fs::create_dir_all(&path).unwrap();
    let mut c = controller(&path);
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    let mut geometry = ui::geometry(&c.app, Rect::new(0, 0, 120, 24));
    terminal
        .draw(|frame| {
            geometry = ui::render(
                frame,
                &c.app,
                &Theme::new(colored_text::ColorLevel::NoColor),
            );
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(1, 0)].symbol(), ">");
    let hit = geometry
        .path_controls
        .iter()
        .find(|control| {
            control
                .target
                .as_ref()
                .and_then(|target| target.native_path())
                == Some(&ancestor)
        })
        .unwrap();
    let label: String = (hit.area.x..hit.area.right())
        .map(|x| buffer[(x, hit.area.y)].symbol())
        .collect();
    assert!(label.contains("named-ancestor"), "{label:?}");
    let requests = c.handle(
        Event::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: hit.area.x + 2,
            row: hit.area.y,
            modifiers: KeyModifiers::NONE,
        }),
        &geometry,
        Default::default(),
    );
    assert_eq!(requests.len(), 1);
    assert_eq!(*requests[0].local_path(), ancestor);
}

#[test]
fn ellipsis_opens_a_keyboard_picker_and_escape_captures_input() {
    let path = std::path::PathBuf::from(format!("/alpha/{}/leaf", "long".repeat(40)));
    let mut c = Controller::new(
        App::new(path.clone()),
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    );
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|f| {
            ui::render(f, &c.app, &Theme::new(colored_text::ColorLevel::NoColor));
        })
        .unwrap();
    let x = (0..80)
        .find(|x| terminal.backend().buffer()[(*x, 0)].symbol() == "…")
        .unwrap();
    mouse(
        &mut c,
        x,
        0,
        crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
    );
    assert!(c.app.path_picker.is_some());
    let g = ui::geometry(&c.app, Rect::new(0, 0, 80, 24));
    assert!(
        c.handle(
            Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)),
            &g,
            Default::default()
        )
        .is_empty()
    );
    assert!(!c.quit);
    c.handle(
        Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        &g,
        Default::default(),
    );
    assert!(c.app.path_picker.is_none());
    assert_eq!(*c.app.panes[0].local_path(), path);
}

#[test]
fn parent_single_click_focuses_and_double_click_uses_existing_parent_restoration() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let root = tempfile::tempdir().unwrap();
    let child = root.path().join("child");
    std::fs::create_dir(&child).unwrap();
    let mut c = controller(&child);
    let original = c.app.panes[1].local_path().clone();
    let g = ui::geometry(&c.app, Rect::new(0, 0, 80, 24));
    for (time, navigates) in [(0, false), (100, true)] {
        let requests = c.handle(
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 8,
                row: 2,
                modifiers: KeyModifiers::NONE,
            }),
            &g,
            std::time::Duration::from_millis(time),
        );
        assert_eq!(!requests.is_empty(), navigates);
        assert!(c.app.panes[0].current().is_none());
        if let Some(request) = requests.first() {
            assert_eq!(*request.local_path(), root.path());
            let snapshot = terminal_file_manager::fs::list(
                request.local_path(),
                &terminal_file_manager::fs::IgnoreContext::isolated(),
                &false.into(),
            )
            .unwrap();
            c.app.complete_listing(0, request.generation, Ok(snapshot));
            assert_eq!(c.app.panes[0].cursor.as_deref(), Some(child.as_path()));
        }
    }
    assert_eq!(*c.app.panes[1].local_path(), original);
}

#[test]
fn root_has_no_virtual_parent_and_parent_focus_survives_refresh_and_history() {
    let root = tempfile::tempdir().unwrap();
    let filesystem_root = root.path().ancestors().last().unwrap();
    let app = App::new(filesystem_root.into());
    assert!(!app.panes[0].has_parent());
    assert_eq!(app.panes[0].row_count(), 0);
    let child = root.path().join("child");
    std::fs::create_dir(&child).unwrap();
    let mut c = controller(&child);
    let g = ui::geometry(&c.app, Rect::new(0, 0, 80, 24));
    c.dispatch(Action::Home, &g);
    let request = c.app.request_refresh(0).unwrap();
    let snapshot = terminal_file_manager::fs::list(
        &child,
        &terminal_file_manager::fs::IgnoreContext::isolated(),
        &false.into(),
    )
    .unwrap();
    c.app.complete_listing(0, request.generation, Ok(snapshot));
    assert!(c.app.panes[0].parent_focused());
    let request = c.dispatch(Action::Enter, &g).remove(0);
    let snapshot = terminal_file_manager::fs::list(
        request.local_path(),
        &terminal_file_manager::fs::IgnoreContext::isolated(),
        &false.into(),
    )
    .unwrap();
    c.app.complete_listing(0, request.generation, Ok(snapshot));
    let request = c.dispatch(Action::Back, &g).remove(0);
    let snapshot = terminal_file_manager::fs::list(
        request.local_path(),
        &terminal_file_manager::fs::IgnoreContext::isolated(),
        &false.into(),
    )
    .unwrap();
    c.app.complete_listing(0, request.generation, Ok(snapshot));
    assert!(c.app.panes[0].parent_focused());
}

#[test]
fn operation_shortcuts_on_parent_cannot_submit_a_filesystem_mutation() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("owned"), "unchanged").unwrap();
    for action in [
        Action::Copy,
        Action::Move,
        Action::Trash,
        Action::Delete,
        Action::Rename,
        Action::Attributes,
        Action::Count,
    ] {
        let mut c = controller(root.path());
        let g = ui::geometry(&c.app, Rect::new(0, 0, 80, 24));
        c.dispatch(Action::Home, &g);
        assert!(c.dispatch(action, &g).is_empty());
        assert!(c.app.operations.outbox.is_empty());
        assert!(c.app.operations.dialog.is_none());
        assert!(c.app.panes[0].marks.is_empty());
        assert_eq!(
            std::fs::read(root.path().join("owned")).unwrap(),
            b"unchanged"
        );
    }
}

#[test]
fn shift_keyboard_and_mouse_parent_focus_end_the_range_without_losing_marks() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let root = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c", "d"] {
        std::fs::write(root.path().join(name), "owned").unwrap();
    }
    for keyboard in [false, true] {
        let mut c = controller(root.path());
        let g = ui::geometry(&c.app, Rect::new(0, 0, 80, 24));
        for action in [
            Action::End,
            Action::Mark,
            Action::Up,
            Action::ExtendUp,
            Action::ExtendUp,
        ] {
            c.dispatch(action, &g);
        }
        let marks = c.app.panes[0].marks.clone();
        assert_eq!(marks.len(), 4);
        let parent = if keyboard {
            Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))
        } else {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 8,
                row: 2,
                modifiers: KeyModifiers::SHIFT,
            })
        };
        for time in [0, 100] {
            assert!(
                c.handle(parent.clone(), &g, std::time::Duration::from_millis(time))
                    .is_empty()
            );
            assert!(c.app.panes[0].parent_focused());
            assert_eq!(c.app.panes[0].marks, marks);
            assert!(c.app.panes[0].pending.is_none());
        }
        for _ in 0..2 {
            let down = Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
            assert!(c.handle(down, &g, Default::default()).is_empty());
            assert_eq!(c.app.panes[0].marks, marks);
        }
    }
}
