use super::*;
use crate::operations::{Outcome, Record, Update};

fn submit(c: &mut Controller, modifiers: KeyModifiers, name: &str) -> Record {
    key(c, KeyCode::F(7), modifiers);
    send(c, Event::Paste(name.into()));
    key(c, KeyCode::Enter, KeyModifiers::NONE);
    let Some(Intent::Submit(plan, options)) = c.app.operations.outbox.pop() else {
        panic!("expected SSH creation");
    };
    let result = plan.creation_result().unwrap();
    c.register_operation(1, plan, options, None);
    Record {
        entries: vec![result],
    }
}

fn ssh_entry(name: &str, kind: EntryKind) -> Entry {
    let permissions = match kind {
        EntryKind::Directory => 0o40755,
        _ => 0o100600,
    };
    Entry::from_sftp_metadata(
        format!("/{name}").into(),
        name.into(),
        FileAttributes {
            permissions: Some(permissions),
            ..Default::default()
        },
        1,
    )
}

fn refresh(c: &mut Controller, record: Record, name: &str) {
    let created = ssh_entry(name, record.entries[0].kind);
    let requests = c.complete_operation(Update::Finished { id: 1, record });
    let request = requests.iter().find(|request| request.pane == 1).unwrap();
    assert!(c.app.complete_sftp(request, Ok(vec![created, directory()])));
}

fn check_focus(modifiers: KeyModifiers) {
    let mut c = mutation_controller();
    c.app.panes[1].select_all();
    let marks = c.app.panes[1].remote_marks.clone();
    let record = submit(&mut c, modifiers, "z:new");
    c.app.active = 0;
    refresh(&mut c, record, "z:new");
    let pane = &c.app.panes[1];
    assert_eq!(
        pane.current().unwrap().remote_name(),
        Some(b"z:new".as_slice())
    );
    assert_eq!(pane.viewport_start(1), 1);
    assert_eq!(pane.remote_marks, marks);
    assert_eq!(c.app.active, 0);
}

#[test]
fn ssh_file_creation_focuses_the_visible_entry_in_the_originating_pane() {
    check_focus(KeyModifiers::SHIFT);
}

#[test]
fn ssh_directory_creation_focuses_the_visible_entry_in_the_originating_pane() {
    check_focus(KeyModifiers::NONE);
}

#[test]
fn ssh_recovery_does_not_apply_creation_focus_from_the_lost_connection() {
    let mut c = mutation_controller();
    let record = submit(&mut c, KeyModifiers::SHIFT, "new");
    let pending = c.complete_operation(Update::Finished { id: 1, record });
    assert!(pending.iter().any(|request| request.pane == 1));

    c.app.ssh_unavailable(1, Link::Disconnected);
    let recovered = c.app.refresh_recovered_ssh(1).unwrap();
    let entries = vec![directory(), ssh_entry("new", EntryKind::File)];
    assert!(c.app.complete_sftp(&recovered, Ok(entries)));
    let pane = &c.app.panes[1];
    assert_eq!(pane.visible.len(), 2);
    assert_eq!(
        pane.current().unwrap().remote_name(),
        Some(b"name-\xff".as_slice())
    );
}

#[test]
fn ssh_creation_waits_for_ignore_visibility_and_respects_late_marks() {
    for (ignored, toggle_mark, expected_redraw) in [
        (true, false, true),
        (false, false, true),
        (false, true, false),
    ] {
        let mut c = mutation_controller();
        c.app.panes[1].ignore = crate::app::IgnoreMode::Hide;
        let record = submit(&mut c, KeyModifiers::SHIFT, "new");
        refresh(&mut c, record, "new");
        let ignore = c.app.request_sftp_ignore(1).unwrap();
        let old = b"name-\xff".as_slice();
        assert_eq!(c.app.panes[1].current().unwrap().remote_name(), Some(old));
        if toggle_mark {
            c.app.panes[1].toggle_mark();
        }
        let excluded = if ignored {
            HashSet::from(["new".into()])
        } else {
            HashSet::new()
        };
        let redraw = c.app.complete_sftp_ignore(&ignore, Ok(excluded));
        let pane = &c.app.panes[1];
        let expected = if ignored || toggle_mark { old } else { b"new" };
        assert_eq!(pane.current().unwrap().remote_name(), Some(expected));
        assert_eq!(pane.mark_count(), usize::from(toggle_mark));
        assert_eq!(
            redraw, expected_redraw,
            "ignored={ignored}, toggle_mark={toggle_mark}"
        );
    }
}

#[test]
fn ssh_creation_never_overrides_navigation_or_selects_a_collision() {
    for outcome in [
        Outcome::Completed,
        Outcome::Failed,
        Outcome::Cancelled,
        Outcome::OutcomeUnknown,
    ] {
        let mut c = mutation_controller();
        let mut record = submit(&mut c, KeyModifiers::NONE, "new");
        if outcome == Outcome::Completed {
            let child = navigate(&mut c, Action::Enter);
            assert!(c.app.request_refresh(1).is_none());
            assert!(c.app.complete_sftp(&child, Err("not accessible".into())));
            assert!(c.app.take_refresh(1).is_none());
        }
        record.entries[0].outcome = outcome;
        refresh(&mut c, record, "new");
        assert_eq!(
            c.app.panes[1].current().unwrap().remote_name(),
            Some(b"name-\xff".as_slice()),
            "{outcome:?}"
        );
    }
}

#[test]
fn ssh_creation_respects_hidden_and_filtered_rows() {
    for (name, filter) in [(".hidden", ""), ("new", "name")] {
        let mut c = mutation_controller();
        c.app.panes[1].set_filter(filter.into());
        let record = submit(&mut c, KeyModifiers::NONE, name);
        refresh(&mut c, record, name);
        let pane = &c.app.panes[1];
        assert_eq!(pane.visible.len(), 1);
        assert_eq!(
            pane.current().unwrap().remote_name(),
            Some(b"name-\xff".as_slice())
        );
    }
}

#[test]
fn ssh_creation_during_an_older_refresh_respects_subsequent_cursor_movement() {
    for moved in [false, true] {
        let mut c = mutation_controller();
        let record = submit(&mut c, KeyModifiers::SHIFT, "new");
        let older = c.app.request_refresh(1).unwrap();
        assert!(
            c.complete_operation(Update::Finished { id: 1, record })
                .is_empty()
        );
        let mut rows = vec![directory(), ssh_entry("other", EntryKind::File)];
        assert!(c.app.complete_sftp(&older, Ok(rows.clone())));
        let fresh = c.app.take_refresh(1).unwrap();
        if moved {
            c.app.panes[1].move_cursor(1, 20);
            c.app.panes[1].move_cursor(-1, 20);
        }
        rows.push(ssh_entry("new", EntryKind::File));
        assert!(c.app.complete_sftp(&fresh, Ok(rows)));
        let expected = if moved {
            b"name-\xff".as_slice()
        } else {
            b"new"
        };
        assert_eq!(
            c.app.panes[1].current().unwrap().remote_name(),
            Some(expected)
        );
    }
}

#[test]
fn ssh_creation_keeps_its_queued_refresh_when_an_older_refresh_fails() {
    let mut c = mutation_controller();
    let record = submit(&mut c, KeyModifiers::SHIFT, "new");
    let older = c.app.request_refresh(1).unwrap();
    assert!(
        c.complete_operation(Update::Finished { id: 1, record })
            .is_empty()
    );
    assert!(c.app.complete_sftp(&older, Err("temporary failure".into())));

    let fresh = c
        .app
        .take_refresh(1)
        .expect("queued refresh after creation");
    let entries = vec![directory(), ssh_entry("new", EntryKind::File)];
    assert!(c.app.complete_sftp(&fresh, Ok(entries)));
    assert_eq!(
        c.app.panes[1].current().unwrap().remote_name(),
        Some(b"new".as_slice())
    );
}

#[test]
fn ssh_creation_focus_survives_ignore_discovery_on_stale_rows() {
    let mut c = mutation_controller();
    c.app.panes[1].ignore = crate::app::IgnoreMode::Hide;
    let initial = c.app.request_refresh(1).unwrap();
    let entries = vec![directory(), ssh_entry("other", EntryKind::File)];
    assert!(c.app.complete_sftp(&initial, Ok(entries)));
    let record = submit(&mut c, KeyModifiers::SHIFT, "new");
    let requests = c.complete_operation(Update::Finished { id: 1, record });
    assert!(
        c.app
            .complete_sftp(&requests[0], Err("temporary failure".into()))
    );

    let stale_ignore = c.app.request_sftp_ignore(1).unwrap();
    assert!(
        c.app
            .complete_sftp_ignore(&stale_ignore, Ok(HashSet::from(["other".into()])))
    );
    assert_eq!(c.app.panes[1].visible.len(), 1);

    let fresh = c.app.request_refresh(1).unwrap();
    let entries = vec![directory(), ssh_entry("new", EntryKind::File)];
    assert!(c.app.complete_sftp(&fresh, Ok(entries)));
    let fresh_ignore = c.app.request_sftp_ignore(1).unwrap();
    c.app
        .complete_sftp_ignore(&fresh_ignore, Ok(HashSet::new()));
    assert_eq!(
        c.app.panes[1].current().unwrap().remote_name(),
        Some(b"new".as_slice())
    );
}

fn fail_creation(c: &mut Controller, modifiers: KeyModifiers) -> (Record, Request) {
    let record = submit(c, modifiers, "new");
    let mut failed = record.clone();
    failed.entries[0].outcome = Outcome::Failed;
    let mut requests = c.complete_operation(Update::Finished {
        id: 1,
        record: failed,
    });
    (
        record,
        requests.pop().expect("refresh after failed creation"),
    )
}

fn retry_from_jobs(c: &mut Controller) {
    key(c, KeyCode::F(9), KeyModifiers::NONE);
    key(c, KeyCode::Char('r'), KeyModifiers::NONE);
    let Some(Intent::Retry(id)) = c.app.operations.outbox.pop() else {
        panic!("expected Jobs retry");
    };
    let job = &c.app.operations.history[0];
    assert_eq!(id, job.id);
    let plan = job.plan.retry(job.record.as_deref().unwrap()).unwrap();
    c.register_operation(2, plan, job.options, Some(id));
}

fn check_retry_during_refresh(modifiers: KeyModifiers) {
    for refresh_first in [true, false] {
        let mut c = mutation_controller();
        let (record, older) = fail_creation(&mut c, modifiers);
        let created = ssh_entry("new", record.entries[0].kind);
        // An ordinary refresh must still prevent approval of a new operation.
        assert!(
            crate::operations::Plan::capture_sftp_mutation(&c.app.panes[1], Operation::Mkdir)
                .is_err()
        );
        retry_from_jobs(&mut c);
        if refresh_first {
            assert!(c.app.complete_sftp(&older, Ok(vec![directory()])));
        }
        let mut requests = c.complete_operation(Update::Finished { id: 2, record });
        let fresh = if refresh_first {
            requests.pop().unwrap()
        } else {
            assert!(requests.is_empty());
            assert!(c.app.complete_sftp(&older, Ok(vec![directory()])));
            c.app.take_refresh(1).unwrap()
        };
        assert!(c.app.complete_sftp(&fresh, Ok(vec![directory(), created])));
        assert_eq!(
            c.app.panes[1].current().unwrap().remote_name(),
            Some(b"new".as_slice()),
            "refresh_first={refresh_first}"
        );
    }
}

#[test]
fn ssh_file_retry_during_refresh_focuses_created_entry() {
    check_retry_during_refresh(KeyModifiers::SHIFT);
}

#[test]
fn ssh_directory_retry_during_refresh_focuses_created_entry() {
    check_retry_during_refresh(KeyModifiers::NONE);
}

#[test]
fn ssh_creation_retry_after_failed_refresh_focuses_the_new_entry() {
    for modifiers in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
        let mut c = mutation_controller();
        let (record, refresh) = fail_creation(&mut c, modifiers);
        assert!(
            c.app
                .complete_sftp(&refresh, Err("temporary failure".into()))
        );

        let operation = c.app.operations.history[0].plan.operation;
        assert!(
            crate::operations::Plan::capture_sftp_mutation(&c.app.panes[1], operation).is_err()
        );
        retry_from_jobs(&mut c);
        let created = ssh_entry("new", record.entries[0].kind);
        let requests = c.complete_operation(Update::Finished { id: 2, record });
        assert!(
            c.app
                .complete_sftp(&requests[0], Ok(vec![directory(), created]))
        );
        assert_eq!(
            c.app.panes[1].current().unwrap().remote_name(),
            Some(b"new".as_slice()),
            "{operation:?}"
        );
    }
}

#[test]
fn ssh_creation_retry_during_navigation_does_not_steal_focus_if_navigation_fails() {
    let mut c = mutation_controller();
    let (record, _) = fail_creation(&mut c, KeyModifiers::SHIFT);
    let child = navigate(&mut c, Action::Enter);
    retry_from_jobs(&mut c);
    assert!(c.app.complete_sftp(&child, Err("not accessible".into())));
    let requests = c.complete_operation(Update::Finished { id: 2, record });
    let entries = vec![directory(), ssh_entry("new", EntryKind::File)];
    assert!(c.app.complete_sftp(&requests[0], Ok(entries)));
    assert_eq!(
        c.app.panes[1].current().unwrap().remote_name(),
        Some(b"name-\xff".as_slice())
    );
}
