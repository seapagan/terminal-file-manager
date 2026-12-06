//! Apply ordered SSH storage completions without reviving an old dialogue.
use super::{Controller, Pool};
use crate::{
    notifications::Severity,
    ssh::{
        dialog::hosts,
        persistence::{Command, Completion, Update, Worker},
    },
};
use std::sync::Arc;

pub(super) fn collect(controller: &mut Controller, pool: &mut Pool) -> bool {
    let Some(worker) = &mut pool.ssh_storage else {
        return false;
    };
    let mut changed = false;
    // Apply finished work in submission order before sending the next input.
    while let Some(result) = worker.next() {
        changed |= apply(controller, result);
    }
    if let Some(recent) = controller.ssh_history_update.take() {
        changed |= submit(controller, worker, Command::Recent(recent));
    }
    if let Some(edit) = controller.ssh_profile_change.take() {
        changed |= submit(controller, worker, edit);
    }
    changed
}

fn submit(controller: &mut Controller, worker: &mut Worker, command: Command) -> bool {
    let Err(command) = worker.submit(command) else {
        return false;
    };
    apply(
        controller,
        Completion {
            edit: command.edit(),
            update: Update {
                errors: vec![
                    "SSH storage is busy or unavailable. This change was not started.".into(),
                ],
                ..Update::default()
            },
            write: true,
        },
    )
}

fn apply(controller: &mut Controller, completion: Completion) -> bool {
    let Completion { edit, update, .. } = completion;
    let updated = install(controller, update.history, update.profiles);
    let success = update.errors.is_empty();
    let current = current_edit(controller, edit.as_ref());
    if current && success {
        controller.open_ssh_hosts();
    }
    let severity = if edit.is_some() {
        Severity::Error
    } else {
        Severity::Warning
    };
    for error in update.errors {
        controller.app.notify(severity, crate::ui::clean(&error));
    }
    updated || current || !success
}

fn install(
    controller: &mut Controller,
    history: Option<crate::ssh::history::History>,
    profiles: Option<Vec<crate::ssh::profiles::Profile>>,
) -> bool {
    let updated = history.is_some() || profiles.is_some();
    if let Some(history) = history {
        controller.app.ssh_history = history;
    }
    if let Some(profiles) = profiles {
        controller.app.ssh_profiles = profiles;
    }
    if updated
        && let Some(dialog) = &mut controller.app.ssh_dialog
        && let Some(search) = &mut dialog.hosts
    {
        hosts::rebuild(
            search,
            &controller.app.ssh_history,
            &controller.app.ssh_profiles,
            &dialog.aliases,
        );
        return true;
    }
    false
}

fn current_edit(controller: &mut Controller, edit: Option<&Arc<()>>) -> bool {
    let Some(dialog) = &mut controller.app.ssh_dialog else {
        return false;
    };
    if dialog
        .save_pending
        .as_ref()
        .zip(edit)
        .is_some_and(|(actual, expected)| Arc::ptr_eq(actual, expected))
    {
        dialog.save_pending = None;
        return true;
    }
    false
}

#[cfg(test)]
mod tests;
