use super::*;

#[test]
fn destination_name_review_accepts_only_the_edited_component() {
    let root = tempfile::tempdir().unwrap();
    let (mut c, source, _) = remote_case(root.path());
    let receiver = review(&mut c, source);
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
    let receiver = review(&mut c, source.clone());
    key(&mut c, KeyCode::F(9));
    assert!(c.app.operations.show_history);
    key(&mut c, KeyCode::Enter);
    assert!(!c.app.operations.show_history);
    key(&mut c, KeyCode::F(2));
    assert!(matches!(receiver.try_recv(), Ok(Decision::Skip)));
    let receiver = review(&mut c, source);
    key(&mut c, KeyCode::Esc);
    assert!(matches!(receiver.try_recv(), Ok(Decision::Cancel)));
}

fn review(c: &mut Controller, source: fs::Entry) -> std::sync::mpsc::Receiver<Decision> {
    let (reply, receiver) = std::sync::mpsc::sync_channel(1);
    c.complete_operation(Update::Conflict {
        id: 7,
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
