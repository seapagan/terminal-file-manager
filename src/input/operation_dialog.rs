use super::Controller;
use crate::operations::{Dialog, Intent, Operation, OperationDialog, Plan};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::{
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
    match key.code {
        KeyCode::Enter => submit(controller, dialog, geometry),
        KeyCode::F(3) if controller.app.transfer.form.is_some() => {
            super::operation_transfer::next_target(&mut controller.app, dialog);
            true
        }
        KeyCode::F(4) if geometry.operation_enabled(KeyCode::F(4)) => {
            super::operation_transfer::toggle_route(&mut controller.app, dialog)
        }
        KeyCode::F(2) if matches!(dialog.plan.operation, Operation::Copy | Operation::Move) => {
            dialog.options.checksum = !dialog.options.checksum;
            true
        }
        KeyCode::Tab
            if dialog.plan.operands.len() == 1
                && matches!(dialog.plan.operation, Operation::Copy | Operation::Move) =>
        {
            dialog.field = 1 - dialog.field;
            true
        }
        KeyCode::Char('a') if key.modifiers == KeyModifiers::CONTROL => {
            field(dialog).clear();
            let overwrite = dialog.editors[dialog.field].overwrite;
            dialog.editors[dialog.field] = Default::default();
            dialog.editors[dialog.field].overwrite = overwrite;
            dialog.error = None;
            dialog.edited |= dialog.field == 0;
            true
        }
        _ => {
            edit_field(controller, dialog, key);
            true
        }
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
    let confirm = match dialog.plan.operation {
        Operation::Delete => key == KeyCode::Char('D'),
        _ => key == KeyCode::Char('T'),
    };
    if !confirm {
        return true;
    }
    if !dialog.ready || dialog.plan.preview.is_none() || dialog.error.is_some() {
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
    let approval = match dialog.plan.operation {
        Operation::Delete => Some(KeyCode::Char('D')),
        Operation::Trash => Some(KeyCode::Char('T')),
        Operation::Mkdir | Operation::CreateFile => Some(KeyCode::Enter),
        _ => None,
    };
    if (matches!(dialog.plan.operation, Operation::Delete | Operation::Trash)
        && (!dialog.ready || dialog.plan.preview.is_none() || dialog.error.is_some()))
        || approval.is_some_and(|key| !geometry.operation_enabled(key))
    {
        controller.app.status = "Cannot confirm; check the form or enlarge the terminal".into();
        return true;
    }
    if controller.app.transfer.form.is_some() {
        return submit_transfer(controller, dialog);
    }
    match prepare(controller, dialog) {
        Ok(true) => {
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

fn submit_transfer(controller: &mut Controller, dialog: &mut OperationDialog) -> bool {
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
    a.operands.len() == b.operands.len()
        && a.operands.iter().all(|entry| {
            b.operands.iter().any(|other| {
                entry.path == other.path
                    && entry.remote_path() == other.remote_path()
                    && (entry.remote.is_none()
                        || (entry.size, entry.modified, entry.mode)
                            == (other.size, other.modified, other.mode))
                    && entry.identity == other.identity
                    && entry.kind == other.kind
            })
        })
}

pub(super) fn apply_fields(dialog: &mut OperationDialog) -> io::Result<()> {
    match dialog.plan.operation {
        Operation::Copy | Operation::Move => {
            dialog.plan.set_destination(target(dialog)?);
            if !dialog.incoming.is_empty() {
                validate_name(&dialog.incoming)?;
                dialog.plan.incoming_name = Some(dialog.incoming.clone().into());
            }
        }
        Operation::Mkdir | Operation::CreateFile => {
            dialog.plan.originating_pane = Some(dialog.pane);
            dialog.plan.set_destination(dialog.base.join(&dialog.text));
        }
        Operation::Rename => {
            dialog.plan.set_destination(rename_target(dialog)?);
        }
        Operation::Permissions(_) => {
            let mode = u32::from_str_radix(dialog.text.trim().trim_start_matches("0o"), 8)
                .map_err(|_| {
                    io::Error::other("Enter permissions as octal digits from 0000 to 7777")
                })?;
            if mode > 0o7777 {
                return Err(io::Error::other(
                    "Enter permissions as octal digits from 0000 to 7777",
                ));
            }
            dialog.plan.operation = Operation::Permissions(mode);
        }
        Operation::ReadOnly(_) => {
            dialog.plan.operation =
                Operation::ReadOnly(dialog.text.trim().parse::<bool>().map_err(|_| {
                    io::Error::other("Enter true for read-only or false for writable")
                })?);
        }
        _ => {}
    }
    Ok(())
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
