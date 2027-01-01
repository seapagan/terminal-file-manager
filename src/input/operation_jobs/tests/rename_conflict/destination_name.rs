use super::*;

#[test]
fn destination_name_review_accepts_only_the_edited_component() {
    let root = tempfile::tempdir().unwrap();
    let (mut c, source, _) = remote_case(root.path());
    let receiver = review(&mut c, 7, source);
    key(&mut c, KeyCode::Char('/'));
    assert!(!geometry(&c).operation_enabled(KeyCode::Enter));
    key(&mut c, KeyCode::Enter);
    assert!(matches!(
        receiver.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    key(&mut c, KeyCode::Backspace);
    c.handle(Event::Paste("d".into()), &geometry(&c), Default::default());
    assert!(geometry(&c).operation_enabled(KeyCode::Enter));
    key(&mut c, KeyCode::Enter);
    assert!(
        matches!(receiver.try_recv(), Ok(Decision::RenameDestination(name)) if name == "renamed")
    );
}

#[test]
fn destination_name_review_can_be_skipped_or_cancelled_after_opening_jobs() {
    let root = tempfile::tempdir().unwrap();
    let (mut c, source, _) = remote_case(root.path());
    let receiver = review(&mut c, 7, source.clone());
    key(&mut c, KeyCode::F(9));
    assert!(c.app.operations.show_history);
    key(&mut c, KeyCode::Enter);
    assert!(!c.app.operations.show_history);
    key(&mut c, KeyCode::F(2));
    assert!(matches!(receiver.try_recv(), Ok(Decision::Skip)));
    let receiver = review(&mut c, 7, source);
    key(&mut c, KeyCode::Esc);
    assert!(matches!(receiver.try_recv(), Ok(Decision::Cancel)));
}

#[test]
fn destination_name_repeat_cannot_decide_the_next_prompt() {
    let root = tempfile::tempdir().unwrap();
    for code in [KeyCode::Enter, KeyCode::F(2), KeyCode::Esc] {
        let (mut c, source, _) = remote_case(root.path());
        let plan = c.app.operations.history[0].plan.clone();
        c.register_operation(8, plan, Default::default(), None);
        let first = review(&mut c, 7, source.clone());
        let second = review(&mut c, 8, source);
        key(&mut c, code);
        assert!(matches!(
            (code, first.try_recv().unwrap()),
            (KeyCode::Enter, Decision::RenameDestination(_))
                | (KeyCode::F(2), Decision::Skip)
                | (KeyCode::Esc, Decision::Cancel)
        ));
        repeat(&mut c, code);
        assert!(
            matches!(second.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
            "{code:?}"
        );
        assert_eq!(c.app.operations.conflicts.len(), 1);
        repeat(&mut c, KeyCode::Char('d'));
        key(&mut c, KeyCode::Enter);
        assert!(
            matches!(second.try_recv(), Ok(Decision::RenameDestination(name)) if name == "renamed")
        );
    }
}

fn repeat(c: &mut Controller, code: KeyCode) {
    let event = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat);
    c.handle(Event::Key(event), &geometry(c), Default::default());
}

#[test]
fn destination_name_help_follows_the_front_prompt() {
    let root = tempfile::tempdir().unwrap();
    let (mut c, source, destination) = remote_case(root.path());
    let name = review(&mut c, 7, source.clone());
    let _conflict = conflict(&mut c, &source, &destination);
    key(&mut c, KeyCode::F(1));
    let topic = c.app.context_help.as_ref().unwrap().topic;
    let text = topic
        .text(&c.app)
        .iter()
        .flatten()
        .map(|part| part.text())
        .collect::<String>();
    for hint in ["paste", "Enter", "F2", "Skip", "Esc", "F9", "Jobs"] {
        assert!(text.contains(hint), "{hint}: {text}");
    }
    assert!(!text.contains("Replace"));
    key(&mut c, KeyCode::Esc);
    key(&mut c, KeyCode::Char('?'));
    assert!(c.app.context_help.is_none());
    key(&mut c, KeyCode::F(2));
    assert!(matches!(name.try_recv(), Ok(Decision::Skip)));
    key(&mut c, KeyCode::F(1));
    assert_eq!(
        c.app.context_help.as_ref().unwrap().topic,
        crate::input::HelpTopic::Conflict
    );
}

fn review(c: &mut Controller, id: u64, source: fs::Entry) -> std::sync::mpsc::Receiver<Decision> {
    let (reply, receiver) = std::sync::mpsc::sync_channel(1);
    c.complete_operation(Update::Conflict {
        id,
        event: JobEvent::DestinationName {
            source: Box::new(source),
            reason: "Filename is unavailable".into(),
            text: "rename".into(),
            win32_remote: false,
            editor: Default::default(),
        },
        reply,
    });
    receiver
}
