use super::Controller;
use crate::operations::{Dialog, Intent};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};

pub(super) fn request(controller: &mut Controller, save: bool) {
    if controller.app.operations.sftp_exit_publication.is_some() {
        return;
    }
    controller.app.operations.sftp_exit_error = None;
    let snapshot = match save
        .then(|| crate::session::NavigationSession::capture(&controller.app))
        .transpose()
    {
        Ok(snapshot) => snapshot,
        Err(error) => {
            controller
                .app
                .notify(crate::notifications::Severity::Warning, error);
            return;
        }
    };
    controller.app.transfer = Default::default();
    controller.app.operations.resume_dialog();
    if let Some(Dialog::Operation(dialog)) = controller.app.operations.dialog.take() {
        super::operation_dialog::cancel_preview(controller, &dialog);
    }
    controller.app.operations.waiting_exit = None;
    controller.app.operations.scroll = 0;
    controller.app.operations.exit_snapshot = snapshot;
    if controller.app.operations.active() || controller.app.operations.unknown_native() {
        controller.app.operations.dialog = Some(Dialog::Exit { save });
    } else {
        stopped(controller, save);
    }
}

pub(super) fn check(controller: &mut Controller) {
    let Some(save) = controller.app.operations.waiting_exit else {
        return;
    };
    if controller.app.operations.active() {
        return;
    }
    controller.app.operations.waiting_exit = None;
    stopped(controller, save);
}

fn stopped(controller: &mut Controller, save: bool) {
    if controller.app.operations.unknown_native() {
        controller.app.operations.exit_snapshot = None;
        controller.app.notify(
            crate::notifications::Severity::Warning,
            "Outcome unknown; exit blocked pending reconciliation",
        );
    } else if controller.app.operations.incidents() {
        controller.app.operations.scroll = 0;
        controller.app.operations.incident_editor = Default::default();
        controller.app.operations.dialog = Some(Dialog::IncidentExit {
            save,
            typed: String::new(),
        });
    } else {
        stopped_after_incident(controller, save);
    }
}

fn stopped_after_incident(controller: &mut Controller, save: bool) {
    if controller.app.operations.needs_sftp_exit_report() {
        controller.app.operations.scroll = 0;
        controller.app.operations.inspect_sftp_on_exit = true;
        controller.app.operations.dialog = Some(Dialog::SftpExit { save });
    } else {
        controller.save_session = save;
        controller.quit = true;
    }
}

pub(super) fn sftp_exit(controller: &mut Controller, save: bool, event: &Event) -> Option<Dialog> {
    if controller.app.operations.sftp_exit_publication.is_some() {
        return Some(Dialog::SftpExit { save });
    }
    let Event::Key(key) = event else {
        return Some(Dialog::SftpExit { save });
    };
    if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
        return Some(Dialog::SftpExit { save });
    }
    sftp_exit_key(controller, save, key.code)
}

fn sftp_exit_key(controller: &mut Controller, save: bool, code: KeyCode) -> Option<Dialog> {
    let state = &mut controller.app.operations;
    match code {
        KeyCode::Esc | KeyCode::Enter | KeyCode::Char('r') => stay(controller),
        KeyCode::Char('q') if state.sftp_exit_error.is_some() && state.can_save_sftp_report() => {
            controller.save_session = save;
            controller.quit = true;
            None
        }
        KeyCode::F(10) if state.can_save_sftp_report() => {
            state.sftp_exit_report = Some(save);
            None
        }
        _ => Some(Dialog::SftpExit { save }),
    }
}

fn stay(controller: &mut Controller) -> Option<Dialog> {
    controller.app.operations.waiting_exit = None;
    controller.app.operations.inspect_sftp_on_exit = false;
    controller.app.operations.sftp_exit_error = None;
    controller.app.operations.exit_snapshot = None;
    None
}

pub(super) fn choices(controller: &mut Controller, save: bool, event: &Event) -> Option<Dialog> {
    if let Event::Key(key) = event
        && key.kind == KeyEventKind::Press
    {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('r' | 'R') => return stay(controller),
            KeyCode::Char('w' | 'W' | 'c' | 'C') => {
                if matches!(key.code, KeyCode::Char('c' | 'C')) {
                    let state = &mut controller.app.operations;
                    state.outbox.extend(
                        state
                            .history
                            .iter()
                            .filter(|job| job.active())
                            .map(|job| Intent::Cancel(job.id)),
                    );
                }
                controller.app.operations.waiting_exit = Some(save);
                check(controller);
                return controller.app.operations.dialog.take();
            }
            _ => {}
        }
    }
    Some(Dialog::Exit { save })
}

pub(super) fn incident(
    controller: &mut Controller,
    save: bool,
    mut typed: String,
    event: &Event,
) -> Option<Dialog> {
    if let Event::Key(key) = event
        && key.kind != KeyEventKind::Release
    {
        match key.code {
            KeyCode::Esc | KeyCode::Enter if key.kind == KeyEventKind::Press => {
                return stay(controller);
            }
            KeyCode::F(10)
                if key.kind == KeyEventKind::Press && ready(controller, &typed, key.modifiers) =>
            {
                stopped_after_incident(controller, save);
                return controller.app.operations.dialog.take();
            }
            _ => {
                controller
                    .app
                    .operations
                    .incident_editor
                    .key(&mut typed, *key, 11);
            }
        }
    }
    Some(Dialog::IncidentExit { save, typed })
}

fn ready(controller: &Controller, typed: &str, modifiers: KeyModifiers) -> bool {
    typed == "ACKNOWLEDGE"
        && modifiers.is_empty()
        && !controller.app.operations.active()
        && !controller.app.operations.unknown_native()
        && controller.app.operations.incidents()
}
