use super::*;
use crate::operations::{EntryResult, JobState, Outcome, Record, Update};

const PREVIEW_ID: u64 = 42;

#[test]
fn pending_trash_ignores_approval_and_cancels_its_preview() {
    let mut c = mutation_controller();
    pending_trash(&mut c);
    for code in [KeyCode::Char('T'), KeyCode::Char('D'), KeyCode::F(6)] {
        key(&mut c, code, KeyModifiers::NONE);
    }
    assert!(c.app.operations.outbox.is_empty());
    key(&mut c, KeyCode::Esc, KeyModifiers::NONE);
    c.complete_operation(Update::TrashUnavailable {
        id: PREVIEW_ID,
        reason: "No qualified remote Trash".into(),
    });
    assert!(c.app.operations.dialog.is_none());
    assert!(matches!(
        c.app.operations.outbox.as_slice(),
        [Intent::Cancel(PREVIEW_ID)]
    ));
}

#[test]
fn qualification_for_changed_source_metadata_cannot_offer_delete() {
    let mut c = mutation_controller();
    pending_trash(&mut c);
    c.app.panes[1].entries[0].mode = Some(0o40700);
    c.complete_operation(Update::TrashUnavailable {
        id: PREVIEW_ID,
        reason: "No qualified remote Trash".into(),
    });
    assert!(dialog(&c).trash_unavailable.is_none());
    assert!(dialog(&c).error.as_deref().unwrap().contains("changed"));
    key(&mut c, KeyCode::F(6), KeyModifiers::NONE);
    assert!(c.app.operations.outbox.is_empty());
}

#[test]
fn late_trash_preview_cannot_enable_approval_in_another_pane() {
    let mut c = mutation_controller();
    let plan = pending_trash(&mut c);
    c.complete_operation(Update::TrashUnavailable {
        id: PREVIEW_ID + 1,
        reason: "Stale qualification".into(),
    });
    assert_eq!(dialog(&c).preview_id, Some(PREVIEW_ID));
    assert!(dialog(&c).trash_unavailable.is_none());
    c.app.active = 0;
    c.complete_operation(Update::Preview {
        id: PREVIEW_ID,
        plan: Box::new(plan),
    });
    assert!(!dialog(&c).ready);
    assert!(dialog(&c).error.as_deref().unwrap().contains("changed"));
    key(&mut c, KeyCode::Char('T'), KeyModifiers::NONE);
    assert!(c.app.operations.outbox.is_empty());
}

#[test]
fn unavailable_trash_retry_cannot_become_a_permanent_delete_review() {
    let mut c = mutation_controller();
    pending_trash(&mut c);
    let Some(Dialog::Operation(pending)) = &mut c.app.operations.dialog else {
        unreachable!();
    };
    pending.retry_of = Some(99);
    c.complete_operation(Update::TrashUnavailable {
        id: PREVIEW_ID,
        reason: "Trash store unavailable for retry".into(),
    });
    assert_eq!(
        dialog(&c).error.as_deref(),
        Some("Trash store unavailable for retry")
    );
    assert!(dialog(&c).trash_unavailable.is_none());
    key(&mut c, KeyCode::F(6), KeyModifiers::NONE);
    assert!(c.app.operations.outbox.is_empty());
}

#[test]
fn unavailable_trash_review_cannot_retarget_permanent_deletion() {
    let mut c = mutation_controller();
    pending_trash(&mut c);
    c.complete_operation(Update::TrashUnavailable {
        id: PREVIEW_ID,
        reason: "No qualified remote Trash".into(),
    });
    assert!(dialog(&c).trash_unavailable.is_some());
    c.app.panes[1].remote.as_mut().unwrap().path = "/other".into();
    key(&mut c, KeyCode::F(6), KeyModifiers::NONE);
    assert_eq!(dialog(&c).plan.operation, Operation::Trash);
    assert!(dialog(&c).trash_unavailable.is_none());
    assert!(dialog(&c).error.is_some());
    assert!(c.app.operations.outbox.is_empty());
}

#[test]
fn failed_preview_and_finished_trash_cannot_offer_deletion() {
    let mut c = mutation_controller();
    let plan = pending_trash(&mut c);
    c.complete_operation(Update::Finished {
        id: PREVIEW_ID,
        record: Record::default(),
    });
    assert!(dialog(&c).error.is_some());
    key(&mut c, KeyCode::F(6), KeyModifiers::NONE);
    assert!(c.app.operations.outbox.is_empty());
    key(&mut c, KeyCode::Esc, KeyModifiers::NONE);
    c.app.operations.outbox.clear();

    for (id, outcome, state) in [
        (98, Outcome::Failed, JobState::Failed),
        (99, Outcome::OutcomeUnknown, JobState::Unknown),
    ] {
        c.register_operation(id, plan.clone(), Default::default(), None);
        c.complete_operation(Update::Finished {
            id,
            record: result(&plan, outcome),
        });
        assert_eq!(c.app.operations.history.last().unwrap().state, state);
        assert!(c.app.operations.dialog.is_none());
        assert!(c.app.operations.outbox.is_empty());
    }
}

fn result(plan: &crate::operations::Plan, outcome: Outcome) -> Record {
    let operand = &plan.operands[0];
    let (source, destination) = plan.operation_paths(operand).unwrap();
    Record {
        entries: vec![EntryResult {
            trash: None,
            recovery: None,
            source,
            destination,
            kind: operand.kind,
            outcome,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            retry_directory: None,
            inspection: None,
            detail: "Trash request did not complete".into(),
        }],
    }
}

fn pending_trash(c: &mut Controller) -> crate::operations::Plan {
    key(c, KeyCode::F(8), KeyModifiers::NONE);
    assert!(!dialog(c).ready);
    let [Intent::Preview(plan)] = c.app.operations.outbox.as_slice() else {
        panic!("expected just the read-only Trash preview");
    };
    assert_eq!(plan.operation, Operation::Trash);
    let plan = plan.clone();
    c.app.operations.outbox.clear();
    let Some(Dialog::Operation(dialog)) = &mut c.app.operations.dialog else {
        unreachable!();
    };
    dialog.preview_id = Some(PREVIEW_ID);
    plan
}
