use crate::{
    input::Controller,
    operations::{Dialog, Intent, Options, Plan, Queue},
    workers::Pool,
};
use std::time::Duration;

#[cfg(test)]
mod retry_tests;
#[cfg(test)]
mod sftp_mutation_tests;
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
    changed | inspect_sftp_on_exit(controller, queue, pool) | collect_sftp_exit(controller)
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
            Intent::Submit(plan, options) => {
                submit_plan(controller, queue, pool, plan, options, None)
            }
            Intent::Preview(plan) => start_preview(controller, queue, pool, plan),
            Intent::Cancel(id) => {
                queue.cancel(id);
                Ok(())
            }
            Intent::Retry(id) => retry(controller, queue, pool, id),
            Intent::Reconcile(id) => reconcile(controller, queue, id, pool),
            Intent::SubmitRetry(plan, options, parent) => {
                if plan.approved_sftp_route().is_some() && plan.sftp_mutation_root().is_none() {
                    submit_transfer_retry(controller, queue, pool, plan, parent)
                } else {
                    submit_plan(controller, queue, pool, plan, options, Some(parent))
                }
            }
        };
        if let Err(error) = result {
            controller.app.reject_operation(error.to_string());
        }
    }
}

fn submit_plan(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: Option<&Pool>,
    plan: Plan,
    options: Options,
    retry_of: Option<u64>,
) -> std::io::Result<()> {
    if plan.sftp_mutation_root().is_some() {
        require_destructive_preview(&plan)?;
        let approval = plan.approve_sftp_mutation(require_pool(pool)?)?;
        return register_sftp(controller, queue, approval, retry_of);
    }
    queue
        .submit(plan.clone(), options)
        .map(|id| controller.register_operation(id, plan, options, retry_of))
}

fn require_destructive_preview(plan: &Plan) -> std::io::Result<()> {
    use crate::operations::Operation;
    if plan.preview.is_some() {
        return Ok(());
    }
    let message = match plan.operation {
        Operation::Delete => "Review and confirm an SSH deletion preview first",
        Operation::Trash => "Review and confirm an SSH Trash preview first",
        _ => return Ok(()),
    };
    Err(std::io::Error::other(message))
}

fn enqueue_preview(queue: &mut Queue, pool: Option<&Pool>, plan: Plan) -> std::io::Result<u64> {
    if plan.sftp_mutation_root().is_some() {
        queue.preview_sftp(plan.approve_sftp_mutation(require_pool(pool)?)?)
    } else {
        queue.preview(plan)
    }
}

fn start_preview(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: Option<&Pool>,
    plan: Plan,
) -> std::io::Result<()> {
    let result = enqueue_preview(queue, pool, plan);
    if let Some(Dialog::Operation(dialog)) = controller.app.operations.dialog_mut() {
        match &result {
            Ok(id) => dialog.preview_id = Some(*id),
            Err(error) if dialog.plan.sftp_mutation_root().is_some() => {
                dialog.preview_id = None;
                dialog.ready = false;
                dialog.error = Some(error.to_string());
            }
            Err(_) => {}
        }
    }
    result.map(|_| ())
}

fn require_pool(pool: Option<&Pool>) -> std::io::Result<&Pool> {
    pool.ok_or_else(|| std::io::Error::other("SSH worker pool unavailable"))
}

fn submit_transfer(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: &Pool,
    request: crate::app::transfer::TransferRequest,
) -> std::io::Result<()> {
    let approval = crate::operations::Plan::approve_sftp_request(request, &controller.app, pool)?;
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
            "No retained recovery evidence to inspect",
        ));
    }
    let record = job
        .record
        .as_deref()
        .filter(|record| record.reconcilable())
        .ok_or_else(|| {
            std::io::Error::other("Only a stopped job with recovery evidence can be inspected")
        })?;
    if job.plan.approved_sftp_route().is_some() {
        let pool = pool.ok_or_else(|| std::io::Error::other("SSH worker pool unavailable"))?;
        queue.reconcile_sftp(id, job.plan.clone(), record.clone(), pool)
    } else {
        queue.reconcile(id, job.plan.clone(), record.clone())
    }?;
    job.state = crate::operations::JobState::Queued;
    job.progress = None;
    controller.app.status = if job.plan.approved_sftp_route().is_some() {
        format!("Job {id}: inspecting recovery paths")
    } else {
        format!("Job {id}: checking retained identities and owned staging")
    }
    .into();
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

    if matches!(plan.operation, Operation::Delete | Operation::Trash) {
        return preview_retry(controller, queue, pool, id, plan, options);
    }
    if let Some((route, _)) = plan.approved_sftp_route() {
        use crate::operations::SftpRoute;
        if matches!(route, SftpRoute::SameEndpointStream | SftpRoute::Relay) {
            let state = &mut controller.app.operations;
            state.show_history = false;
            state.scroll = 0;
            state.dialog = Some(Dialog::TransferRetry {
                plan: Box::new(plan),
                parent: id,
            });
            return Ok(());
        }
        if route != SftpRoute::Standalone {
            return submit_transfer_retry(controller, queue, pool, plan, id);
        }
    }
    submit_plan(controller, queue, pool, plan, options, Some(id))
}

fn submit_transfer_retry(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: Option<&Pool>,
    plan: Plan,
    parent: u64,
) -> std::io::Result<()> {
    if !controller
        .app
        .operations
        .history
        .iter()
        .any(|job| job.id == parent && job.can_retry())
    {
        return Err(std::io::Error::other(
            "Retry no longer available for this job",
        ));
    }
    let approval = plan.approve_sftp_retry(require_pool(pool)?)?;
    register_sftp(controller, queue, approval, Some(parent))
}

fn preview_retry(
    controller: &mut Controller,
    queue: &mut Queue,
    pool: Option<&Pool>,
    id: u64,
    plan: Plan,
    options: Options,
) -> std::io::Result<()> {
    let preview_id = enqueue_preview(queue, pool, plan.clone())?;
    let base = plan
        .operands
        .first()
        .and_then(crate::fs::Entry::native_path)
        .map(|path| path.parent().unwrap_or(path).to_owned())
        .unwrap_or_default();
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
            trash_unavailable: None,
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

pub(super) fn start_sftp_exit(
    controller: &mut Controller,
    config: Option<&std::path::Path>,
    pool: &Pool,
) {
    let state = &mut controller.app.operations;
    let Some(save) = state.sftp_exit_report.take() else {
        return;
    };
    if !state.can_save_sftp_report() {
        state.dialog = Some(Dialog::Exit { save });
        return;
    }
    state.dialog = Some(Dialog::SftpExit { save });
    state.sftp_exit_error = None;
    let (Some(config), Some(runtime)) = (config, pool.operation_runtime()) else {
        state.sftp_exit_error =
            Some("Recovery report directory or background worker unavailable".into());
        return;
    };
    let config = config.to_owned();
    let jobs = crate::operations::exit_report_jobs(&state.history);
    let (send, result) = tokio::sync::oneshot::channel();
    runtime.spawn_blocking(move || {
        let _ = send.send(crate::operations::write_exit_report(&config, &jobs));
    });
    state.sftp_exit_publication = Some(crate::operations::ReportPublication {
        save_session: save,
        result,
    });
}

fn collect_sftp_exit(controller: &mut Controller) -> bool {
    use tokio::sync::oneshot::error::TryRecvError;
    let state = &mut controller.app.operations;
    let Some(publication) = &mut state.sftp_exit_publication else {
        return false;
    };
    let result = match publication.result.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return false,
        Err(TryRecvError::Closed) => Err(std::io::Error::other("Report worker stopped")),
    };
    let save = publication.save_session;
    state.sftp_exit_publication = None;
    match result {
        Ok(_) => {
            controller.save_session = save;
            controller.quit = true;
        }
        Err(error) => {
            state.dialog = Some(Dialog::SftpExit { save });
            state.sftp_exit_error = Some(error.to_string());
        }
    }
    true
}
