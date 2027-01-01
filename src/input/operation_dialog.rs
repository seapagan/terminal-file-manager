use super::Controller;
use crate::operations::{Dialog, Intent, Operation, OperationDialog, Plan};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::{
    collections::HashMap,
    io,
    path::{Component, PathBuf},
};

pub(super) fn handle(
    controller: &mut Controller,
    dialog: Dialog,
    event: &Event,
    geometry: &crate::ui::Geometry,
) -> Option<Dialog> {
    match dialog {
        Dialog::SftpExit { save } => super::operation_exit::sftp_exit(controller, save, event),
        Dialog::TransferRetry { plan, parent } => {
            transfer_retry(controller, plan, parent, event, geometry)
        }
        Dialog::Exit { save } => super::operation_exit::choices(controller, save, event),
        Dialog::IncidentExit { save, typed } => {
            super::operation_exit::incident(controller, save, typed, event)
        }
        Dialog::Operation(mut dialog) => {
            let keep = match event {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    operation_key(controller, &mut dialog, *key, geometry)
                }
                Event::Paste(text) => {
                    append(controller, &mut dialog, text);
                    true
                }
                _ => true,
            };
            keep.then_some(Dialog::Operation(dialog))
        }
    }
}

fn transfer_retry(
    controller: &mut Controller,
    plan: Box<Plan>,
    parent: u64,
    event: &Event,
    geometry: &crate::ui::Geometry,
) -> Option<Dialog> {
    if let Event::Key(key) = event
        && key.kind == KeyEventKind::Press
        && key.modifiers.is_empty()
    {
        if key.code == KeyCode::Esc {
            controller.app.operations.show_history = true;
            return None;
        }
        if key.code == KeyCode::Enter && geometry.operation_enabled(KeyCode::Enter) {
            let (_, options) = plan.approved_sftp_route().expect("SFTP retry");
            controller
                .app
                .operations
                .outbox
                .push(Intent::SubmitRetry(*plan, options, parent));
            return None;
        }
    }
    Some(Dialog::TransferRetry { plan, parent })
}

fn operation_key(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
    key: KeyEvent,
    geometry: &crate::ui::Geometry,
) -> bool {
    if key.kind == KeyEventKind::Repeat {
        if !matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
            edit_field(controller, dialog, key);
        }
        return true;
    }
    if matches!(key.code, KeyCode::Esc) {
        cancel_preview(controller, dialog);
        return false;
    }
    if matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
        return destructive(controller, dialog, key.code, geometry);
    }
    form_key(controller, dialog, key, geometry)
}

fn form_key(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
    key: KeyEvent,
    geometry: &crate::ui::Geometry,
) -> bool {
    match key.code {
        KeyCode::Enter => submit(controller, dialog, geometry),
        KeyCode::F(3) if controller.app.transfer.form.is_some() => {
            super::operation_transfer::next_target(&mut controller.app, dialog);
            true
        }
        KeyCode::F(4) if geometry.operation_enabled(KeyCode::F(4)) => {
            super::operation_transfer::toggle_route(&mut controller.app, dialog)
        }
        KeyCode::F(2) | KeyCode::Tab => {
            copy_move_key(controller, dialog, key);
            true
        }
        _ => {
            edit_key(controller, dialog, key);
            true
        }
    }
}

fn copy_move_key(controller: &mut Controller, dialog: &mut OperationDialog, key: KeyEvent) {
    if !matches!(dialog.plan.operation, Operation::Copy | Operation::Move) {
        edit_field(controller, dialog, key);
    } else if key.code == KeyCode::F(2) {
        dialog.options.checksum = !dialog.options.checksum;
    } else if dialog.plan.operands.len() == 1 {
        dialog.field = 1 - dialog.field;
    } else {
        edit_field(controller, dialog, key);
    }
}

fn edit_field(controller: &mut Controller, dialog: &mut OperationDialog, key: KeyEvent) {
    let index = dialog.field;
    let mut editor = dialog.editors[index].clone();
    let change = editor.key(field(dialog), key, 65_536);
    dialog.editors[index] = editor;
    changed(controller, dialog, change);
}

fn destructive(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
    key: KeyCode,
    geometry: &crate::ui::Geometry,
) -> bool {
    if key == KeyCode::Enter {
        cancel_preview(controller, dialog);
        return false;
    }
    if dialog.trash_unavailable.is_some() {
        review_trash_as_delete(controller, dialog, key, geometry);
        return true;
    }
    if destructive_key(dialog.plan.operation) != Some(key) {
        return true;
    }
    if !destructive_ready(dialog) {
        controller.app.status = if dialog.error.is_some() {
            "Cannot confirm; folder count failed. Cancel and reopen to retry"
        } else {
            "Cannot confirm until the folder count finishes without errors"
        }
        .into();
        return true;
    }
    submit(controller, dialog, geometry)
}

fn review_trash_as_delete(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
    key: KeyCode,
    geometry: &crate::ui::Geometry,
) {
    if key != KeyCode::F(6) || !geometry.operation_enabled(key) {
        return;
    }
    if let Err(error) = super::operation_mutation::review_trash_as_delete(controller, dialog) {
        dialog.trash_unavailable = None;
        dialog.error = Some(error.to_string());
    }
}

pub(super) fn cancel_preview(controller: &mut Controller, dialog: &OperationDialog) {
    if let Some(id) = dialog.preview_id {
        controller.app.operations.outbox.push(Intent::Cancel(id));
    }
    controller
        .app
        .operations
        .outbox
        .retain(|intent| !matches!(intent, Intent::Preview(_)));
    controller.app.operations.scroll = 0;
}

fn submit(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
    geometry: &crate::ui::Geometry,
) -> bool {
    if dialog.plan.operation.creates_entry()
        && let Some(message) = super::operation_name_error(dialog)
    {
        dialog.error = Some(message.into());
        controller.app.status = message.into();
        return true;
    }
    if !approval_enabled(dialog, geometry) {
        controller.app.status = "Cannot confirm; check the form or enlarge the terminal".into();
        return true;
    }
    if controller.app.transfer.form.is_some() {
        return submit_transfer(controller, dialog, geometry);
    }
    match prepare(controller, dialog) {
        Ok(true) => {
            if dialog.plan.operation.creates_entry() {
                dialog.plan.originating_pane = Some(dialog.pane);
            }
            let intent = dialog.retry_of.map_or_else(
                || Intent::Submit(dialog.plan.clone(), dialog.options),
                |id| Intent::SubmitRetry(dialog.plan.clone(), dialog.options, id),
            );
            controller.app.operations.outbox.push(intent);
            controller.app.operations.scroll = 0;
            false
        }
        Ok(false) => true,
        Err(error) => {
            dialog.error = Some(error.to_string());
            controller.app.notify(
                crate::notifications::Severity::Error,
                format!("Operation not started: {error}"),
            );
            true
        }
    }
}

fn approval_enabled(dialog: &OperationDialog, geometry: &crate::ui::Geometry) -> bool {
    let operation = dialog.plan.operation;
    if let Some(key) = destructive_key(operation) {
        return destructive_ready(dialog) && geometry.operation_enabled(key);
    }
    !operation.creates_entry() || geometry.operation_enabled(KeyCode::Enter)
}

fn destructive_ready(dialog: &OperationDialog) -> bool {
    dialog.ready && dialog.plan.preview.is_some() && dialog.error.is_none()
}

fn submit_transfer(
    controller: &mut Controller,
    dialog: &mut OperationDialog,
    geometry: &crate::ui::Geometry,
) -> bool {
    if let Some(form) = &controller.app.transfer.form
        && form.requires_route_approval()
        && !geometry.operation_enabled(KeyCode::Enter)
    {
        controller.app.status = form
            .unavailable(&dialog.plan, dialog.options)
            .unwrap_or("Enlarge the terminal to review the transfer before confirming")
            .into();
        return true;
    }
    match super::operation_transfer::submit(&mut controller.app, dialog) {
        Ok(()) => false,
        Err(error) => {
            let message = error.to_string();
            controller.app.status = message.clone().into();
            dialog.error = Some(message);
            true
        }
    }
}

fn prepare(controller: &mut Controller, dialog: &mut OperationDialog) -> io::Result<bool> {
    if dialog.plan.sftp_mutation_root().is_some() {
        return super::operation_mutation::prepare(controller, dialog);
    }
    if dialog.track_scope && !dialog.plan.operation.creates_entry() {
        let fresh = Plan::capture(
            &controller.app.panes[dialog.pane],
            dialog.plan.operation,
            dialog.plan.destination.clone(),
        )?;
        if !same_scope(&dialog.plan, &fresh) {
            cancel_preview(controller, dialog);
            dialog.plan = fresh;
            if matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
                dialog.ready = false;
                dialog.preview_id = None;
                controller
                    .app
                    .operations
                    .outbox
                    .push(Intent::Preview(dialog.plan.clone()));
            }
            controller.app.notify(
                crate::notifications::Severity::Warning,
                "Selection changed; review the displayed scope and approve again",
            );
            return Ok(false);
        }
    }
    if let Err(error) = apply_fields(dialog) {
        dialog.error = Some(error.to_string());
        controller.app.status = error.to_string().into();
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn same_scope(a: &Plan, b: &Plan) -> bool {
    if a.operands.len() != b.operands.len() {
        return false;
    }
    let mut counts = HashMap::with_capacity(a.operands.len());
    for entry in &a.operands {
        *counts.entry(entry.approval_key(true)).or_insert(0) += 1;
    }
    b.operands.iter().all(|entry| {
        counts
            .get_mut(&entry.approval_key(true))
            .filter(|count| **count != 0)
            .is_some_and(|count| {
                *count -= 1;
                true
            })
    })
}

#[cfg(test)]
#[test]
fn large_remote_selection_preserves_exact_scope_and_multiplicity() {
    use crate::fs::Entry;
    use russh_sftp::protocol::FileAttributes;

    let mut approved = Plan::mkdir(PathBuf::new());
    approved.operands = (0..10_000)
        .map(|index| {
            let name = [format!("row-{index}-").as_bytes(), b"\xff"].concat();
            let path = [b"/fixture/", name.as_slice()].concat();
            Entry::from_sftp_metadata(
                path.into(),
                name.into(),
                FileAttributes {
                    uid: Some(1000),
                    gid: Some(1000),
                    permissions: Some(0o100644),
                    ..Default::default()
                },
                index,
            )
        })
        .collect();
    let mut fresh = approved.clone();
    fresh.operands.reverse();
    for (order, entry) in fresh.operands.iter_mut().enumerate() {
        entry.remote.as_mut().unwrap().order = order;
        entry.accessed = Some(std::time::SystemTime::UNIX_EPOCH);
    }
    assert!(same_scope(&approved, &fresh));
    fresh.operands[0] = fresh.operands[1].clone();
    assert!(!same_scope(&fresh, &approved));

    let changed = &mut fresh.operands[0];
    let remote = changed.remote.as_mut().unwrap();
    let mut raw = remote.name.as_bytes().to_vec();
    *raw.last_mut().unwrap() = 0xfe;
    remote.name = raw.into();
    fresh.operands[1] = approved.operands[9999].clone();
    assert!(!same_scope(&approved, &fresh));
}

pub(super) fn apply_fields(dialog: &mut OperationDialog) -> io::Result<()> {
    match dialog.plan.operation {
        Operation::Copy | Operation::Move => apply_transfer_fields(dialog),
        Operation::Mkdir | Operation::CreateFile => {
            dialog.plan.set_destination(dialog.base.join(&dialog.text));
            Ok(())
        }
        Operation::Rename => {
            rename_target(dialog).map(|target| dialog.plan.set_destination(target))
        }
        Operation::Permissions(_) => permissions_mode(&dialog.text).map(|mode| {
            dialog.plan.operation = Operation::Permissions(mode);
        }),
        Operation::ReadOnly(_) => dialog
            .text
            .trim()
            .parse::<bool>()
            .map(|read_only| dialog.plan.operation = Operation::ReadOnly(read_only))
            .map_err(|_| io::Error::other("Enter true for read-only or false for writable")),
        _ => Ok(()),
    }
}

fn apply_transfer_fields(dialog: &mut OperationDialog) -> io::Result<()> {
    dialog.plan.set_destination(target(dialog)?);
    if !dialog.incoming.is_empty() {
        validate_name(&dialog.incoming)?;
        dialog.plan.incoming_name = Some(dialog.incoming.clone().into());
    }
    Ok(())
}

fn permissions_mode(text: &str) -> io::Result<u32> {
    let invalid = || io::Error::other("Enter permissions as octal digits from 0000 to 7777");
    let mode =
        u32::from_str_radix(text.trim().trim_start_matches("0o"), 8).map_err(|_| invalid())?;
    if mode > 0o7777 {
        return Err(invalid());
    }
    Ok(mode)
}

fn rename_target(dialog: &OperationDialog) -> io::Result<PathBuf> {
    if !dialog.edited && dialog.plan.operands[0].name.to_str().is_none() {
        return Err(io::Error::other(
            "Displayed name cannot be reused; use Ctrl+a and type a replacement filename",
        ));
    }
    validate_name(&dialog.text)?;
    Ok(dialog.base.join(&dialog.text))
}

fn target(dialog: &OperationDialog) -> io::Result<PathBuf> {
    if dialog.edited {
        typed_path(&dialog.text, &dialog.base)
    } else {
        Ok(dialog.native_target.clone())
    }
}

pub(super) fn typed_path(text: &str, base: &std::path::Path) -> io::Result<PathBuf> {
    if text.is_empty() {
        return Err(io::Error::other("Enter a destination path"));
    }
    if text.contains('\0') {
        return Err(io::Error::other(
            "Destination paths cannot contain null characters",
        ));
    }
    let path = PathBuf::from(text);
    Ok(if path.is_absolute() {
        path
    } else {
        base.join(path)
    })
}

pub(super) fn validate_name(text: &str) -> io::Result<()> {
    let path = std::path::Path::new(text);
    if text.contains('\0')
        || path.components().count() != 1
        || !matches!(path.components().next(), Some(Component::Normal(_)))
    {
        Err(io::Error::other(
            "Enter one filename; use Move to change directories",
        ))
    } else {
        Ok(())
    }
}

fn field(dialog: &mut OperationDialog) -> &mut String {
    if dialog.field == 0 {
        &mut dialog.text
    } else {
        &mut dialog.incoming
    }
}

fn append(controller: &mut Controller, dialog: &mut OperationDialog, text: &str) {
    let index = dialog.field;
    let mut editor = dialog.editors[index].clone();
    let change = editor.insert(field(dialog), text, 65_536);
    dialog.editors[index] = editor;
    changed(controller, dialog, change);
}

fn changed(controller: &mut Controller, dialog: &mut OperationDialog, change: crate::editor::Edit) {
    match change {
        crate::editor::Edit::Rejected => {
            controller.app.status = "Input too long; paste was not added".into()
        }
        crate::editor::Edit::Changed => {
            dialog.error = None;
            dialog.edited |= dialog.field == 0;
        }
        _ => {}
    }
}

fn edit_key(controller: &mut Controller, dialog: &mut OperationDialog, key: KeyEvent) {
    if key.code == KeyCode::Char('a') && key.modifiers == KeyModifiers::CONTROL {
        field(dialog).clear();
        let overwrite = dialog.editors[dialog.field].overwrite;
        dialog.editors[dialog.field] = Default::default();
        dialog.editors[dialog.field].overwrite = overwrite;
        dialog.error = None;
        dialog.edited |= dialog.field == 0;
    } else {
        edit_field(controller, dialog, key);
    }
}

fn destructive_key(operation: Operation) -> Option<KeyCode> {
    match operation {
        Operation::Delete => Some(KeyCode::Char('D')),
        Operation::Trash => Some(KeyCode::Char('T')),
        _ => None,
    }
}
