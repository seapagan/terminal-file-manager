use super::*;

#[test]
fn destination_name_review_accepts_only_the_edited_component() {
    let root = tempfile::tempdir().unwrap();
    let (mut c, source, _) = remote_case(root.path());
    let (reply, receiver) = std::sync::mpsc::sync_channel(1);
    c.complete_operation(Update::Conflict {
        id: 7,
        event: JobEvent::DestinationName {
            source: Box::new(source),
            reason: "Filename is unavailable".into(),
            text: "rename".into(),
            editor: Default::default(),
        },
        reply,
    });
    key(&mut c, KeyCode::Char('/'));
    assert!(!geometry(&c).operation_enabled(KeyCode::Enter));
    key(&mut c, KeyCode::Enter);
    assert!(matches!(
        receiver.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    key(&mut c, KeyCode::Backspace);
    key(&mut c, KeyCode::Char('d'));
    assert!(geometry(&c).operation_enabled(KeyCode::Enter));
    key(&mut c, KeyCode::Enter);
    assert!(
        matches!(receiver.try_recv(), Ok(Decision::RenameDestination(name)) if name == "renamed")
    );
}
