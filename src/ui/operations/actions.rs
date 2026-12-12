use crate::color::Role;
use crate::{
    app::App,
    operations::{Dialog, Event, Operation},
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
    match &app.operations.dialog {
        Some(Dialog::IncidentExit { typed, .. }) => {
            let mut buttons = vec![("Esc Stay", KeyCode::Esc)];
            if typed == "ACKNOWLEDGE"
                && !app.operations.active()
                && !app.operations.unknown_native()
            {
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
        Some(Dialog::SftpExit { .. }) => {
            let mut buttons = vec![("Esc Stay", KeyCode::Esc)];
            if !app.operations.active() {
                buttons.push(("F10 Save report and exit", KeyCode::F(10)));
            }
            buttons
        }
        Some(Dialog::Exit { .. }) => vec![
            ("r Return", KeyCode::Char('r')),
            (
                if narrow { "w Wait" } else { "w Wait then exit" },
                KeyCode::Char('w'),
            ),
            (
                if narrow {
                    "c Stop + exit"
                } else {
                    "c Cancel safely then exit"
                },
                KeyCode::Char('c'),
            ),
        ],
        Some(Dialog::Operation(dialog)) => operation(app, dialog, narrow),
        None if app.operations.show_history => history(app, narrow),
        None if !app.operations.conflicts.is_empty() => conflict(app, narrow),
        _ => vec![("Esc Return", KeyCode::Esc)],
    }
}

fn operation(app: &App, dialog: &crate::operations::OperationDialog, narrow: bool) -> Vec<Button> {
    match dialog.plan.operation {
        Operation::Delete | Operation::Trash => destructive(dialog.plan.operation, narrow),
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

fn destructive(operation: Operation, narrow: bool) -> Vec<Button> {
    let mut buttons = vec![("Enter Cancel", KeyCode::Enter)];
    buttons.push(if operation == Operation::Delete {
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

fn history(app: &App, narrow: bool) -> Vec<Button> {
    let mut buttons = vec![
        (
            if app.operations.jobs_evidence {
                "e Summary"
            } else {
                "e Evidence"
            },
            KeyCode::Char('e'),
        ),
        ("Esc Close", KeyCode::Esc),
    ];
    if let Some(job) = app.operations.history.get(app.operations.cursor) {
        if app.operations.waiting_exit.is_none() && job.can_reconcile() {
            buttons.push(("x Reconcile", KeyCode::Char('x')));
        }
        if app.operations.waiting_exit.is_none()
            && app.operations.suspended_dialog.is_none()
            && job.can_retry()
        {
            buttons.push((
                if narrow {
                    "r Retry"
                } else {
                    "r Retry incomplete"
                },
                KeyCode::Char('r'),
            ));
        }
        if job.active() {
            buttons.push((
                if narrow { "c Cancel" } else { "c Cancel job" },
                KeyCode::Char('c'),
            ));
        }
        if app
            .operations
            .conflicts
            .iter()
            .any(|conflict| conflict.id == job.id)
            && app.operations.suspended_dialog.is_none()
        {
            buttons.push(("Enter Conflict", KeyCode::Enter));
        }
    }
    buttons
}

fn conflict(app: &App, narrow: bool) -> Vec<Button> {
    vec![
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
    ]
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
    if app.operations.dialog.is_none()
        && !app.operations.show_history
        && let Some(conflict) = app.operations.conflicts.front()
        && let Event::Conflict {
            source,
            destination,
            newer_available,
        } = &conflict.event
    {
        let rename_directory = crate::input::remote_directory_rename(&app.operations, conflict);
        return match key {
            KeyCode::Char('r') => {
                !rename_directory && source.may_recurse() == destination.may_recurse()
            }
            KeyCode::Char('n') => !rename_directory && *newer_available,
            _ => true,
        };
    }
    true
}

fn all_label(app: &App) -> &'static str {
    if app.operations.conflicts.front().is_some_and(|c| c.all) {
        "a Apply to all: On"
    } else {
        "a Apply to all: Off"
    }
}
