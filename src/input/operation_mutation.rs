//! Review standalone mutations against the frozen authenticated SFTP directory.
use super::{Controller, operation_dialog, operations};
use crate::operations::{Intent, Operation, OperationDialog, Plan};
use std::{io, path::PathBuf};

pub(super) fn open(controller: &mut Controller, operation: Operation) -> io::Result<()> {
    // SFTP permissions describe the server's POSIX mode on every client host.
    let operation = match operation {
        Operation::ReadOnly(_) => Operation::Permissions(0),
        operation => operation,
    };
    let plan =
        Plan::capture_sftp_mutation(&controller.app.panes[controller.app.active], operation)?;
    operations::validate_single(&plan)?;
    operations::open_dialog(controller, plan, PathBuf::new());
    Ok(())
}

pub(super) fn prepare(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
) -> io::Result<bool> {
    if dialog.track_scope && !scope_is_current(controller, dialog)? {
        return Ok(false);
    }
    if matches!(dialog.plan.operation, Operation::Rename) || dialog.plan.operation.creates_entry() {
        if let Some(message) = operation_name_error(dialog) {
            return Err(io::Error::other(message));
        }
        dialog.plan.incoming_name = Some(dialog.text.clone().into());
        return Ok(true);
    }
    operation_dialog::apply_fields(dialog)?;
    Ok(true)
}

fn scope_is_current(controller: &mut Controller, dialog: &mut OperationDialog) -> io::Result<bool> {
    let pane = &controller.app.panes[dialog.pane];
    let fresh = Plan::capture_sftp_mutation(pane, dialog.plan.operation).and_then(|plan| {
        operations::validate_single(&plan)?;
        Ok(plan)
    });
    let fresh = match fresh {
        Ok(plan) if plan.sftp_mutation_root() == dialog.plan.sftp_mutation_root() => plan,
        Ok(_) => {
            invalidate_preview(controller, dialog);
            return Err(io::Error::other(
                "SSH directory or authenticated endpoint changed. Reopen the operation.",
            ));
        }
        Err(error) => {
            invalidate_preview(controller, dialog);
            return Err(error);
        }
    };
    if same_remote_scope(&dialog.plan, &fresh) {
        return Ok(true);
    }
    invalidate_preview(controller, dialog);
    dialog.plan = fresh;
    dialog.error = None;
    if matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
        controller
            .app
            .operations
            .outbox
            .push(Intent::Preview(dialog.plan.clone()));
    }
    controller.app.notify(
        crate::notifications::Severity::Warning,
        "SSH selection or metadata changed. Review the scope and approve again.",
    );
    Ok(false)
}

pub(super) fn same_remote_scope(previous: &Plan, fresh: &Plan) -> bool {
    previous.sftp_mutation_root() == fresh.sftp_mutation_root()
        && operation_dialog::same_scope(previous, fresh)
        && remote_metadata_matches(previous, fresh)
}

pub(super) fn review_trash_as_delete(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
) -> io::Result<()> {
    let fresh = Plan::capture_sftp_mutation(&controller.app.panes[dialog.pane], Operation::Delete)?;
    if controller.app.active != dialog.pane || !same_remote_scope(&dialog.plan, &fresh) {
        return Err(io::Error::other(
            "SSH selection or directory changed. Reopen the operation.",
        ));
    }
    invalidate_preview(controller, dialog);
    dialog.plan = fresh;
    dialog.error = None;
    controller
        .app
        .operations
        .outbox
        .push(Intent::Preview(dialog.plan.clone()));
    Ok(())
}

fn remote_metadata_matches(previous: &Plan, fresh: &Plan) -> bool {
    previous.operands.iter().all(|entry| {
        fresh.operands.iter().any(|current| {
            let (Some(old), Some(now)) = (&entry.remote, &current.remote) else {
                return false;
            };
            let mut old = old.clone();
            // The server may reorder rows. Exact paths, raw names, owner and group
            // remain part of the scope. Listing/preview can itself change access time.
            old.order = now.order;
            old == *now
        })
    })
}

fn invalidate_preview(controller: &mut Controller, dialog: &mut OperationDialog) {
    if matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
        operation_dialog::cancel_preview(controller, dialog);
        dialog.plan.preview = None;
        dialog.trash_unavailable = None;
        dialog.preview_id = None;
        dialog.ready = false;
    }
}

pub(crate) fn operation_name_error(dialog: &OperationDialog) -> Option<&'static str> {
    if dialog.plan.sftp_mutation_root().is_none() {
        return dialog.name_error();
    }
    if dialog.plan.operation == Operation::Rename
        && let Some(entry) = dialog.plan.operands.first()
    {
        if !dialog.edited && escaped_rename(entry) {
            return Some("Type a replacement name for the escaped SSH filename");
        }
        if entry.remote_name() == Some(dialog.text.as_bytes()) {
            return Some("Enter a different name for the SSH entry");
        }
    }
    (matches!(dialog.text.as_str(), "" | "." | "..") || dialog.text.contains(['/', '\0']))
        .then_some("Enter one SSH name without slashes, NUL, or dot components")
}

pub(crate) fn escaped_rename(entry: &crate::fs::Entry) -> bool {
    entry.remote_name().map_or_else(
        || entry.name.to_str().is_none(),
        |raw| std::str::from_utf8(raw).is_err(),
    )
}

pub(crate) const REMOTE_DIRECTORY_RENAME_DISABLED: &str =
    "SSH rename cannot replace a directory. Choose Keep both or Skip.";

pub(crate) fn remote_directory_rename(
    state: &crate::operations::State,
    conflict: &crate::operations::PendingConflict,
) -> bool {
    matches!(&conflict.event, crate::operations::Event::Conflict { source, destination, .. }
        if source.may_recurse() && destination.may_recurse())
        && state.history.iter().any(|job| {
            job.id == conflict.id
                && job.plan.operation == Operation::Rename
                && job.plan.sftp_mutation_root().is_some()
        })
}
