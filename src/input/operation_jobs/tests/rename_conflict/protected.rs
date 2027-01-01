use super::*;

#[test]
fn same_job_publication_offers_only_conservative_conflict_choices() {
    let root = tempfile::tempdir().unwrap();
    let (mut c, mut source, mut destination) = remote_case(root.path());
    source.kind = fs::EntryKind::File;
    destination.kind = fs::EntryKind::File;
    let reply = conflict(&mut c, &source, &destination);
    let ordinary = geometry(&c);
    for choice in ['r', 'n', 'a'] {
        assert!(ordinary.operation_enabled(KeyCode::Char(choice)));
    }
    if let JobEvent::Conflict {
        replace_available,
        newer_available,
        ..
    } = &mut c.app.operations.conflicts.front_mut().unwrap().event
    {
        *replace_available = false;
        *newer_available = false;
    }
    for choice in ['r', 'n', 'a'] {
        assert!(!geometry(&c).operation_enabled(KeyCode::Char(choice)));
        key(&mut c, KeyCode::Char(choice));
        assert!(matches!(
            reply.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
    }
    for choice in ['s', 'k'] {
        assert!(geometry(&c).operation_enabled(KeyCode::Char(choice)));
    }
    key(&mut c, KeyCode::Char('k'));
    assert!(matches!(reply.try_recv(), Ok(Decision::KeepBoth)));
}
