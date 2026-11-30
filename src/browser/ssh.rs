use super::{Controller, Pool};
use crate::{
    notifications::Severity,
    ssh::{
        dialog::{EditSource, Search, hosts},
        key_picker::Picker,
    },
};

pub(super) fn collect(controller: &mut Controller, pool: &mut Pool) -> bool {
    let changed = collect_disconnect(controller, pool);
    let Some(dialog) = &mut controller.app.ssh_dialog else {
        pool.cancel_ssh();
        return changed;
    };
    if !dialog.connecting {
        pool.cancel_ssh();
        return collect_hosts(controller, pool)
            | collect_duplicate(controller, pool)
            | collect_picker(controller, pool)
            | changed;
    }
    if let Some(request) = controller.ssh_request.take() {
        pool.connect_ssh(request);
    }
    if let Some(remember) = controller.ssh_approval.take() {
        pool.approve_ssh(remember);
    }
    if let Some(challenge) = pool.ssh_challenge() {
        dialog.trust = Some(challenge);
        dialog.choice = 2;
        return true;
    }
    if let Some(result) = pool.ssh_result() {
        return complete(controller, pool, result);
    }
    changed
}

fn collect_disconnect(controller: &mut Controller, pool: &mut Pool) -> bool {
    let mut changed = false;
    if let Some(pane) = controller.ssh_release.take()
        && let Some(request) = controller.app.leave_sftp(pane)
    {
        pool.release_ssh(pane);
        pool.submit(request);
        controller.app.status = "Returned to the local directory".into();
        changed = true;
    }
    if let Some(Err(error)) = pool.retired_ssh() {
        controller.app.notify(
            Severity::Error,
            format!(
                "SSH disconnect failed: {}",
                crate::ui::clean(&error.to_string())
            ),
        );
        changed = true;
    }
    changed
}

fn collect_hosts(controller: &mut Controller, pool: &mut Pool) -> bool {
    let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
    let Some(search) = &mut dialog.hosts else {
        return false;
    };
    if std::mem::take(&mut dialog.discover_hosts) {
        pool.scan_ssh_hosts();
    }
    let Some(result) = pool.ssh_hosts() else {
        return false;
    };
    match result {
        Ok(aliases) => {
            dialog.aliases = aliases;
            hosts::rebuild(
                search,
                &controller.app.ssh_history,
                &controller.app.ssh_profiles,
                &dialog.aliases,
            );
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
        pool.duplicate_ssh_host(alias);
    }
    if !dialog.duplicate_pending {
        return false;
    }
    let Some(result) = pool.ssh_duplicate() else {
        return false;
    };
    dialog.duplicate_pending = false;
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
    result: Result<crate::workers::Connected, String>,
) -> bool {
    match result {
        Ok(connected) => {
            let pane = controller
                .app
                .ssh_dialog
                .as_ref()
                .expect("SSH dialogue")
                .pane;
            let identity = connected.session.filesystem_identity();
            pool.install_ssh(pane, connected.session);
            controller
                .app
                .install_sftp(pane, connected.path, connected.rows);
            controller
                .app
                .identify_sftp(pane, connected.endpoint.clone(), identity);
            if let Some(request) = controller.app.request_sftp_ignore(pane) {
                pool.submit(request);
            }
            controller.app.ssh_history.record(connected.recent.clone());
            controller.ssh_history_update = Some(connected.recent);
            controller.app.ssh_dialog = None;
            controller.app.context_help = None;
            controller.app.active = pane;
            controller.app.sidebar = controller.app.panes[pane].sidebar;
            controller.app.status = "Connected over SSH".into();
        }
        Err(error) => {
            let dialog = controller.app.ssh_dialog.as_mut().expect("SSH dialogue");
            dialog.connecting = false;
            dialog.trust = None;
            controller
                .app
                .notify(Severity::Error, crate::ui::clean(&error));
        }
    }
    true
}
