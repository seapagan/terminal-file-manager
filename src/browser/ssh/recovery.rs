use crate::{
    app::Link,
    input::Controller,
    notifications::Severity,
    ssh::dialog::SessionAction,
    workers::{Pool, RecoveryEvent},
};

pub(super) fn collect(controller: &mut Controller, pool: &mut Pool) -> bool {
    let events = pool.collect_recovery();
    let mut changed = !events.is_empty();
    for event in events {
        apply(controller, pool, event);
    }
    changed |= manage(controller, pool);
    if let Some(dialog) = &mut controller.app.ssh_dialog {
        dialog.link = controller.app.panes[dialog.pane].ssh_link();
    }
    changed
}

fn apply(controller: &mut Controller, pool: &mut Pool, event: RecoveryEvent) {
    let (panes, link, message) = match event {
        RecoveryEvent::Restored(panes) => return restored(controller, pool, panes),
        RecoveryEvent::Lost(panes, true) => (
            panes,
            Link::Reconnecting,
            "SSH connection lost. Reconnecting…".into(),
        ),
        RecoveryEvent::Lost(panes, false) => (
            panes,
            Link::Disconnected,
            "SSH connection lost. Use Alt+s to reconnect.".into(),
        ),
        RecoveryEvent::Stopped(panes, error) => (panes, Link::Disconnected, error),
    };
    for pane in panes {
        controller.app.ssh_unavailable(pane, link);
    }
    controller
        .app
        .notify(Severity::Error, crate::ui::clean(&message));
}

fn manage(controller: &mut Controller, pool: &mut Pool) -> bool {
    let Some(action) = controller.ssh_session_action.take() else {
        return false;
    };
    match action {
        SessionAction::Disconnect(pane) => disconnect(controller, pool, pane),
        SessionAction::Reconnect => reconnect(controller, pool),
        SessionAction::CancelReconnect { pane, context } => cancel(controller, pool, pane, context),
    }
}

fn reconnect(controller: &mut Controller, pool: &mut Pool) -> bool {
    let Some(dialog) = &mut controller.app.ssh_dialog else {
        return false;
    };
    if !pool.prepare_reconnect(dialog) {
        controller.app.status = "Use the SSH host form to establish a connection.".into();
    }
    true
}

fn cancel(controller: &mut Controller, pool: &mut Pool, pane: usize, context: u64) -> bool {
    controller.app.ssh_dialog = None;
    // The replacement may already have started a recovery of its own.
    if controller.app.panes[pane].context == context {
        let cancelled = pool.cancel_recovery(pane);
        if !cancelled.is_empty() {
            for pane in cancelled {
                controller.app.ssh_unavailable(pane, Link::Disconnected);
            }
            controller.app.status = "SSH reconnect cancelled".into();
        }
    }
    true
}

fn disconnect(controller: &mut Controller, pool: &mut Pool, pane: usize) -> bool {
    let Some(request) = controller.app.leave_sftp(pane) else {
        return false;
    };
    pool.release_ssh(pane);
    pool.submit(request);
    controller.app.status = "Returned to the local directory".into();
    true
}

pub(super) fn restored(controller: &mut Controller, pool: &mut Pool, panes: Vec<usize>) {
    for pane in panes {
        if let Some(refresh) = controller.app.refresh_recovered_ssh(pane) {
            pool.submit(refresh);
        }
    }
    controller.app.status = "SSH connection restored".into();
}
