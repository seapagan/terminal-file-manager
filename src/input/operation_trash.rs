use crate::{
    app::{App, Pane},
    operations::{Dialog, Operation, OperationDialog, Plan},
};

pub(super) fn complete_unavailable(app: &mut App, id: u64, reason: String) {
    let Some(Dialog::Operation(dialog)) = app.operations.dialog_mut() else {
        return;
    };
    if dialog.preview_id != Some(id) || !remote_trash(dialog) {
        return;
    }
    if !trash_preview_scope_is_current(&app.panes, app.active, dialog) {
        stale_trash_preview(dialog);
        return;
    }
    dialog.preview_id = None;
    dialog.ready = false;
    dialog.plan.preview = None;
    if dialog.retry_of.is_some() {
        dialog.error = Some(reason);
    } else {
        dialog.trash_unavailable = Some(reason);
    }
}

pub(super) fn install_preview(
    panes: &[Pane; 2],
    active: usize,
    dialog: &mut OperationDialog,
    plan: Plan,
) {
    if !trash_preview_scope_is_current(panes, active, dialog) {
        stale_trash_preview(dialog);
        return;
    }
    dialog.ready = true;
    dialog.error = None;
    dialog.trash_unavailable = None;
    dialog.plan = plan;
}

fn remote_trash(dialog: &OperationDialog) -> bool {
    dialog.plan.operation == Operation::Trash && dialog.plan.sftp_mutation_root().is_some()
}

fn trash_preview_scope_is_current(
    panes: &[Pane; 2],
    active: usize,
    dialog: &OperationDialog,
) -> bool {
    if !remote_trash(dialog) || !dialog.track_scope {
        return true;
    }
    if active != dialog.pane {
        return false;
    }
    Plan::capture_sftp_mutation(&panes[dialog.pane], dialog.plan.operation)
        .is_ok_and(|fresh| super::operation_mutation::same_remote_scope(&dialog.plan, &fresh))
}

fn stale_trash_preview(dialog: &mut OperationDialog) {
    dialog.preview_id = None;
    dialog.ready = false;
    dialog.plan.preview = None;
    dialog.trash_unavailable = None;
    dialog.error = Some("SSH selection or directory changed. Reopen the operation.".into());
}
