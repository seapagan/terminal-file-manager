use super::*;
use crate::{app::PatternSelection, input::Bindings, ui::PatternControl};

fn controller() -> Controller {
    Controller::new(
        App::new("owned-topic-routing".into()),
        Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    )
}

#[test]
fn view_topics_keep_distinct_titles_prose_and_opening_hints() {
    let c = controller();
    for (topic, title, start, action) in [
        (
            HelpTopic::View(ViewHelpTopic::Options),
            "View Options Help",
            "Change the active pane's display settings.",
            crate::input::Action::ViewOptions,
        ),
        (
            HelpTopic::View(ViewHelpTopic::Profiles),
            "View Profiles Help",
            "Choose saved display settings",
            crate::input::Action::ViewProfiles,
        ),
        (
            HelpTopic::View(ViewHelpTopic::SaveProfile),
            "Save Profile Help",
            "Type a name for the active pane",
            crate::input::Action::ViewProfiles,
        ),
    ] {
        assert_eq!(topic.title(), title);
        let paragraphs = topic.text(&c.app);
        let plain = |paragraph: &crate::input::HelpParagraph| {
            paragraph
                .iter()
                .map(|fragment| fragment.text())
                .collect::<String>()
        };
        assert!(plain(&paragraphs[0]).starts_with(start));
        assert_eq!(
            plain(paragraphs.last().unwrap()),
            format!(
                "Open from the file list: {}.",
                c.app.help_entry(action).unwrap().keys
            )
        );
    }
}

#[test]
fn current_topic_follows_the_visible_layer_instead_of_a_background_dialog() {
    let mut c = controller();
    assert_eq!(HelpTopic::current(&c.app), None);
    c.app.pattern = Some(PatternSelection::new(&c.app.panes[0], 0));
    assert_eq!(HelpTopic::current(&c.app), Some(HelpTopic::Pattern));
    c.app.operations.waiting_exit = Some(false);
    assert_eq!(HelpTopic::current(&c.app), Some(HelpTopic::Exit));
    c.app.operations.show_history = true;
    assert_eq!(HelpTopic::current(&c.app), Some(HelpTopic::Jobs));
    c.app.operations.dialog = Some(Dialog::IncidentExit {
        save: false,
        typed: String::new(),
    });
    assert_eq!(HelpTopic::current(&c.app), Some(HelpTopic::Incident));
    c.app.profile_menu = Some(0);
    assert_eq!(
        HelpTopic::current(&c.app),
        Some(HelpTopic::View(ViewHelpTopic::Profiles))
    );
    c.app.profile_name = Some(String::new());
    assert_eq!(
        HelpTopic::current(&c.app),
        Some(HelpTopic::View(ViewHelpTopic::SaveProfile))
    );
    c.app.view_menu = Some(0);
    assert_eq!(
        HelpTopic::current(&c.app),
        Some(HelpTopic::View(ViewHelpTopic::Options))
    );
    c.app.popup = true;
    assert_eq!(HelpTopic::current(&c.app), Some(HelpTopic::Metadata));
    c.app.help = true;
    assert_eq!(HelpTopic::current(&c.app), None);
    c.app.help = false;
    c.app.diagnostics = true;
    assert_eq!(HelpTopic::current(&c.app), None);
}

#[test]
fn editable_topics_reserve_question_but_always_offer_f1() {
    let mut c = controller();
    let question = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE);
    let f1 = KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE);
    for (operation, editable) in [
        (Operation::Copy, true),
        (Operation::Move, true),
        (Operation::Rename, true),
        (Operation::Mkdir, true),
        (Operation::CreateFile, true),
        (Operation::Delete, false),
        (Operation::Trash, false),
    ] {
        let topic = HelpTopic::Operation(operation);
        assert_eq!(editing(&c.app, topic), editable);
        assert_eq!(opens_with_key(&c, question, topic), !editable);
        assert!(opens_with_key(&c, f1, topic));
    }
    for topic in [
        HelpTopic::Incident,
        HelpTopic::View(ViewHelpTopic::SaveProfile),
    ] {
        assert!(editing(&c.app, topic));
        assert!(!opens_with_key(&c, question, topic));
        assert!(opens_with_key(&c, f1, topic));
    }
    c.app.pattern = Some(PatternSelection::new(&c.app.panes[0], 0));
    assert!(!opens_with_key(&c, question, HelpTopic::Pattern));
    c.app.pattern.as_mut().unwrap().focus = PatternControl::Cancel;
    assert!(opens_with_key(&c, question, HelpTopic::Pattern));
}

#[test]
fn help_requires_an_unmodified_press_and_respects_question_rebinding() {
    let mut c = controller();
    for code in [KeyCode::F(1), KeyCode::Char('?')] {
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(!opens_with_key(
                &c,
                KeyEvent::new_with_kind(code, KeyModifiers::NONE, kind),
                HelpTopic::Jobs
            ));
        }
        for modifier in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            assert!(!opens_with_key(
                &c,
                KeyEvent::new(code, modifier),
                HelpTopic::Jobs
            ));
        }
    }
    assert!(opens_with_key(
        &c,
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT),
        HelpTopic::Jobs
    ));
    c.bindings = Bindings::new(&[("?".into(), crate::input::Action::Jobs)].into()).unwrap();
    assert!(!opens_with_key(
        &c,
        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
        HelpTopic::Jobs
    ));
    assert!(opens_with_key(
        &c,
        KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE),
        HelpTopic::Jobs
    ));
}

#[test]
fn context_resize_clamps_parent_scroll_and_ends_divider_drag() {
    let mut c = controller();
    c.app.popup = true;
    c.app.context_help = Some(ContextHelp {
        topic: HelpTopic::Metadata,
        scroll: u16::MAX,
    });
    c.app.overlay_scroll = u16::MAX;
    c.app.metadata_scroll = u16::MAX;
    c.dragging_divider = true;
    let area = ratatui::layout::Rect::new(0, 0, 120, 40);
    let g = crate::ui::geometry(&c.app, area);
    assert!(handle(&mut c, &Event::Resize(120, 40), &g));
    assert!(!c.dragging_divider);
    assert_eq!(c.app.overlay_scroll, g.overlay_scroll_limit);
    assert_eq!(c.app.metadata_scroll, g.metadata_scroll_limit);
    assert_eq!(
        c.app.context_help.as_ref().unwrap().scroll,
        g.context_help.unwrap().scroll_limit
    );
}

#[test]
fn unresolved_sftp_exit_help_describes_report_confirmation() {
    let mut c = controller();
    c.app.operations.dialog = Some(Dialog::SftpExit { save: false });
    let topic = HelpTopic::current(&c.app).unwrap();
    assert_eq!(topic, HelpTopic::SftpExit);
    assert_eq!(topic.title(), "SFTP Recovery Exit Help");
    let text: String = topic
        .text(&c.app)
        .iter()
        .flatten()
        .map(|fragment| fragment.text())
        .collect();
    assert!(text.contains("F10 when enabled to save a private recovery report and exit"));
    assert!(text.contains("Sent SFTP requests may still complete"));
    assert!(!text.contains("Cancel safely then exit"));
}

#[test]
fn transfer_help_explains_route_selection_and_rename_checksum_limits() {
    let c = controller();
    for operation in [
        crate::operations::Operation::Copy,
        crate::operations::Operation::Move,
    ] {
        let text = HelpTopic::Operation(operation)
            .text(&c.app)
            .iter()
            .flatten()
            .map(|fragment| fragment.text())
            .collect::<String>();
        assert!(text.contains("F4 switches between server-side transfer and client streaming"));
        assert!(text.contains("Server-side rename has no independent checksum"));
        assert!(text.contains("download and upload"));
        assert!(text.contains("SHA-256 rereads both files through the client"));
    }
}
