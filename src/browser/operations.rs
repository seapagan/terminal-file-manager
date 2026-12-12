use crate::{
    input::Controller,
    operations::{Dialog, Intent, Queue},
    workers::Pool,
};
use std::time::Duration;

#[cfg(test)]
mod tests;

pub(super) fn collect(controller: &mut Controller, queue: &mut Queue, pool: &mut Pool) -> bool {
    let mut changed = false;
    for _ in 0..12 {
        let Some(update) = queue.next(Duration::ZERO) else {
            break;
        };
        for request in controller.complete_operation(update) {
            pool.submit(request);
        }
        changed = true;
    }
    changed | inspect_sftp_on_exit(controller, queue, pool)
}

#[cfg(test)]
fn submit(controller: &mut Controller, queue: &mut Queue) {
    submit_intents(controller, queue, None);
}

pub(super) fn submit_with_pool(controller: &mut Controller, queue: &mut Queue, pool: &Pool) {
    if let Some(request) = controller.app.transfer.request.take()
        && let Err(error) = submit_transfer(controller, queue, pool, request)
    {
        controller.app.reject_operation(error.to_string());
    }
    submit_intents(controller, queue, Some(pool));
}

fn submit_intents(controller: &mut Controller, queue: &mut Queue, pool: Option<&Pool>) {
    for intent in std::mem::take(&mut controller.app.operations.outbox) {
        let result = match intent {
            Intent::Submit(plan, options) => queue
                .submit(plan.clone(), options)
                .map(|id| controller.register_operation(id, plan, options, None)),
            Intent::Preview(plan) => queue.preview(plan).map(|id| {
                if let Some(Dialog::Operation(dialog)) = controller.app.operations.dialog_mut() {
                    dialog.preview_id = Some(id);
                }
            }),
            Intent::Cancel(id) => {
                queue.cancel(id);
                Ok(())
            }
            Intent::Retry(id) => retry(controller, queue, pool, id),
            Intent::Reconcile(id) => reconcile(controller, queue, id, pool),
            Intent::SubmitRetry(plan, options, parent) => queue
                .submit(plan.clone(), options)
                .map(|id| controller.register_operation(id, plan, options, Some(parent))),
        };
        if let Err(error) = result {
            controller.app.reject_operation(error.to_string());
        }
    }
}

fn submit_transfer(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: &Pool,
    request: crate::app::transfer::TransferRequest,
) -> std::io::Result<()> {
    use crate::operations::{OperationPath, Plan, SftpRoute};

    let app = &controller.app;
    let approval = if let Some(destination) = request.destination_pane
        && request.incoming_name.is_none()
    {
        let target =
            crate::app::transfer::TransferTarget::from_pane(&app.panes[destination], destination)?;
        if target.path != request.destination {
            return Err(std::io::Error::other(
                "Destination changed. Reopen the transfer.",
            ));
        }
        let route = match target.path {
            OperationPath::Local(_) => SftpRoute::Download,
            OperationPath::Sftp(_) => SftpRoute::Upload,
        };
        Plan::capture_sftp_transfer(
            app,
            pool,
            request.source,
            destination,
            request.operation,
            route,
            request.options,
        )?
    } else {
        Plan::approve_sftp_target(
            app,
            pool,
            request.source,
            request.destination,
            request.operation,
            request.options,
            request.incoming_name,
        )?
    };
    register_sftp(controller, queue, approval, None)
}

fn register_sftp(
    controller: &mut Controller,
    queue: &mut Queue,
    approval: crate::operations::SftpApproval,
    retry_of: Option<u64>,
) -> std::io::Result<()> {
    let plan = approval.plan().clone();
    let (_, options) = plan.approved_sftp_route().expect("approved SFTP route");
    let id = queue.submit_sftp(approval)?;
    controller.register_operation(id, plan, options, retry_of);
    Ok(())
}

fn reconcile(
    controller: &mut Controller,
    queue: &mut Queue,
    id: u64,
    pool: Option<&Pool>,
) -> std::io::Result<()> {
    let job = controller
        .app
        .operations
        .history
        .iter_mut()
        .find(|job| job.id == id)
        .ok_or_else(|| std::io::Error::other("Unknown job"))?;
    if !job.can_reconcile() {
        return Err(std::io::Error::other(
            "No reconcilable unknown outcome with retained evidence",
        ));
    }
    let record = job
        .record
        .as_ref()
        .filter(|record| record.unresolved())
        .ok_or_else(|| {
            std::io::Error::other("Only an acknowledged unknown job needs reconciliation")
        })?;
    if job.plan.approved_sftp_route().is_some() {
        let pool = pool.ok_or_else(|| std::io::Error::other("SSH worker pool unavailable"))?;
        queue.reconcile_sftp(id, job.plan.clone(), record.clone(), pool)
    } else {
        queue.reconcile(id, job.plan.clone(), record.clone())
    }?;
    job.state = crate::operations::JobState::Queued;
    job.progress = None;
    controller.app.status =
        format!("Job {id}: checking retained identities and owned staging").into();
    Ok(())
}

fn retry(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: Option<&Pool>,
    id: u64,
) -> std::io::Result<()> {
    let job = controller
        .app
        .operations
        .history
        .iter()
        .find(|job| job.id == id && job.can_retry())
        .ok_or_else(|| std::io::Error::other("No authorised incomplete attempt to retry"))?;
    let record = job.record.as_ref().ok_or_else(|| {
        std::io::Error::other("Job still active; wait for acknowledgement before retry")
    })?;
    let plan = job.plan.retry(record)?;
    let options = job.options;
    submit_retry(controller, queue, pool, id, plan, options)
}

fn submit_retry(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: Option<&Pool>,
    id: u64,
    plan: crate::operations::Plan,
    options: crate::operations::Options,
) -> std::io::Result<()> {
    use crate::operations::Operation;

    match (plan.approved_sftp_route(), plan.operation) {
        (Some(_), _) => {
            let pool = pool.ok_or_else(|| std::io::Error::other("SSH worker pool unavailable"))?;
            register_sftp(controller, queue, plan.approve_sftp_retry(pool)?, Some(id))
        }
        (None, Operation::Delete | Operation::Trash) => {
            preview_retry(controller, queue, id, plan, options)
        }
        (None, _) => {
            let next = queue.submit(plan.clone(), options)?;
            controller.register_operation(next, plan, options, Some(id));
            Ok(())
        }
    }
}

fn preview_retry(
    controller: &mut Controller,
    queue: &mut Queue,
    id: u64,
    plan: crate::operations::Plan,
    options: crate::operations::Options,
) -> std::io::Result<()> {
    let preview_id = queue.preview(plan.clone())?;
    let base = plan.operands[0]
        .local_path()
        .parent()
        .unwrap_or(plan.operands[0].local_path())
        .to_owned();
    controller.app.operations.show_history = false;
    controller.app.operations.scroll = 0;
    controller.app.operations.dialog = Some(Dialog::Operation(Box::new(
        crate::operations::OperationDialog {
            editors: Default::default(),
            plan,
            pane: controller.app.active,
            native_target: base.clone(),
            base,
            text: String::new(),
            incoming: String::new(),
            edited: false,
            field: 0,
            options,
            ready: false,
            preview_id: Some(preview_id),
            track_scope: false,
            retry_of: Some(id),
            error: None,
        },
    )));
    Ok(())
}

pub(super) fn save_state(controller: Controller) -> Result<(), String> {
    if controller.save_session {
        if let Some(snapshot) = &controller.app.operations.exit_snapshot {
            crate::startup::session_store()?.save_snapshot(snapshot)?;
        } else {
            crate::startup::session_store()?.save(&controller.app)?;
        }
    }
    Ok(())
}

pub(super) fn inspect_sftp_on_exit(
    controller: &mut Controller,
    jobs: &mut Queue,
    pool: &Pool,
) -> bool {
    if !std::mem::take(&mut controller.app.operations.inspect_sftp_on_exit) {
        return false;
    }
    let ids: Vec<_> = controller
        .app
        .operations
        .history
        .iter()
        .filter(|job| job.plan.approved_sftp_route().is_some() && job.can_reconcile())
        .map(|job| job.id)
        .collect();
    for id in ids {
        if let Err(error) = reconcile(controller, jobs, id, Some(pool)) {
            controller
                .app
                .notify(crate::notifications::Severity::Warning, error.to_string());
        }
    }
    true
}

pub(super) fn finish_sftp_exit(controller: &mut Controller, config: Option<&std::path::Path>) {
    let state = &mut controller.app.operations;
    let Some(save) = state.sftp_exit_report.take() else {
        return;
    };
    if state.active() || state.unknown_native() || !state.unknown() {
        state.dialog = Some(Dialog::Exit { save });
        return;
    }
    let result = config
        .ok_or_else(|| std::io::Error::other("TFM data directory unavailable"))
        .and_then(|path| crate::operations::write_exit_report(path, &state.history));
    match result {
        Ok(_) => {
            controller.save_session = save;
            controller.quit = true;
        }
        Err(error) => {
            state.dialog = Some(Dialog::SftpExit { save });
            controller.app.notify(
                crate::notifications::Severity::Error,
                format!("Could not save the SFTP recovery report: {error}"),
            );
        }
    }
}
