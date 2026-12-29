use super::{Action, Controller};
use crate::{
    app::{
        App,
        transfer::{TransferForm, TransferTarget},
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
        stream: false,
        copy_data: app.transfer.copy_data,
    };
    let plan = Plan::capture_transfer_source(&app.panes[id], operation)?;
    if dual && !form.requires_route_approval() {
        if let Some(message) = form.unavailable(&plan, Options::default()) {
            return Err(io::Error::other(message));
        }
        if plan.operands.len() == 1 || matches!(action, Action::CopyQuick | Action::MoveQuick) {
            app.transfer.request =
                Some(form.request(plan, form.target().path.clone(), Options::default()));
            return Ok(());
        }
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
        form.stream = false;
        reset_target(dialog, form.target());
    }
}

pub(super) fn toggle_route(app: &mut App, dialog: &mut OperationDialog) -> bool {
    if let Some(form) = &mut app.transfer.form
        && form.same_endpoint()
    {
        form.stream = !form.stream;
        dialog.error = None;
    }
    true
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
    let source = dialog.pane;
    let mut plan = verify_scope(app, dialog, form)?;
    if let Some(message) = form.unavailable(&plan, dialog.options) {
        return Err(io::Error::other(message));
    }
    let destination = destination(app, dialog, form.target())?;
    plan.incoming_name = incoming_name(&destination, &dialog.incoming)?;
    if let OperationPath::Local(path) = &destination
        && !form.source.is_remote()
    {
        plan.set_destination(path.clone());
        if path == app.panes[source].local_path() {
            plan.capture_destination(&app.panes[source])?;
        }
        app.operations
            .outbox
            .push(Intent::Submit(plan, dialog.options));
    } else {
        app.transfer.request = Some(form.request(plan, destination, dialog.options));
    }
    app.operations.scroll = 0;
    Ok(())
}

fn incoming_name(
    destination: &OperationPath,
    name: &str,
) -> io::Result<Option<std::ffi::OsString>> {
    if name.is_empty() {
        return Ok(None);
    }
    match destination {
        OperationPath::Local(_) => super::operation_dialog::validate_name(name)?,
        OperationPath::Sftp(_) => SftpPath::validate_name(name.as_bytes())?,
    }
    Ok(Some(name.into()))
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
    if let Some(id) = target.pane
        && TransferTarget::from_pane(&app.panes[id], id)?.path != target.path
    {
        return Err(io::Error::other(
            "SSH destination changed. Reopen the transfer.",
        ));
    }
    if !dialog.edited {
        return Ok(target.path.clone());
    }
    if let OperationPath::Local(base) = &target.path {
        return super::operation_dialog::typed_path(&dialog.text, base).map(OperationPath::Local);
    }
    let id = target.pane.expect("SSH transfer target pane");
    let pane = &app.panes[id];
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
