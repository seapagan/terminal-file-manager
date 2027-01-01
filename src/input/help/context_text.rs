//! Context prose identifies shortcut fragments before any theme or wrapping.
use super::{HelpTopic, ViewHelpTopic, context::SshHelpTopic};
use crate::{app::App, input::Action, operations::Operation};

use super::fragments::{HelpParagraph, paragraph};

pub(super) fn text(topic: HelpTopic, app: &App) -> Vec<HelpParagraph> {
    match topic {
        HelpTopic::Metadata => metadata(app),
        HelpTopic::Policy(action) => policy(app, action),
        HelpTopic::Exit => action_paragraphs(app, Action::Quit, EXIT),
        HelpTopic::SftpExit => action_paragraphs(app, Action::Quit, SFTP_EXIT),
        HelpTopic::Incident => action_paragraphs(app, Action::Quit, INCIDENT),
        _ => {
            let (action, lines) = action_text(topic);
            action_paragraphs(app, action, lines)
        }
    }
}

fn action_text(topic: HelpTopic) -> (Action, &'static [&'static str]) {
    match topic {
        HelpTopic::Ssh(topic) => (Action::ConnectSsh, ssh_text(topic)),
        HelpTopic::FullPath | HelpTopic::PathCopy => path_text(topic),
        HelpTopic::View(view) => view_text(view),
        HelpTopic::Pattern => (Action::PatternSelection, PATTERN),
        HelpTopic::Conflict => (Action::Jobs, CONFLICT),
        HelpTopic::DestinationName => (Action::Jobs, DESTINATION_NAME),
        HelpTopic::Jobs => (Action::Jobs, JOBS),
        HelpTopic::Operation(operation) => operation_text(operation),
        HelpTopic::Metadata
        | HelpTopic::Policy(_)
        | HelpTopic::Exit
        | HelpTopic::SftpExit
        | HelpTopic::Incident => unreachable!("help topic already handled"),
    }
}

fn policy(app: &App, action: Action) -> Vec<HelpParagraph> {
    let mut text = action_paragraphs(
        app,
        crate::input::policy_menu::opening_action(action),
        super::policy_text::text(action),
    );
    if let Some(entry) = app.help_entry(action) {
        text.push(paragraph(
            "Change directly from the file list: `{}`.",
            &[&entry.keys],
        ));
    }
    text
}

fn path_text(topic: HelpTopic) -> (Action, &'static [&'static str]) {
    if topic == HelpTopic::FullPath {
        (Action::FullPath, FULL_PATH)
    } else {
        (Action::PathCopy, crate::path_copy::HELP)
    }
}

fn action_paragraphs(app: &App, action: Action, lines: &[&str]) -> Vec<HelpParagraph> {
    let mut text: Vec<_> = lines.iter().map(|line| paragraph(line, &[])).collect();
    if action == Action::PathCopy {
        text.push(paragraph(
            "Save pane locations and the relative-path base on exit: `{}`.",
            &[bound(app, Action::SaveQuit)],
        ));
    }
    if let Some(entry) = app.help_entry(action) {
        text.push(paragraph("Open from the file list: `{}`.", &[&entry.keys]));
    }
    text
}

fn view_text(view: ViewHelpTopic) -> (Action, &'static [&'static str]) {
    match view {
        ViewHelpTopic::Options => (Action::ViewOptions, VIEW_OPTIONS),
        ViewHelpTopic::Profiles => (Action::ViewProfiles, VIEW_PROFILES),
        ViewHelpTopic::SaveProfile => (Action::ViewProfiles, SAVE_PROFILE),
    }
}

fn operation_text(operation: Operation) -> (Action, &'static [&'static str]) {
    match operation {
        Operation::Copy => (Action::Copy, TRANSFER),
        Operation::Move => (Action::Move, TRANSFER),
        Operation::Mkdir => (Action::Mkdir, CREATE),
        Operation::CreateFile => (Action::CreateFile, CREATE),
        Operation::Rename => (Action::Rename, RENAME),
        Operation::Trash => (Action::Trash, TRASH),
        Operation::Delete => (Action::Delete, DELETE),
        Operation::Permissions(_) | Operation::ReadOnly(_) => (Action::Attributes, ATTRIBUTES),
    }
}

fn ssh_text(topic: SshHelpTopic) -> &'static [&'static str] {
    match topic {
        SshHelpTopic::Connect => &[
            "Enter user@host[:port], or press `F3` to search recent successful endpoints. The history stores the host, port and username.",
            "Type ? literally in the endpoint and other text fields. Use `F1` for Help while editing.",
            "Use `Tab` / `Shift+Tab` to move between fields and buttons. Use `Left` / `Right` on Authentication. In Private key mode, `F4` searches ~/.ssh.",
            "Automatic uses the methods allowed by the host configuration and offered by the server. It can ask for a password or a second factor. Choose an explicit method to start with that method.",
            "In a challenge, move between answers with `Tab` and choose Continue. Use `Page Up` / `Page Down` for long challenges and `F1` for Help while typing an answer.",
            "A compatible live session can serve both panes. A lost transport requires fresh authentication.",
            "Press `Enter` to connect or activate the focused button. Press `Esc` to cancel.",
        ],
        SshHelpTopic::Session => &[
            "Use `Tab` / `Shift+Tab` or the arrow keys to choose a button. Press `Enter` to activate it.",
            "Disconnect restores this pane's previous local directory. Other host keeps this session until the new connection succeeds. Use `Page Up` / `Page Down` to scroll connection details.",
        ],
        SshHelpTopic::Trust => &[
            "Compare the SHA256 fingerprint with one from a trusted source before choosing Trust once or Trust and remember.",
            "Use `Tab` / `Shift+Tab` to choose an action. Cancel leaves the pane and the trust files unchanged.",
        ],
        SshHelpTopic::Keys => &[
            "Type part of a key name. Use `Up` / `Down` to choose a result, then press `Enter`. Press `Esc` to return to the connection form.",
        ],
        SshHelpTopic::Manage => &[
            "Enter a name and an explicit endpoint. Choose an authentication method and a key path if needed. Use Tab to move between fields and Save to keep the changes.",
            "Removal asks for confirmation. Esc returns to the host picker.",
        ],
        SshHelpTopic::Hosts => &[
            "Search recently used hosts, TFM saved hosts and OpenSSH aliases. Use `Up` / `Down` to choose a result, then press `Enter` to fill the SSH host field.",
            "Use `F3` for a new host, `F4` to save a manual entry, `F5` to edit, `F6` to duplicate or `F8` to remove the selected entry. Removing a recent saved host keeps its definition.",
            "On Unix, remove group write access if TFM rejects your OpenSSH configuration. To trust group writers for user SSH files, set `ssh.allow_group_writable_config` to true in TFM's config.toml.",
        ],
    }
}

const FULL_PATH: &[&str] = &[
    "Choose a parent directory from the path shown. This changes only the pane that opened the dialog. The current directory starts selected; press `Enter` to keep it.",
    "Use `Left` / `Up` and `Right` / `Down`, or `Tab` / `Shift+Tab`, to choose a segment. `Home` selects the root; `End` selects the current directory.",
    "Press `Enter` to open the selected ancestor, or click its segment. Use the mouse wheel to scroll long paths.",
    "Press `Esc`, click ‘Esc Cancel’ or click ‘[×]’ to cancel. Close Help to return to the selected segment and scroll position.",
];

const PATTERN: &[&str] = &[
    "Match filenames in this pane. ‘Mark’ and ‘Unmark’ keep hidden and filtered-out marks. ‘Replace’ clears all marks in this pane before marking visible matches, even if nothing matches. The other pane keeps its marks. Check the status area for the visible marked count.",
    "Wildcards match the whole filename: * matches a sequence; ? matches one byte. ‘Regex’ searches names; ^ and $ anchor the match. ‘Case sensitive’ applies to both modes.",
    "While typing in ‘Pattern’, use `Alt+w` for ‘Wildcard’, `Alt+x` for ‘Regex’ and `Alt+s` for ‘Case sensitive’. Type ? as part of the pattern; use `F1` for Help.",
    "Outside ‘Pattern’, use `w`, `x` and `s` for those settings. Press `Tab` / `Shift+Tab` or click to choose a field or action. `Space` activates the focused control.",
    "`m` ‘Mark’ adds matching entries, `u` ‘Unmark’ removes them, and `r` ‘Replace’ clears all pane marks and marks the visible matches. While typing, use `Alt+m` / `Alt+u` / `Alt+r`.",
    "`Enter` in ‘Pattern’ moves to an available action; press `Enter` again to apply it. Correct invalid or overlong expressions before applying. `Esc` cancels the form without changing marks.",
];
const TRANSFER: &[&str] = &[
    "Copy or move the listed selection to the destination you enter. In single-pane view, the destination starts in the source directory. Use `F3` to select Local or an authenticated SSH host when available. `Ctrl+a` clears the destination, `Backspace` edits, `Enter` starts and `Esc` cancels.",
    "`F2` toggles SHA-256 verification. For SSH transfers, turn it off or remove symbolic links from the selection.",
    "Same-endpoint SSH transfers show their route before approval. `F4` switches between server-side transfer and client streaming. Server-side rename has no independent checksum. Relay between independent SSH servers requires approval even with Shift. For different logins on the same SSH service, download a local copy and upload it instead. Data passes through the client. SHA-256 rereads both files through the client. If an entry already exists, choose how to handle it in the conflict prompt.",
];
const CREATE: &[&str] = &[
    "Create an empty file or directory in the shown parent. The parent label shows the local directory or SSH location. Type one name. `Ctrl+a` clears the field and `Backspace` edits. Existing entries are never overwritten.",
    "Press `Enter` to create once the name is valid and the required details fit on screen. `Esc` cancels. Click the field or a control to focus it.",
];
const RENAME: &[&str] = &[
    "Rename the selected entry in its current local or SSH directory. Type the new name; `Ctrl+a` clears the field. `Enter` renames and `Esc` cancels.",
    "Check the source and new name. Local rename refuses an occupied name. SSH rename may prompt you about an occupied name. If the original name contains escaped filename bytes, type the replacement name.",
];
const TRASH: &[&str] = &[
    "Review the selected entries and folder totals. You cannot confirm while tfm is counting, after an error, or when required details do not fit on screen.",
    "On SSH, TFM checks whether each selected path can use Trash. If Trash is unavailable, a separate review can prepare permanent deletion. A failed Trash job stays in Jobs for inspection.",
    "Only uppercase `T` confirms the move to Trash. Lowercase `t` does not confirm. `Enter` and `Esc` cancel. Close Help before confirming.",
];
const DELETE: &[&str] = &[
    "Permanent deletion cannot be undone. Check the selected entries and folder totals on the local or SSH filesystem. Counting must finish without errors, and the required details and selected entries must be visible before you can confirm.",
    "Only uppercase `D` confirms permanent deletion. Lowercase `d` does not confirm. `Enter` and `Esc` cancel. Close Help before confirming.",
];
const ATTRIBUTES: &[&str] = &[
    "Change supported permissions or the local read-only setting for the shown selection. SSH permissions use octal mode bits. TFM refuses local links and special entries. To change an SSH link itself, the server must support no-follow permissions. `Ctrl+a` clears the field; `Enter` applies the change and `Esc` cancels.",
];
const DESTINATION_NAME: &[&str] = &[
    "Edit the suggested ‘Destination name’ or paste a new name. Press `Enter` to use it for this entry.",
    "Press `F2` to ‘Skip’ this entry or `Esc` to cancel the job. `F9` opens ‘Jobs’ without losing your edits.",
];
const CONFLICT: &[&str] = &[
    "Compare ‘Incoming’ (source) with ‘Existing’ (destination). Use `Up` / `Down` to choose an available action, then `Enter` to apply it.",
    "`s` ‘Skip’, `r` ‘Replace’, `k` ‘Keep both’, `n` ‘Newer’. `a` ‘Apply to all’ uses your choice for later conflicts of the same kind. `Esc` cancels the job. These letters work in either case.",
    "‘Newer’ requires both modification times. It keeps ‘Existing’ unless ‘Incoming’ is newer. Close Help to return to your choice and ‘Apply to all’ setting.",
];
const JOBS: &[&str] = &[
    "Choose a job with `Up` / `Down` or a click. Press `e` ‘Evidence’ to see entry details, receipts and recovery paths; press it again for the summary.",
    "SFTP progress counts acknowledged file bytes. When a rate and time estimate appear, they cover the transfer stage. Verification and publication appear separately.",
    "`c` ‘Cancel’ requests a safe stop. Use `r` ‘Retry’ for unfinished work, or `x` to ‘Reconcile’ a native result or ‘Inspect recovery paths’ for an SFTP job. Only available actions are enabled. `Enter` opens a pending file conflict; `Esc` closes ‘Jobs’.",
    "Scroll details with `PageUp` / `PageDown` or the mouse wheel. Action letters work in either case. Close Help to return to the selected job and scroll position.",
];
const EXIT: &[&str] = &[
    "Wait for jobs to finish or stop safely before you quit. `r` ‘Return’ (also `Enter` or `Esc`), `w` ‘Wait then exit’, `c` ‘Cancel safely then exit’. These letters work in either case.",
    "Close Help to return to the exit choices. Choose an action there to quit or stop jobs.",
];
const SFTP_EXIT: &[&str] = &[
    "Sent SFTP requests may still complete. After checks finish, press `F10` when enabled to save a private recovery report and exit. TFM preserves unverified stages.",
    "Press `Enter` or `Esc` to stay. If report saving fails, press `F10` to retry or `q` to exit without the report. Close Help before choosing an exit action.",
];
const INCIDENT: &[&str] = &[
    "Your system reported a critical problem during a Trash operation. Check the job details and recovery information. Wait for active jobs and reconcile unknown native outcomes before acknowledging. Unresolved SFTP outcomes require separate exit confirmation.",
    "Type ACKNOWLEDGE exactly, then press `F10` when enabled. `Enter` and `Esc` keep tfm open. Close Help before entering the acknowledgement.",
];

fn bound(app: &App, action: Action) -> &str {
    app.help_entry(action)
        .map_or("Unbound", |entry| entry.keys.as_str())
}
fn metadata(app: &App) -> Vec<HelpParagraph> {
    vec![
        paragraph(
            if cfg!(windows) {
                "Inspect the selected entry. Windows owners show account names or SIDs; unresolved names keep the SID. Click attributes, times or owner to change their format."
            } else {
                "Inspect the selected entry. Click attributes, times or owner/group to change their format."
            },
            &[],
        ),
        paragraph(
            "Count files and folders inside the selected directory: `{}`.",
            &[bound(app, Action::Count)],
        ),
        paragraph(
            "Stop a running count, or close ‘Info’ when no count is running: `{}`.",
            &[bound(app, Action::Cancel)],
        ),
        paragraph(
            "Scroll with `{}` / `{}`, `{}` / `{}`, `{}` / `{}`, or the mouse wheel.",
            &[
                bound(app, Action::Up),
                bound(app, Action::Down),
                bound(app, Action::Home),
                bound(app, Action::End),
                bound(app, Action::PageUp),
                bound(app, Action::PageDown),
            ],
        ),
        paragraph(
            "Open ‘Info’ from the file list: `{}`. Close Help to return to ‘Info’ at the same scroll position. Close ‘Info’ to navigate or start a file operation.",
            &[bound(app, Action::Metadata)],
        ),
    ]
}

const VIEW_OPTIONS: &[&str] = &[
    "Change the active pane's display settings. Use `Up` / `Down` or the mouse wheel to select a setting. Press `Space` / `Enter` or click its row to change it.",
    "Changes take effect at once. `Esc` closes the menu and keeps them. A changed named profile shows ‘Modified’; the saved profile stays unchanged.",
];
const VIEW_PROFILES: &[&str] = &[
    "Choose saved display settings with `Up` / `Down`, `Home` / `End` or the mouse wheel. Click a profile to select it. Press `Enter` to apply it to the active pane.",
    "Press `Space` on a profile to select ‘Apply selected to both’, then `Enter` or `Space` to apply it. You can also click that row. Profiles change display settings; your pane locations stay the same.",
    "Choose ‘Save active as…’ to name and save the active pane's settings. Check the status area for confirmation. `Esc` closes the list without applying the selected profile.",
];
const SAVE_PROFILE: &[&str] = &[
    "Type a name for the active pane's display settings. You can include ? in the name; use `F1` for Help. `Backspace` removes the last character.",
    "Press `Enter` to save. Using an existing name replaces that profile. Correct name errors in the form. TFM reports configuration save failures in notifications. Pane locations stay unchanged. `Esc` discards the name and returns to the profile list.",
];
