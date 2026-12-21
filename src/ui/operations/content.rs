use crate::{
    app::App,
    color::Role,
    fs::{Entry, EntryKind},
    operations::{Dialog, Operation, OperationDialog, Recovery},
};

pub(super) type Row = crate::ui::modal::Row<usize>;

pub(super) fn title(app: &App) -> &'static str {
    match &app.operations.dialog {
        Some(Dialog::IncidentExit { .. }) => "Critical incident — acknowledge exit",
        Some(Dialog::Exit { .. }) => "Active jobs — safe exit",
        Some(Dialog::SftpExit { .. }) => "SFTP recovery before exit",
        Some(Dialog::Operation(dialog)) => operation(dialog.plan.operation),
        Some(Dialog::TransferRetry { .. }) => "Confirm transfer retry",
        None if app.operations.show_history => "Jobs / progress / results",
        None if !app.operations.conflicts.is_empty() => super::conflict::title(app),
        _ => "Waiting for acknowledged completion",
    }
}

pub(super) fn title_role(app: &App) -> Role {
    if matches!(&app.operations.dialog, Some(Dialog::Operation(d)) if d.plan.operation == Operation::Delete)
    {
        Role::Error
    } else {
        Role::Header
    }
}

pub(super) fn operation(operation: Operation) -> &'static str {
    match operation {
        Operation::Copy => "Copy",
        Operation::Move => "Move",
        Operation::Rename => "Rename",
        Operation::Mkdir => "Create directory",
        Operation::CreateFile => "Create empty file",
        Operation::Permissions(_) => "Change permissions",
        Operation::ReadOnly(_) => "Change read-only attribute",
        Operation::Trash => "Move to Trash",
        Operation::Delete => "PERMANENT DELETE — irreversible",
    }
}

pub(super) fn wrapped(rows: Vec<Row>, width: u16) -> Vec<Row> {
    rows.into_iter().flat_map(|row| row.wrap(width)).collect()
}

pub(super) fn rows(app: &App) -> Vec<Row> {
    match &app.operations.dialog {
        Some(Dialog::IncidentExit { typed, .. }) => incident(app, typed),
        Some(Dialog::Exit { save }) => exit(*save),
        Some(Dialog::SftpExit { .. }) => sftp_exit(app),
        Some(Dialog::Operation(dialog)) => dialog_rows(dialog),
        Some(Dialog::TransferRetry { plan, parent }) => super::jobs::transfer_retry(plan, *parent),
        None if app.operations.show_history => super::jobs::details(app),
        None => app.operations.conflicts.front().map_or_else(
            || {
                vec![Row::plain(
                    "Jobs remain attached. Esc returns to the manager.",
                )]
            },
            |pending| super::conflict::destination_name_rows(&pending.event),
        ),
    }
}

fn sftp_exit(app: &App) -> Vec<Row> {
    let mut rows = vec![Row::plain(
        "Exit saves a private recovery report and preserves unverified stages.",
    )];
    if app.operations.unknown() {
        rows.push(Row::styled(
            "Sent SFTP requests may still complete.",
            Role::Warning,
        ));
    }
    if app.operations.active() {
        rows.push(Row::plain(
            "Checking retained paths through trusted SSH connections.",
        ));
    }
    for entry in app.operations.sftp_recovery_entries() {
        rows.push(Row::plain(format!("Source: {}", entry.source)));
        if let Some(destination) = &entry.destination {
            rows.push(Row::plain(format!("Destination: {destination}")));
        }
        for evidence in entry.recovery.iter().flat_map(Recovery::sftp_evidence) {
            rows.push(Row::styled(
                format!("{:?} at {:?}", entry.outcome, evidence.phase),
                Role::Warning,
            ));
            if let Some(stage) = &evidence.stage {
                rows.push(Row::plain(format!("{}: {stage}", evidence.path_label())));
            }
        }
    }
    rows
}

fn incident(app: &App, typed: &str) -> Vec<Row> {
    let mut rows = vec![
        Row::styled(
            format!(
                "CRITICAL: the OS reported permanent deletion during {} Trash.",
                app.shortcut(crate::input::Action::Trash, "F8")
            ),
            Role::Error,
        ),
        Row::plain("This is irreversible. Acknowledgment does not restore deleted data."),
        Row::plain(format!(
            "Jobs evidence is session only and is lost on exit. Record the {} details first.",
            app.shortcut(crate::input::Action::Jobs, "F9")
        )),
        Row::plain("Enter or Esc: Stay. Type ACKNOWLEDGE manually, then press F10 to exit."),
        Row::field("Acknowledgment", typed, 0, true).editor(&app.operations.incident_editor),
    ];
    if app.operations.active() {
        rows.push(Row::styled(
            "Exit disabled: active workers must finish or acknowledge cancellation.",
            Role::Warning,
        ));
    }
    if app.operations.unknown() {
        rows.push(Row::styled(
            "Exit disabled: an ordinary unknown outcome needs reconciliation.",
            Role::Warning,
        ));
    }
    rows
}

fn exit(save: bool) -> Vec<Row> {
    vec![
        Row::plain(if save {
            "Exit and save the navigation session (Q)."
        } else {
            "Exit without saving the navigation session."
        }),
        Row::plain("Default: Return to manager. No jobs detach."),
        Row::plain("Wait: finish active jobs before exit."),
        Row::plain("Cancel safely: stop submissions and wait for worker cleanup."),
        Row::styled(
            "Unknown outcomes block safe exit until reconciled.",
            Role::Warning,
        ),
    ]
}

fn dialog_rows(dialog: &OperationDialog) -> Vec<Row> {
    sources(&dialog.plan.operands)
        .into_iter()
        .filter(|row| row.trailing.is_some())
        .collect()
}

pub(super) fn header(app: &App) -> Vec<Row> {
    let Some(Dialog::Operation(dialog)) = &app.operations.dialog else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if !dialog.plan.operation.creates_entry() {
        rows.extend(
            if matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
                destructive(dialog, app.operations.preview_frame)
            } else {
                vec![Row::styled(
                    selected_summary(&dialog.plan.operands),
                    Role::Status,
                )]
            },
        );
        if let Some(root) = dialog.plan.sftp_mutation_root() {
            rows.push(Row::key_value("SSH directory", remote_directory(root)));
        } else if let Some(form) = &app.transfer.form {
            rows.push(Row::key_value("From", form.source.path.to_string()).single_line());
        } else if let Some(root) = native_root(&dialog.plan.operands) {
            rows.push(Row::styled(
                format!("From: {}", root.display()),
                Role::Label,
            ));
        }
    }
    if !matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
        let target = app.transfer.form.as_ref().map(|form| form.target());
        if let Some(target) = target {
            rows.push(Row::key_value("Destination", &target.label).single_line());
        }
        let route = app.transfer.form.as_ref().and_then(|form| form.route());
        rows.extend(form(dialog, target, route));
    }
    rows
}

fn form(
    dialog: &OperationDialog,
    target: Option<&crate::app::transfer::TransferTarget>,
    route: Option<crate::operations::SftpRoute>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    if dialog.plan.operation.creates_entry() {
        if let Some(root) = dialog.plan.sftp_mutation_root() {
            rows.push(Row::key_value("SSH parent", remote_directory(root)));
        } else {
            rows.push(Row::key_value("Parent", dialog.base.display().to_string()));
        }
        rows.push(Row::plain(""));
    }
    rows.extend(rename_notice(dialog));
    rows.push(primary_field(dialog, target));
    if matches!(dialog.plan.operation, Operation::Copy | Operation::Move) {
        rows.extend(transfer(dialog, route));
    }
    if matches!(
        dialog.plan.operation,
        Operation::Permissions(_) | Operation::ReadOnly(_)
    ) {
        rows.push(Row::plain(
            "Only selected entries change; links are not followed.",
        ));
    }
    rows
}

fn remote_directory(root: &crate::operations::SftpPath) -> String {
    crate::operations::OperationPath::Sftp(root.clone()).to_string()
}

fn native_destination(dialog: &OperationDialog) -> bool {
    matches!(dialog.plan.operation, Operation::Copy | Operation::Move)
        && !dialog.edited
        && dialog.native_target.to_str().is_none()
}

fn primary_field(
    dialog: &OperationDialog,
    target: Option<&crate::app::transfer::TransferTarget>,
) -> Row {
    if !dialog.edited
        && dialog.text.is_empty()
        && let Some(target) = target.filter(|target| target.is_remote())
    {
        return Row::field("To", &target.path.to_string(), 0, dialog.field == 0)
            .placeholder(Role::Value)
            .label_width(6);
    }
    let value = if native_destination(dialog) {
        std::borrow::Cow::Owned(format!("{:?}", dialog.native_target))
    } else {
        std::borrow::Cow::Borrowed(dialog.text.as_str())
    };
    let field = Row::field(
        field_label(dialog.plan.operation),
        &value,
        0,
        dialog.field == 0,
    );
    let field = if native_destination(dialog) {
        field.placeholder(Role::Value)
    } else {
        field.editor(&dialog.editors[0])
    };
    if matches!(dialog.plan.operation, Operation::Copy | Operation::Move) {
        field.label_width(6)
    } else {
        field
    }
}

pub(super) fn footer(app: &App) -> Vec<Row> {
    let Some(Dialog::Operation(dialog)) = &app.operations.dialog else {
        return Vec::new();
    };
    let mut rows = dialog_error(dialog);
    if let Some(message) = app
        .transfer
        .form
        .as_ref()
        .and_then(|form| form.unavailable(&dialog.plan, dialog.options))
        && dialog.error.is_none()
    {
        rows.push(Row::styled(message, Role::Warning));
    }
    rows
}

fn selected_summary(entries: &[Entry]) -> String {
    if entries
        .iter()
        .any(|entry| !matches!(entry.kind, EntryKind::File | EntryKind::Directory))
    {
        return format!(
            "{} {} selected",
            entries.len(),
            if entries.len() == 1 {
                "entry"
            } else {
                "entries"
            }
        );
    }
    let directories = entries
        .iter()
        .filter(|e| e.kind == EntryKind::Directory)
        .count() as u64;
    format!(
        "{} selected",
        counts(entries.len() as u64 - directories, directories)
    )
}

fn counts(files: u64, directories: u64) -> String {
    let mut parts = Vec::new();
    if files > 0 {
        parts.push(format!(
            "{files} {}",
            if files == 1 { "file" } else { "files" }
        ));
    }
    if directories > 0 {
        parts.push(format!(
            "{directories} {}",
            if directories == 1 {
                "directory"
            } else {
                "directories"
            }
        ));
    }
    if parts.is_empty() {
        parts.push("0 entries".into());
    }
    parts.join(", ")
}

fn rename_notice(dialog: &OperationDialog) -> Vec<Row> {
    let mut rows = Vec::new();
    if dialog.plan.operation == Operation::Rename
        && crate::input::escaped_rename(&dialog.plan.operands[0])
    {
        rows.push(Row::styled(
            "Original name is escaped for display. Ctrl+a and type a replacement; Esc cancels.",
            Role::Warning,
        ));
    }
    rows
}

pub(super) const PREVIEW_ERROR: &str =
    "Preview unavailable — confirmation disabled. Cancel and review the selected paths.";

fn dialog_error(dialog: &OperationDialog) -> Vec<Row> {
    if let Some(reason) = &dialog.trash_unavailable {
        return vec![Row::styled(reason, Role::Warning)];
    }
    let Some(error) = &dialog.error else {
        return Vec::new();
    };
    let primary = if matches!(dialog.plan.operation, Operation::Delete | Operation::Trash) {
        PREVIEW_ERROR
    } else {
        "Request not started — correct the fields or cancel."
    };
    vec![
        Row::styled(primary, Role::Error),
        Row::styled(error, Role::Error),
    ]
}

fn field_label(operation: Operation) -> &'static str {
    match operation {
        Operation::Mkdir => "Directory name",
        Operation::CreateFile => "File name",
        Operation::Rename => "New name",
        Operation::Permissions(_) => "Permissions (octal)",
        Operation::ReadOnly(_) => "Read-only (true/false)",
        _ => "To",
    }
}

fn transfer(dialog: &OperationDialog, route: Option<crate::operations::SftpRoute>) -> Vec<Row> {
    let mut rows = Vec::new();
    if native_destination(dialog) {
        rows.push(Row::styled(
            "Native destination is display only; typing replaces it.",
            Role::Label,
        ));
    }
    if dialog.plan.operands.len() == 1 {
        rows.push(
            Row::field(
                "Incoming name (optional)",
                &dialog.incoming,
                1,
                dialog.field == 1,
            )
            .editor(&dialog.editors[1]),
        );
        rows.push(Row::styled(
            "Tab switches fields; blank incoming name preserves the original.",
            Role::Label,
        ));
    }
    describe_transfer(&mut rows, dialog, route);
    rows
}

fn describe_transfer(
    rows: &mut Vec<Row>,
    dialog: &OperationDialog,
    route: Option<crate::operations::SftpRoute>,
) {
    use crate::operations::SftpRoute;

    let label = match (route, dialog.plan.operation) {
        (Some(SftpRoute::SameEndpoint), Operation::Move) => {
            rows.push(Row::key_value("Route", "Server-side rename"));
            rows.push(Row::key_value(
                "Verification",
                "Source and destination checks. SHA-256 unavailable for rename.",
            ));
            return;
        }
        (Some(SftpRoute::SameEndpoint), _) => {
            Some("Server-side copy (copy-data for regular files)")
        }
        (Some(SftpRoute::SameEndpointStream), _) => {
            Some("Client streaming (downloads and uploads file data)")
        }
        (Some(SftpRoute::Relay), _) => Some("Client relay (SSH → client → SSH)"),
        _ => None,
    };
    if route == Some(SftpRoute::Relay) {
        rows.push(Row::plain("File data enters and leaves this client."));
        if dialog.options.checksum {
            rows.push(Row::plain("SHA-256 rereads both files into this client."));
        }
    }
    if let Some(label) = label {
        rows.push(Row::key_value("Route", label));
    }
    let verification = match (dialog.options.checksum, label.is_some()) {
        (true, true) => "SHA-256 + metadata (independent regular-file rereads)",
        (true, false) => "SHA-256 + metadata",
        (false, _) => "Metadata",
    };
    rows.push(Row::key_value("Verification", verification));
}

fn destructive(dialog: &OperationDialog, frame: u8) -> Vec<Row> {
    if dialog.trash_unavailable.is_some() {
        return vec![Row::styled(
            "Trash unavailable for this selection",
            Role::Warning,
        )];
    }
    if dialog.error.is_some() {
        return vec![
            Row::styled("Preview failed — confirmation disabled", Role::Error).single_line(),
        ];
    }
    vec![
        Row::styled(
            dialog.plan.preview.as_ref().map_or_else(
                || {
                    let spinner = ['|', '/', '-', '\\'][usize::from(frame % 4)];
                    if dialog.plan.operation == Operation::Trash
                        && dialog.plan.sftp_mutation_root().is_some()
                    {
                        format!("{spinner} Checking Trash for the selected paths…")
                    } else {
                        format!("{spinner} Counting recursively… confirmation disabled")
                    }
                },
                |preview| {
                    format!(
                        "{} · {}",
                        counts(preview.files, preview.directories),
                        crate::ui::modal::file_size(Some(preview.bytes))
                    )
                },
            ),
            if dialog.plan.preview.is_some() {
                Role::Status
            } else {
                Role::Label
            },
        )
        .single_line(),
    ]
}

pub(super) fn native_root(entries: &[Entry]) -> Option<std::path::PathBuf> {
    crate::ui::modal::common_root(
        entries
            .iter()
            .filter_map(|entry| entry.native_path().map(|p| p.as_path())),
    )
}

pub(super) fn remote_name(raw: &[u8]) -> String {
    str::from_utf8(raw).map_or_else(|_| raw.escape_ascii().to_string(), crate::ui::clean)
}

pub(super) fn operand_row(entry: &Entry, root: Option<&std::path::Path>) -> Row {
    if let Some(raw) = entry.remote_name() {
        return crate::ui::modal::entry_row(entry, std::path::Path::new(&remote_name(raw)));
    }
    let path = entry.local_path();
    crate::ui::modal::entry_row(
        entry,
        root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path),
    )
}

/// Display-only lexical grouping; approved operands and symlink spelling stay untouched.
pub(super) fn sources(entries: &[Entry]) -> Vec<Row> {
    let root = native_root(entries);
    let mut rows = Vec::new();
    if let Some(root) = &root {
        rows.push(Row::styled(
            format!("From: {}", root.display()),
            Role::Label,
        ));
    }
    rows.extend(
        entries
            .iter()
            .map(|entry| operand_row(entry, root.as_deref())),
    );
    rows
}
