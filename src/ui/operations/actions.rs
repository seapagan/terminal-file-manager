use crate::color::Role;
use crate::{
    app::App,
    operations::{Dialog, Event, Job, Operation, State},
};
use crossterm::event::KeyCode;

pub(super) fn role(app: &App, key: KeyCode) -> Role {
    match (&app.operations.dialog, key) {
        (Some(Dialog::IncidentExit { .. } | Dialog::SftpExit { .. }), KeyCode::F(10))
        | (Some(Dialog::Operation(_)), KeyCode::Char('D')) => Role::Error,
        (Some(Dialog::Operation(_)), KeyCode::Char('T')) => Role::Warning,
        (None, KeyCode::Char('r'))
            if !app.operations.conflicts.is_empty() && !app.operations.show_history =>
        {
            Role::Warning
        }
        _ => Role::Key,
    }
}

/// Presentation mirrors existing domain focus; it never changes Enter authorization.
pub(super) fn focused(app: &App) -> Option<KeyCode> {
    match &app.operations.dialog {
        Some(Dialog::IncidentExit { .. } | Dialog::SftpExit { .. }) => Some(KeyCode::Esc),
        Some(Dialog::Exit { .. }) => Some(KeyCode::Char('r')),
        Some(Dialog::Operation(dialog))
            if matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) =>
        {
            Some(KeyCode::Enter)
        }
        Some(Dialog::Operation(dialog)) if dialog.plan.operation.creates_entry() => {
            Some(KeyCode::Enter)
        }
        None if !app.operations.show_history => app.operations.conflicts.front().map(|conflict| {
            [
                KeyCode::Char('s'),
                KeyCode::Char('r'),
                KeyCode::Char('k'),
                KeyCode::Char('n'),
                KeyCode::Esc,
            ][conflict.choice.min(4)]
        }),
        _ => None,
    }
}

type Button = (&'static str, KeyCode);

pub(super) fn buttons(app: &App, narrow: bool) -> Vec<Button> {
    let state = &app.operations;
    match &state.dialog {
        Some(Dialog::IncidentExit { typed, .. }) => incident_exit(state, typed, narrow),
        Some(Dialog::SftpExit { .. }) => sftp_exit(state),
        Some(Dialog::Exit { .. }) => active_exit(narrow),
        Some(Dialog::TransferRetry { .. }) => vec![
            ("Esc Cancel", KeyCode::Esc),
            ("Enter Retry", KeyCode::Enter),
        ],
        Some(Dialog::Operation(dialog)) => operation(app, dialog, narrow),
        None => overview(app, narrow),
    }
}

fn incident_exit(state: &State, typed: &str, narrow: bool) -> Vec<Button> {
    let mut buttons = vec![("Esc Stay", KeyCode::Esc)];
    if typed == "ACKNOWLEDGE" && !state.active() && !state.unknown_native() {
        buttons.push((
            if narrow {
                "F10 Exit"
            } else {
                "F10 Acknowledge and exit"
            },
            KeyCode::F(10),
        ));
    }
    buttons
}

fn sftp_exit(state: &State) -> Vec<Button> {
    if state.sftp_exit_publication.is_some() {
        return Vec::new();
    }
    let mut buttons = vec![("Esc Return to TFM", KeyCode::Esc)];
    if state.can_save_sftp_report() {
        if state.sftp_exit_error.is_some() {
            buttons.push(("F10 Retry report", KeyCode::F(10)));
            buttons.push(("q Exit without report", KeyCode::Char('q')));
        } else {
            buttons.push(("F10 Save report and exit", KeyCode::F(10)));
        }
    }
    buttons
}

fn active_exit(narrow: bool) -> Vec<Button> {
    let wait = if narrow { "w Wait" } else { "w Wait then exit" };
    let cancel = if narrow {
        "c Stop + exit"
    } else {
        "c Cancel safely then exit"
    };
    vec![
        ("r Return", KeyCode::Char('r')),
        (wait, KeyCode::Char('w')),
        (cancel, KeyCode::Char('c')),
    ]
}

fn overview(app: &App, narrow: bool) -> Vec<Button> {
    if app.operations.show_history {
        history(&app.operations, narrow)
    } else if !app.operations.conflicts.is_empty() {
        conflict(app, narrow)
    } else {
        vec![("Esc Return", KeyCode::Esc)]
    }
}

fn operation(app: &App, dialog: &crate::operations::OperationDialog, narrow: bool) -> Vec<Button> {
    match dialog.plan.operation {
        Operation::Delete | Operation::Trash => destructive(dialog, narrow),
        operation => {
            let mut buttons = vec![
                ("Esc Cancel", KeyCode::Esc),
                (
                    if operation.creates_entry() {
                        "Enter Create"
                    } else if app.transfer.form.as_ref().and_then(|form| form.route())
                        == Some(crate::operations::SftpRoute::Relay)
                    {
                        "Enter Relay"
                    } else {
                        "Enter Run"
                    },
                    KeyCode::Enter,
                ),
            ];
            if matches!(operation, Operation::Copy | Operation::Move) {
                buttons.push((
                    match (narrow, dialog.options.checksum) {
                        (true, false) => "F2 SHA-256 on",
                        (true, true) => "F2 SHA-256 off",
                        (false, false) => "F2 Enable SHA-256",
                        (false, true) => "F2 Disable SHA-256",
                    },
                    KeyCode::F(2),
                ));
            }
            if app
                .transfer
                .form
                .as_ref()
                .is_some_and(|form| form.destinations.len() > 1)
            {
                buttons.push(("F3 Destination", KeyCode::F(3)));
            }
            if app
                .transfer
                .form
                .as_ref()
                .is_some_and(|form| form.same_endpoint())
            {
                buttons.push(("F4 Route", KeyCode::F(4)));
            }
            buttons
        }
    }
}

fn destructive(dialog: &crate::operations::OperationDialog, narrow: bool) -> Vec<Button> {
    if dialog.trash_unavailable.is_some() {
        let review = if narrow {
            "F6 Review delete"
        } else {
            "F6 Review permanent delete"
        };
        return vec![("Enter Cancel", KeyCode::Enter), (review, KeyCode::F(6))];
    }
    let mut buttons = vec![("Enter Cancel", KeyCode::Enter)];
    buttons.push(if dialog.plan.operation == Operation::Delete {
        (
            if narrow {
                "D DELETE"
            } else {
                "D DELETE permanently"
            },
            KeyCode::Char('D'),
        )
    } else {
        ("T Trash", KeyCode::Char('T'))
    });
    buttons
}

fn history(state: &State, narrow: bool) -> Vec<Button> {
    let mut buttons = vec![
        (
            if state.jobs_evidence {
                "e Summary"
            } else {
                "e Evidence"
            },
            KeyCode::Char('e'),
        ),
        ("Esc Close", KeyCode::Esc),
    ];
    if let Some(job) = state.history.get(state.cursor) {
        history_recovery_controls(state, job, narrow, &mut buttons);
        history_activity_controls(state, job, narrow, &mut buttons);
    }
    buttons
}

fn history_recovery_controls(state: &State, job: &Job, narrow: bool, buttons: &mut Vec<Button>) {
    if state.waiting_exit.is_some() {
        return;
    }
    if job.can_reconcile() {
        let label = if job.plan.approved_sftp_route().is_some() {
            if narrow {
                "x Inspect paths"
            } else {
                "x Inspect recovery paths"
            }
        } else {
            "x Reconcile"
        };
        buttons.push((label, KeyCode::Char('x')));
    }
    if state.suspended_dialog.is_none() && job.can_retry() {
        buttons.push((
            if narrow {
                "r Retry"
            } else {
                "r Retry incomplete"
            },
            KeyCode::Char('r'),
        ));
    }
}

fn history_activity_controls(state: &State, job: &Job, narrow: bool, buttons: &mut Vec<Button>) {
    if job.active() {
        buttons.push((
            if narrow { "c Cancel" } else { "c Cancel job" },
            KeyCode::Char('c'),
        ));
    }
    if state.conflicts.iter().any(|conflict| conflict.id == job.id)
        && state.suspended_dialog.is_none()
    {
        buttons.push(("Enter Conflict", KeyCode::Enter));
    }
}

fn conflict(app: &App, narrow: bool) -> Vec<Button> {
    if app
        .operations
        .conflicts
        .front()
        .is_some_and(|pending| matches!(pending.event, Event::DestinationName { .. }))
    {
        return vec![
            ("Enter Rename destination", KeyCode::Enter),
            ("F2 Skip", KeyCode::F(2)),
            ("Esc Cancel job", KeyCode::Esc),
        ];
    }
    let mut buttons = vec![
        ("s Skip", KeyCode::Char('s')),
        ("r Replace", KeyCode::Char('r')),
        ("k Keep both", KeyCode::Char('k')),
        ("n Newer", KeyCode::Char('n')),
        (all_label(app), KeyCode::Char('a')),
        (
            if narrow {
                "Esc Cancel"
            } else {
                "Esc Cancel job"
            },
            KeyCode::Esc,
        ),
    ];
    if app
        .operations
        .conflicts
        .front()
        .is_some_and(|pending| pending.event.destination_is_protected())
    {
        buttons.retain(|(_, key)| !matches!(key, KeyCode::Char('r' | 'n' | 'a')));
    }
    buttons
}

/// Model readiness remains independent of layout visibility.
pub(super) fn enabled(app: &App, key: KeyCode) -> bool {
    let Some(Dialog::Operation(dialog)) = &app.operations.dialog else {
        return conflict_enabled(app, key);
    };
    if key == KeyCode::Enter
        && app
            .transfer
            .form
            .as_ref()
            .and_then(|form| form.unavailable(&dialog.plan, dialog.options))
            .is_some()
    {
        return false;
    }
    match (dialog.plan.operation, key) {
        (Operation::Trash | Operation::Delete, KeyCode::Char('T' | 'D')) => {
            dialog.ready && dialog.plan.preview.is_some() && dialog.error.is_none()
        }
        (Operation::Mkdir | Operation::CreateFile, KeyCode::Enter) => {
            crate::input::operation_name_error(dialog).is_none()
        }
        (Operation::Rename, KeyCode::Enter) if dialog.plan.sftp_mutation_root().is_some() => {
            crate::input::operation_name_error(dialog).is_none()
        }
        _ => true,
    }
}

fn conflict_enabled(app: &App, key: KeyCode) -> bool {
    let state = &app.operations;
    if state.dialog.is_some() || state.show_history {
        return true;
    }
    let Some(conflict) = state.conflicts.front() else {
        return true;
    };
    if let (
        KeyCode::Enter,
        Event::DestinationName {
            text, win32_remote, ..
        },
    ) = (key, &conflict.event)
    {
        return crate::operations::destination_name_error(text, *win32_remote).is_none();
    }
    crate::input::conflict_shortcut(key).is_none_or(|decision| {
        let rename_directory = crate::input::remote_directory_rename(state, conflict);
        crate::input::conflict_disabled(&conflict.event, &decision, rename_directory).is_none()
    })
}

fn all_label(app: &App) -> &'static str {
    if app.operations.conflicts.front().is_some_and(|c| c.all) {
        "a Apply to all: On"
    } else {
        "a Apply to all: Off"
    }
}
