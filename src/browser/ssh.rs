use super::{Controller, Pool};
mod recovery;
#[cfg(test)]
mod tests;
use crate::{
    notifications::Severity,
    ssh::{
        dialog::{EditSource, Field, Search, hosts},
        key_picker::Picker,
    },
};

pub(super) fn input_pending(controller: &Controller) -> std::io::Result<bool> {
    if controller
        .app
        .ssh_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.connecting)
    {
        return crossterm::event::poll(std::time::Duration::ZERO);
    }
    Ok(false)
}

pub(super) fn collect(controller: &mut Controller, pool: &mut Pool, input_pending: bool) -> bool {
    let changed = collect_retired(controller, pool) | recovery::collect(controller, pool);
    let Some(dialog) = &mut controller.app.ssh_dialog else {
        pool.cancel_ssh();
        pool.cancel_ssh_scans();
        return changed;
    };
    if !dialog.connecting {
        pool.cancel_ssh();
        let capabilities = pool.ssh_capabilities(dialog.pane);
        let updated = dialog.session_menu && dialog.capabilities != capabilities;
        dialog.capabilities = capabilities;
        return collect_hosts(controller, pool)
            | collect_duplicate(controller, pool)
            | collect_picker(controller, pool)
            | changed
            | updated;
    }
    if let Some(request) = controller.ssh_request.take() {
        pool.cancel_ssh_scans();
        pool.connect_ssh(
            request,
            dialog.reconnect.then_some(dialog.pane),
            controller.preferences.ssh.allow_group_writable_config,
        );
    }
    // Dispatch input already queued for the old frame before publishing the next offer.
    if input_pending {
        return changed;
    }
    if let Some(offer) = pool.ssh_offer() {
        dialog.show_offer(offer);
        return true;
    }
    if let Some(result) = pool.ssh_result() {
        return complete(controller, pool, result);
    }
    changed
}

fn collect_retired(controller: &mut Controller, pool: &mut Pool) -> bool {
    if let Some(Err(error)) = pool.retired_ssh() {
        controller.app.notify(
            Severity::Error,
            format!(
                "SSH disconnect failed: {}",
                crate::ui::clean(&error.to_string())
            ),
        );
        return true;
    }
    false
}

fn collect_hosts(controller: &mut Controller, pool: &mut Pool) -> bool {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    let Some(search) = &mut dialog.hosts else {
        return false;
    };
    if std::mem::take(&mut dialog.discover_hosts) {
        pool.scan_ssh_hosts(controller.preferences.ssh.allow_group_writable_config);
    }
    let Some(result) = pool.ssh_hosts() else {
        return false;
    };
    match result {
        Ok(discovery) => {
            dialog.aliases = discovery.aliases;
            hosts::rebuild(
                search,
                &controller.app.ssh_history,
                &controller.app.ssh_profiles,
                &dialog.aliases,
            );
            if let Some((count, error)) = discovery.skipped_includes {
                controller.app.notify(
                    Severity::Warning,
                    format!(
                        "OpenSSH Include candidates skipped ({count}). {}",
                        crate::ui::clean(&error.to_string())
                    ),
                );
            }
        }
        Err(error) => controller.app.notify(
            Severity::Error,
            format!(
                "Could not discover OpenSSH hosts: {}",
                crate::ui::clean(&error.to_string())
            ),
        ),
    }
    true
}

fn collect_duplicate(controller: &mut Controller, pool: &mut Pool) -> bool {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    if let Some(alias) = dialog.duplicate_alias.take() {
        pool.duplicate_ssh_host(
            alias,
            controller.preferences.ssh.allow_group_writable_config,
        );
    }
    if !dialog.duplicate_pending {
        return false;
    }
    let Some(result) = pool.ssh_duplicate() else {
        return false;
    };
    dialog.duplicate_pending = false;
    dialog.input_stage = Default::default();
    match result {
        Ok(draft) => {
            dialog.edit_profile(EditSource::New, Some(draft.profile));
            dialog.draft_note = draft.warning;
        }
        Err(error) => {
            dialog.edit_profile(EditSource::New, None);
            dialog.draft_note = Some(format!(
                "Could not copy OpenSSH settings: {}",
                crate::ui::clean(&error.to_string())
            ));
        }
    }
    true
}

fn collect_picker(controller: &mut Controller, pool: &mut Pool) -> bool {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    match dialog.picker.as_ref() {
        Some(Picker::Requested) => {
            pool.scan_ssh_keys();
            dialog.picker = Some(Picker::Loading);
            true
        }
        Some(Picker::Loading) => {
            let Some(result) = pool.ssh_keys() else {
                return false;
            };
            match result {
                Ok(paths) => {
                    dialog.picker = Some(Picker::Search(Search::new(paths, |path| {
                        path.file_name()
                            .expect("scanned key name")
                            .to_string_lossy()
                            .into_owned()
                    })))
                }
                Err(error) => {
                    dialog.picker = None;
                    controller
                        .app
                        .notify(Severity::Error, crate::ui::clean(&error.to_string()));
                }
            }
            true
        }
        _ => false,
    }
}

fn complete(
    controller: &mut Controller,
    pool: &mut Pool,
    result: Result<crate::workers::ConnectResult, String>,
) -> bool {
    match result {
        Ok(crate::workers::ConnectResult::Recovered(old, next)) => {
            let panes = pool.restore_connection(&old, next);
            recovery::restored(controller, pool, panes);
            controller.app.ssh_dialog = None;
            controller.app.context_help = None;
        }
        Ok(crate::workers::ConnectResult::Opened(connected)) => {
            let pane = controller
                .app
                .ssh_dialog
                .as_ref()
                .expect("SSH dialogue")
                .pane;
            let identity = connected.session.filesystem_identity();
            pool.install_connection(pane, connected.session);
            controller.app.install_sftp(
                pane,
                connected.path,
                connected.rows,
                connected.endpoint.clone(),
                identity,
            );
            pool.discover_ssh(pane);
            controller.ssh_history_update = Some(connected.recent);
            controller.app.ssh_dialog = None;
            controller.app.context_help = None;
            controller.app.active = pane;
            controller.app.sidebar = controller.app.panes[pane].sidebar;
            controller.app.status = "Connected over SSH".into();
        }
        Err(error) => {
            reset_failed_prompt(controller.app.ssh_dialog.as_mut().expect("SSH dialogue"));
            controller
                .app
                .notify(Severity::Error, crate::ui::clean(&error));
        }
    }
    true
}

fn reset_failed_prompt(dialog: &mut crate::ssh::dialog::Dialog) {
    dialog.connecting = false;
    dialog.trust = None;
    dialog.confirm = None;
    dialog.round = None;
    dialog.input_stage = Default::default();
    if matches!(dialog.focus, Field::Answer(_)) {
        dialog.focus = dialog.fields().first().copied().unwrap_or(Field::Button(0));
    }
}
