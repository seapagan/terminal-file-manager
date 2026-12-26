use super::{Action, Controller};
use crate::{
    operations::{Dialog, Intent, Operation, OperationDialog, Options, Plan},
    ui::Geometry,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};

pub(super) fn action(controller: &mut Controller, action: Action, geometry: &Geometry) -> bool {
    if action == Action::Notifications {
        super::notifications::open(controller);
        return true;
    }
    if action == Action::Jobs {
        let state = &mut controller.app.operations;
        state.show_history = !state.show_history;
        state.jobs_evidence = false;
        state.scroll = 0;
        if !state.show_history {
            state.resume_dialog();
        }
        return true;
    }
    let Some(operation) = operation_for(action) else {
        return false;
    };
    if let Err(error) = open(controller, action, operation, geometry) {
        controller.app.reject_operation(error.to_string());
    }
    true
}

fn operation_for(action: Action) -> Option<Operation> {
    Some(match action {
        Action::Copy | Action::CopyQuick => Operation::Copy,
        Action::Move | Action::MoveQuick => Operation::Move,
        Action::Mkdir => Operation::Mkdir,
        Action::CreateFile => Operation::CreateFile,
        Action::Rename => Operation::Rename,
        Action::Trash => Operation::Trash,
        Action::Delete => Operation::Delete,
        Action::Attributes => {
            if cfg!(unix) {
                Operation::Permissions(0)
            } else {
                Operation::ReadOnly(false)
            }
        }
        _ => return None,
    })
}

fn open(
    controller: &mut Controller,
    action: Action,
    operation: Operation,
    geometry: &Geometry,
) -> std::io::Result<()> {
    if let Some(message) = routine_feedback(controller, operation, geometry) {
        controller.app.status = message.into();
        return Ok(());
    }
    let dual = geometry.panes.iter().all(Option::is_some);
    if matches!(operation, Operation::Copy | Operation::Move)
        && controller.app.panes.iter().any(crate::app::Pane::is_remote)
    {
        return super::operation_transfer::open(controller, action, operation, dual);
    }
    if controller.app.panes[controller.app.active].is_remote() {
        return super::operation_mutation::open(controller, operation);
    }
    open_native(controller, action, operation, geometry)
}

fn open_native(
    controller: &mut Controller,
    action: Action,
    operation: Operation,
    geometry: &Geometry,
) -> std::io::Result<()> {
    let pane = controller.app.active;
    let base = controller.app.panes[pane].local_path().clone();
    let destination = initial_destination(controller, operation);
    let mut plan = if operation == Operation::Mkdir {
        Plan::mkdir(base.clone())
    } else if operation == Operation::CreateFile {
        Plan::create_file(base.clone())
    } else {
        Plan::capture(&controller.app.panes[pane], operation, destination.clone())?
    };
    if let Err(error) = validate_single(&plan) {
        controller.app.status = error.to_string().into();
        return Ok(());
    }
    capture_target(controller, &mut plan, geometry)?;
    if immediate(action, &plan, geometry) {
        controller
            .app
            .operations
            .outbox
            .push(Intent::Submit(plan, Options::default()));
        return Ok(());
    }
    let native_target = destination.unwrap_or_else(|| base.clone());
    open_dialog(controller, plan, native_target);
    Ok(())
}

fn routine_feedback(
    controller: &Controller,
    operation: Operation,
    geometry: &Geometry,
) -> Option<&'static str> {
    let pane = &controller.app.panes[controller.app.active];
    if pane.pending.is_some() {
        return Some("Wait for the directory to finish loading");
    }
    if pane.error.is_some() {
        return None;
    }
    if !operation.creates_entry()
        && if pane.is_remote() {
            pane.current().is_none()
                && !pane
                    .visible
                    .iter()
                    .any(|&index| pane.marked(&pane.entries[index]))
        } else {
            pane.eligible().is_empty()
        }
    {
        return Some("No visible entry selected");
    }
    if matches!(operation, Operation::Copy | Operation::Move)
        && geometry.panes.iter().all(Option::is_some)
        && controller.app.panes[1 - controller.app.active]
            .pending
            .is_some()
    {
        return Some("Wait for the destination directory to finish loading");
    }
    None
}

pub(super) fn open_dialog(
    controller: &mut Controller,
    plan: Plan,
    native_target: std::path::PathBuf,
) {
    controller.app.operations.scroll = 0;
    let pane = controller.app.active;
    let base = controller.app.panes[pane]
        .native_path()
        .cloned()
        .unwrap_or_default();
    let text = initial_text(&plan, &native_target);
    let destructive = matches!(plan.operation, Operation::Delete | Operation::Trash);
    if destructive {
        controller
            .app
            .operations
            .outbox
            .push(Intent::Preview(plan.clone()));
    }
    controller.app.popup = false;
    controller.app.close_help();
    controller.app.operations.dialog = Some(Dialog::Operation(Box::new(OperationDialog {
        editors: Default::default(),
        plan,
        pane,
        base,
        native_target,
        text,
        incoming: String::new(),
        edited: false,
        field: 0,
        options: Options::default(),
        ready: !destructive,
        preview_id: None,
        track_scope: true,
        retry_of: None,
        trash_unavailable: None,
        error: None,
    })));
}

fn initial_destination(
    controller: &Controller,
    operation: Operation,
) -> Option<std::path::PathBuf> {
    let pane = controller.app.active;
    match operation {
        Operation::Copy | Operation::Move => {
            Some(controller.app.panes[1 - pane].local_path().clone())
        }
        Operation::Mkdir | Operation::CreateFile | Operation::Rename => {
            Some(controller.app.panes[pane].local_path().clone())
        }
        _ => None,
    }
}

fn capture_target(
    controller: &Controller,
    plan: &mut Plan,
    geometry: &Geometry,
) -> std::io::Result<()> {
    let pane = controller.app.active;
    match plan.operation {
        Operation::Copy | Operation::Move
            if geometry.panes.iter().all(Option::is_some)
                || controller.app.panes[1 - pane].directory.is_some() =>
        {
            plan.capture_destination(&controller.app.panes[1 - pane])?;
        }
        Operation::Mkdir | Operation::CreateFile => {
            plan.capture_destination(&controller.app.panes[pane])?
        }
        _ => {}
    }
    Ok(())
}

fn immediate(action: Action, plan: &Plan, geometry: &Geometry) -> bool {
    if !matches!(plan.operation, Operation::Copy | Operation::Move)
        || !geometry.panes.iter().all(Option::is_some)
    {
        return false;
    }
    plan.operands.len() == 1 || matches!(action, Action::CopyQuick | Action::MoveQuick)
}

pub(super) fn validate_single(plan: &Plan) -> std::io::Result<()> {
    if plan.operation == Operation::Rename && plan.operands.len() != 1 {
        return Err(std::io::Error::other("Select one entry to rename"));
    }
    if matches!(
        plan.operation,
        Operation::Permissions(_) | Operation::ReadOnly(_)
    ) {
        validate_attribute_scope(plan)?;
    }
    Ok(())
}

fn validate_attribute_scope(plan: &Plan) -> std::io::Result<()> {
    use crate::fs::EntryKind::{Directory, File, Link};

    let sftp = plan.sftp_mutation_root().is_some();
    if plan.operands.iter().all(|entry| match entry.kind {
        File | Directory => true,
        Link => sftp,
        _ => false,
    }) {
        return Ok(());
    }
    Err(std::io::Error::other(if sftp {
        "Cannot change SSH permissions on unsupported special entries"
    } else {
        "Cannot change attributes of links or special entries; linked targets stay unchanged"
    }))
}

fn initial_text(plan: &Plan, target: &std::path::Path) -> String {
    match plan.operation {
        Operation::Mkdir | Operation::CreateFile => String::new(),
        Operation::Rename => rename_text(&plan.operands[0]),
        Operation::Permissions(_) => format!("{:04o}", plan.operands[0].mode.unwrap_or(0) & 0o7777),
        Operation::ReadOnly(_) => "true".into(),
        _ => target.to_str().unwrap_or("").into(),
    }
}

fn rename_text(entry: &crate::fs::Entry) -> String {
    if let Some(raw) = entry.remote_name() {
        return std::str::from_utf8(raw).unwrap_or_default().to_owned();
    }
    entry
        .name
        .to_str()
        .map_or_else(|| format!("{:?}", entry.name), str::to_owned)
}

pub(super) fn handle(controller: &mut Controller, event: &Event, geometry: &Geometry) -> bool {
    if interrupt(event) {
        exit(controller, false);
        return true;
    }
    if controller.app.diagnostics {
        if controller.app.operations.waiting_exit.is_some() {
            waiting(controller, event, geometry);
            return true;
        }
        return false;
    }
    if scroll(controller, event, geometry) {
        return true;
    }
    if modal_click(controller, event, geometry) {
        return true;
    }
    if let Some(dialog) = controller.app.operations.dialog.take() {
        handle_dialog(controller, dialog, event, geometry);
        return true;
    }
    if controller.app.operations.waiting_exit.is_some() {
        waiting(controller, event, geometry);
        return true;
    }
    if editing_surface(controller) {
        return false;
    }
    let handled = super::operation_jobs::handle(controller, event, geometry);
    if !controller.app.operations.show_history {
        controller.app.operations.resume_dialog();
    }
    handled
}

fn handle_dialog(controller: &mut Controller, dialog: Dialog, event: &Event, geometry: &Geometry) {
    controller.app.operations.dialog =
        super::operation_dialog::handle(controller, dialog, event, geometry);
    if controller.app.operations.dialog.is_none() {
        controller.app.transfer.form = None;
    }
    if controller.app.operations.dialog.is_none()
        && !controller.app.operations.show_history
        && !controller.app.operations.conflicts.is_empty()
    {
        controller.app.operations.scroll = 0;
    }
}

fn waiting(controller: &mut Controller, event: &Event, geometry: &Geometry) {
    if !controller.app.diagnostics
        && !editing_surface(controller)
        && super::operation_jobs::handle(controller, event, geometry)
    {
        return;
    }
    if matches!(event, Event::Key(key) if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press)
    {
        controller.app.operations.waiting_exit = None;
        controller.app.operations.exit_snapshot = None;
    }
}

fn scroll(controller: &mut Controller, event: &Event, geometry: &Geometry) -> bool {
    let state = &mut controller.app.operations;
    if state.dialog.is_none() && !state.show_history && state.conflicts.is_empty() {
        return false;
    }
    let limit = geometry.operation_scroll_limit;
    state.scroll = state.scroll.min(limit);
    let page = if state.show_history && state.dialog.is_none() {
        geometry.operation_page_height()
    } else {
        8
    };
    let Some(delta) = scroll_delta(event, geometry, page) else {
        return false;
    };
    state.scroll = state.scroll.saturating_add_signed(delta).min(limit);
    true
}

fn scroll_delta(event: &Event, geometry: &Geometry, page: isize) -> Option<isize> {
    match event {
        Event::Key(key) => match key.code {
            KeyCode::PageUp | KeyCode::PageDown if key.kind != KeyEventKind::Press => Some(0),
            KeyCode::PageUp => Some(-page),
            KeyCode::PageDown => Some(page),
            _ => None,
        },
        Event::Mouse(mouse) => {
            let delta = match mouse.kind {
                MouseEventKind::ScrollUp => -3,
                MouseEventKind::ScrollDown => 3,
                _ => return None,
            };
            Some(
                if geometry.operation_scroll_contains(mouse.column, mouse.row) {
                    delta
                } else {
                    0
                },
            )
        }
        _ => None,
    }
}

pub(super) fn interrupt(event: &Event) -> bool {
    matches!(event, Event::Key(key)
        if key.kind != KeyEventKind::Release
        && key.code == KeyCode::Char('c')
        && key.modifiers == KeyModifiers::CONTROL)
}

fn editing_surface(controller: &Controller) -> bool {
    controller.filter_before.is_some()
        || controller.app.help
        || controller.app.popup
        || controller.app.view_menu.is_some()
        || controller.app.profile_menu.is_some()
}

fn modal_click(controller: &mut Controller, event: &Event, geometry: &Geometry) -> bool {
    if let Event::Mouse(mouse) = event
        && (controller.app.operations.dialog.is_some()
            || controller.app.operations.waiting_exit.is_some())
        && mouse.kind == MouseEventKind::Down(MouseButton::Left)
    {
        if let Some(target) = geometry.operation_target(mouse.column, mouse.row) {
            return activate_control(controller, target, geometry);
        }
        return true;
    }
    false
}

pub(super) fn activate_control(
    controller: &mut Controller,
    target: crate::ui::OperationTarget,
    geometry: &Geometry,
) -> bool {
    match target {
        crate::ui::OperationTarget::Key(key) => handle(
            controller,
            &Event::Key(crossterm::event::KeyEvent::new(key, KeyModifiers::NONE)),
            geometry,
        ),
        crate::ui::OperationTarget::Job(index) => {
            let state = &mut controller.app.operations;
            if state.dialog.is_none() && state.show_history && index < state.history.len() {
                state.cursor = index;
                state.scroll = 0;
            }
            true
        }
        crate::ui::OperationTarget::Field(index) => {
            if let Some(Dialog::Operation(dialog)) = &mut controller.app.operations.dialog {
                dialog.field = index.min(1);
            }
            true
        }
    }
}

pub(super) fn exit(controller: &mut Controller, save: bool) {
    super::operation_exit::request(controller, save);
}

pub(crate) fn check_exit(controller: &mut Controller) {
    super::operation_exit::check(controller);
}
