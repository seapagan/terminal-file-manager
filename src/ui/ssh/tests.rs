use super::*;

#[test]
fn narrow_connection_menu_can_open_another_host_by_key_or_mouse() {
    use crossterm::event::{Event, KeyEvent, KeyModifiers};
    let area = Rect::new(0, 0, 22, 20);
    for mouse in [false, true] {
        let mut controller = crate::input::Controller::new(
            crate::app::App::new("ssh-dialogue-fixture".into()),
            crate::input::Bindings::new(&Default::default()).unwrap(),
            Default::default(),
        );
        let mut dialog = Dialog::default();
        dialog.session_menu = true;
        dialog.choice = 2;
        let layout = layout(&dialog, area);
        assert_eq!(layout.action(0), Some(Intent::Another));
        controller.app.ssh_dialog = Some(dialog);
        if mouse {
            let region = layout
                .shell
                .actions
                .iter()
                .find(|region| region.index == 0)
                .unwrap();
            click_dialogue(&mut controller, area, region.area.x, region.area.y);
        } else {
            let geometry = crate::ui::geometry(&controller.app, area);
            for code in [KeyCode::Tab, KeyCode::Enter] {
                controller.handle(
                    Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
                    &geometry,
                    Default::default(),
                );
            }
        }
        assert!(!controller.app.ssh_dialog.as_ref().unwrap().session_menu);
    }
}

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
fn scrolled_host_and_key_lists_show_results_on_both_sides_of_selection() {
    let mut dialog = Dialog::default();
    let area = Rect::new(0, 0, 80, 14);
    let mut keys = Search::new(
        (0..40).map(|key| format!("key {key}").into()).collect(),
        |path: &std::path::PathBuf| path.display().to_string(),
    );
    keys.selected = 20;
    dialog.picker = Some(Picker::Search(keys));
    assert_surrounding_results(&layout(&dialog, area));

    dialog.picker = None;
    dialog.hosts = Some(Search::new(
        (0..40)
            .map(|index| Entry {
                section: Section::OpenSsh,
                host: crate::ssh::dialog::Host::OpenSsh(format!("host-{index}")),
            })
            .collect(),
        Entry::label,
    ));
    dialog.hosts.as_mut().unwrap().selected = 20;
    assert_surrounding_results(&layout(&dialog, area));
}

fn assert_surrounding_results(layout: &Layout) {
    for index in [19, 20, 21] {
        assert!(
            layout
                .rows
                .iter()
                .any(|row| row.field == Some(Field::Result(index)))
        );
    }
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

#[tokio::test]
async fn challenge_scrolling_exposes_long_sanitized_server_instructions() {
    use crate::ssh::dialog::{Offer, Round};
    let (send, mut offers) = tokio::sync::mpsc::channel(1);
    let pending = tokio::spawn(async move {
        Round::ask(
            &send,
            "test@host:22".into(),
            "Second factor".into(),
            format!("First line\n{}\nLast line", "Long instruction\n".repeat(12)),
            vec![russh::client::Prompt {
                prompt: "Code \x1b[?1000h".into(),
                echo: false,
            }],
        )
        .await
    });
    let Offer::Interactive(round) = offers.recv().await.unwrap() else {
        panic!("expected authentication challenge")
    };
    let mut dialog = Dialog::default();
    dialog.round = Some(round);
    dialog.focus = Field::Answer(0);
    let area = Rect::new(0, 0, 40, 15);
    let focused = layout(&dialog, area);
    let text = |layout: &Layout| {
        layout
            .rows
            .iter()
            .map(|row| row.text.as_str())
            .collect::<String>()
    };
    assert!(text(&focused).contains("Code \\u{1b}[?1000h"));
    assert!(!text(&focused).contains('\x1b'));
    dialog.round.as_mut().unwrap().scroll = Some(focused.page(false));
    let earlier = layout(&dialog, area);
    assert!(earlier.scroll < focused.scroll);
    assert_eq!(earlier.page(true), focused.scroll);
    dialog.step(1, [0, 1].into_iter());
    assert_eq!(dialog.focus, Field::Button(0));
    drop(dialog);
    assert_eq!(
        pending.await.unwrap().unwrap_err().kind(),
        std::io::ErrorKind::Interrupted
    );
}

#[test]
fn connection_details_render_three_sections_and_distinguish_evidence_in_colour_and_monochrome() {
    use crate::ssh::capabilities::{Check, Exec, Protocol};
    use colored_text::ColorLevel;
    let mut dialog = Dialog::default();
    dialog.session_menu = true;
    dialog.connected = crate::ssh::endpoint::Endpoint::parse("user@fixture:2222");
    dialog.capabilities.sftp = Check::Complete(Protocol {
        version: 3,
        copy: true,
        atomic_replace: false,
        hardlink: false,
        fsync: false,
        statvfs: true,
        read_limit: Some(32768),
        metadata: None,
    });
    dialog.capabilities.exec = Check::Complete(Exec::Restricted);
    let area = Rect::new(0, 0, 100, 24);
    let layout = layout(&dialog, area);
    for colors in [ColorLevel::Ansi16, ColorLevel::NoColor] {
        let theme = Theme::new(colors);
        let rows = connection_cells(&layout, area, &theme);
        check_connection_sections(&rows, &theme);
    }
}

#[test]
fn connection_details_distinguish_measured_capacity_from_usable_slots() {
    use crate::ssh::capabilities::{Check, Evidence, Protocol};
    let mut dialog = Dialog::default();
    dialog.session_menu = true;
    dialog.capabilities.capacity = Evidence::Usable(2);
    dialog.capabilities.usable_slots = 1;
    dialog.capabilities.sftp = Check::Complete(Protocol {
        version: 3,
        copy: false,
        atomic_replace: false,
        hardlink: false,
        fsync: false,
        statvfs: false,
        read_limit: None,
        metadata: None,
    });
    dialog.capabilities.exec = Check::Skipped;
    let area = Rect::new(0, 0, 100, 24);
    let layout = layout(&dialog, area);
    let rows = connection_cells(
        &layout,
        area,
        &Theme::new(colored_text::ColorLevel::NoColor),
    );
    for expected in [
        "SSH session slots: 2 measured, 1 usable",
        "SFTP v3",
        "Remote exec: unverified (one usable session slot)",
    ] {
        assert!(rows.iter().any(|(text, _)| text.contains(expected)));
    }
}

#[test]
fn connection_details_show_verified_zoxide_and_unverified_trash() {
    use crate::ssh::capabilities::{Check, Exec, Tools, Zoxide};
    use colored_text::ColorLevel;
    let mut dialog = Dialog::default();
    dialog.session_menu = true;
    dialog.capabilities.exec = Check::Complete(Exec::Checked(Tools {
        zoxide: Zoxide::Runs(b"/bin/zoxide".as_slice().into()),
        trash_put: true,
        gio: false,
    }));
    let narrow = session::rows(&dialog, 27);
    assert!(narrow.iter().any(|row| row.text.contains("unverified")));
    assert!(narrow.iter().any(|row| row.text.contains("selected paths")));
    let area = Rect::new(0, 0, 100, 24);
    let layout = layout(&dialog, area);
    for colors in [ColorLevel::Ansi16, ColorLevel::NoColor] {
        let theme = Theme::new(colors);
        let rows = connection_cells(&layout, area, &theme);
        assert!(rows.iter().any(|(text, _)| {
            text.contains("Trash is checked for the selected paths before approval.")
        }));
        for (label, value, role) in [
            ("zoxide", "available", Role::Status),
            ("Trash", "candidate found, unverified", Role::Label),
        ] {
            let (text, styles) = rows.iter().find(|(text, _)| text.contains(label)).unwrap();
            assert!(text.trim_end_matches([' ', '│']).ends_with(value));
            let index = text[..text.find(value).unwrap()].chars().count();
            let color = ratatui::style::Color::Reset;
            assert_eq!(
                styles[index].fg.unwrap_or(color),
                theme.style(role).fg.unwrap_or(color)
            );
        }
    }
}

fn connection_cells(
    layout: &Layout,
    area: Rect,
    theme: &Theme,
) -> Vec<(String, Vec<ratatui::style::Style>)> {
    use ratatui::{Terminal, backend::TestBackend};
    let mut tty = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    tty.draw(|frame| render(frame, layout, theme)).unwrap();
    tty.backend()
        .buffer()
        .content
        .chunks(usize::from(area.width))
        .map(|cells| {
            (
                cells.iter().map(|cell| cell.symbol()).collect(),
                cells.iter().map(|cell| cell.style()).collect(),
            )
        })
        .collect()
}

fn check_connection_sections(rows: &[(String, Vec<ratatui::style::Style>)], theme: &Theme) {
    let row = |label: &str| {
        rows.iter()
            .position(|(text, _)| text.contains(label))
            .unwrap()
    };
    let style = |label: &str| {
        let (text, styles) = &rows[row(label)];
        styles[text[..text.find(label).unwrap()].chars().count()]
    };
    let color = |style: ratatui::style::Style| style.fg.unwrap_or(ratatui::style::Color::Reset);
    let headings = ["Connection", "SFTP capabilities", "Remote tools"];
    for title in headings {
        assert_eq!(color(style(title)), color(theme.style(Role::SectionHeader)));
        assert_eq!(
            style(title).add_modifier,
            theme.style(Role::SectionHeader).add_modifier
        );
    }
    assert!(row(headings[0]) < row("Connected to user@fixture:2222"));
    assert!(row(headings[1]) < row("Advertised extensions"));
    assert!(row(headings[2]) < row("restricted"));
    assert!(row("Advertised extensions") < row(headings[2]));
    assert_eq!(color(style("SFTP v3")), color(theme.style(Role::Value)));
    assert_eq!(
        color(style("restricted")),
        color(theme.style(Role::Warning))
    );
    assert_eq!(color(style("unverified")), color(theme.style(Role::Label)));
}
