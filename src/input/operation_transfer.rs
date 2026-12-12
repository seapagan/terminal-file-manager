use super::{Action, Controller};
use crate::{
    app::{
        App,
        transfer::{TransferForm, TransferRequest, TransferTarget},
    },
    operations::{Intent, Operation, OperationDialog, OperationPath, Options, Plan, SftpPath},
};
use std::{io, path::PathBuf};

pub(super) fn open(
    controller: &mut Controller,
    action: Action,
    operation: Operation,
    dual: bool,
) -> io::Result<()> {
    let app = &mut controller.app;
    let id = app.active;
    let source = TransferTarget::from_pane(&app.panes[id], id)?;
    let destinations = destinations(app, &source, dual)?;
    let form = TransferForm {
        source,
        destinations,
        selected: 0,
    };
    if dual && let Some(message) = form.unavailable() {
        return Err(io::Error::other(message));
    }
    let plan = Plan::capture_transfer_source(&app.panes[id], operation)?;
    if dual && (plan.operands.len() == 1 || matches!(action, Action::CopyQuick | Action::MoveQuick))
    {
        app.transfer.request = Some(TransferRequest {
            source: id,
            destination: form.target().path.clone(),
            destination_pane: form.target().pane,
            operation,
            options: Options::default(),
            incoming_name: None,
        });
        return Ok(());
    }
    let native_target = form
        .target()
        .path
        .as_local()
        .map_or_else(PathBuf::new, std::path::Path::to_path_buf);
    super::operations::open_dialog(controller, plan, native_target);
    let Some(crate::operations::Dialog::Operation(dialog)) = &mut controller.app.operations.dialog
    else {
        unreachable!("opened transfer dialog");
    };
    reset_target(dialog, form.target());
    controller.app.transfer.form = Some(form);
    Ok(())
}

fn destinations(app: &App, source: &TransferTarget, dual: bool) -> io::Result<Vec<TransferTarget>> {
    let opposite = 1 - app.active;
    let other = TransferTarget::from_pane(&app.panes[opposite], opposite);
    if dual {
        return Ok(vec![other?]);
    }
    let mut targets = vec![source.clone()];
    if source.is_remote() && app.panes[opposite].is_remote() {
        targets.push(TransferTarget::local(app.relative_path_base.clone()));
    }
    if let Ok(other) = other
        && (source.is_remote() != other.is_remote()
            || (other.is_remote()
                && !app.panes[app.active].shares_sftp_context(&app.panes[opposite])))
    {
        targets.push(other);
    }
    Ok(targets)
}

pub(super) fn next_target(app: &mut App, dialog: &mut OperationDialog) {
    let Some(form) = &mut app.transfer.form else {
        return;
    };
    if form.destinations.len() > 1 {
        form.selected = (form.selected + 1) % form.destinations.len();
        reset_target(dialog, form.target());
    }
}

fn reset_target(dialog: &mut OperationDialog, target: &TransferTarget) {
    let text = match &target.path {
        OperationPath::Local(path) => path.to_str().unwrap_or(""),
        OperationPath::Sftp(path) => str::from_utf8(path.as_bytes()).unwrap_or(""),
    };
    dialog.text = text.into();
    dialog.native_target = target
        .path
        .as_local()
        .map_or_else(PathBuf::new, std::path::Path::to_path_buf);
    dialog.editors[0] = Default::default();
    dialog.field = 0;
    dialog.edited = false;
    dialog.error = None;
}

pub(super) fn submit(app: &mut App, dialog: &mut OperationDialog) -> io::Result<()> {
    let form = app.transfer.form.as_ref().expect("transfer form");
    if let Some(message) = form.unavailable() {
        return Err(io::Error::other(message));
    }
    let source = dialog.pane;
    let fresh = verify_scope(app, dialog, form)?;
    let target = form.target();
    let destination = destination(app, dialog, target)?;
    let incoming_name = if dialog.incoming.is_empty() {
        None
    } else {
        super::operation_dialog::validate_name(&dialog.incoming)?;
        Some(dialog.incoming.clone().into())
    };
    if let OperationPath::Local(path) = &destination
        && !form.source.is_remote()
    {
        let mut plan = fresh;
        plan.set_destination(path.clone());
        if path == app.panes[source].local_path() {
            plan.capture_destination(&app.panes[source])?;
        }
        plan.incoming_name = incoming_name;
        app.operations
            .outbox
            .push(Intent::Submit(plan, dialog.options));
    } else {
        let destination_pane = (destination == target.path)
            .then_some(target.pane)
            .flatten();
        app.transfer.request = Some(TransferRequest {
            source,
            destination,
            destination_pane,
            operation: fresh.operation,
            options: dialog.options,
            incoming_name,
        });
    }
    app.operations.scroll = 0;
    Ok(())
}

fn verify_scope(app: &App, dialog: &mut OperationDialog, form: &TransferForm) -> io::Result<Plan> {
    let source = dialog.pane;
    if form.source.path != TransferTarget::from_pane(&app.panes[source], source)?.path {
        return Err(io::Error::other(
            "Source directory changed. Reopen the transfer.",
        ));
    }
    let fresh = Plan::capture_transfer_source(&app.panes[source], dialog.plan.operation)?;
    if !super::operation_dialog::same_scope(&dialog.plan, &fresh) {
        if fresh.operands.len() != 1 {
            dialog.incoming.clear();
            dialog.editors[1] = Default::default();
            dialog.field = 0;
        }
        dialog.plan = fresh;
        return Err(io::Error::other(
            "Selection changed. Review the displayed scope and approve again.",
        ));
    }
    Ok(fresh)
}

fn destination(
    app: &App,
    dialog: &OperationDialog,
    target: &TransferTarget,
) -> io::Result<OperationPath> {
    if !dialog.edited {
        return Ok(target.path.clone());
    }
    if let OperationPath::Local(base) = &target.path {
        return super::operation_dialog::typed_path(&dialog.text, base).map(OperationPath::Local);
    }
    let id = target.pane.expect("SSH transfer target pane");
    let pane = &app.panes[id];
    if TransferTarget::from_pane(pane, id)?.path != target.path {
        return Err(io::Error::other(
            "SSH destination changed. Reopen the transfer.",
        ));
    }
    let (endpoint, identity, base) = pane.sftp_operation_location()?;
    let raw = remote_destination(base, &dialog.text)?;
    SftpPath::new(endpoint.clone(), identity.clone(), &raw).map(OperationPath::Sftp)
}

fn remote_destination(base: &[u8], text: &str) -> io::Result<Vec<u8>> {
    if text.is_empty() {
        return Err(io::Error::other("Enter a destination path"));
    }
    if text.starts_with('/') {
        return Ok(text.as_bytes().to_vec());
    }
    let mut raw = base.to_vec();
    if raw != b"/" {
        raw.push(b'/');
    }
    raw.extend_from_slice(text.as_bytes());
    Ok(raw)
}
