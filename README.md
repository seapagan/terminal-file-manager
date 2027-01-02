# Terminal File Manager

`tfm` is a keyboard-first file manager for Linux, macOS and Windows. Browse
local files and remote SFTP directories side by side without leaving the
terminal.

- Browse in one or two panes with independent history, filtering and sorting.
- Mark files by hand, extension or pattern. Copy or move files and directories
  between your computer and an SSH server, or between two servers.
- Create, rename and delete entries in either pane. Press **F9** to track
  transfers and retry unfinished work in [Jobs](#work-with-files).
- Choose columns and view profiles, inspect metadata, and copy names and paths.
- Connect to SSH servers using OpenSSH aliases, saved hosts or a typed address.

## Install from source

TFM has no public release yet. Build with Rust 1.95.0 or newer:

```sh
git clone https://github.com/seapagan/terminal-file-manager.git
cd terminal-file-manager
cargo install --path . --locked
```

Try it from the checkout with `cargo run --locked`. Put any TFM arguments
after `--`.

## Get started

```sh
tfm                             # Browse the current directory
tfm /path/to/directory          # Open a directory
tfm -2                          # Show two panes
tfm /path/to/left /path/to/right  # Open two locations
tfm --help
```

One path sets the starting directory for both panes. If the terminal is too
narrow for two panes, TFM shows the active one. Click a pane to focus it,
double-click a folder to enter it, or click a path segment to jump to an
ancestor. Use Alt+l to pick from the full path.

Press **?** or **F1** for searchable Help. In a dialog, use F1 for help with
the current task, including while editing a field. Help shows your configured
shortcuts.

## Browse over SSH

1. Press **Alt+s** in a local pane. Enter `user@host[:port]` for a direct
   connection, or enter an OpenSSH alias on its own to use its settings.
   Press **F3** to search recent connections, saved hosts and OpenSSH aliases.
2. For a new host, compare the displayed SHA256 fingerprint with a fingerprint
   from a trusted source before choosing **Trust once** or **Trust and
   remember**. TFM checks OpenSSH `known_hosts` and refuses changed or revoked keys.
3. Leave authentication on **Automatic** to use eligible agent identities,
   private keys and supported server prompts. This includes encrypted keys,
   passwords and keyboard-interactive MFA. Use Left/Right on the Authentication
   row to choose a method. **SSH agent** uses agent identities only. In
   **Private key** mode, use **F4** to search `~/.ssh` or type a key path.
   Use Tab and Shift+Tab to move between fields and buttons.

In the **F3 host picker**, use F3 to create a saved host, F4 to save a manual
entry, F5 to edit, F6 to duplicate, or F8 to remove an eligible entry. F1
explains the available actions. Edit OpenSSH aliases in their configuration
files. Removing a saved host from **Recently used** keeps its definition.

TFM supports independent trust and login at each OpenSSH `ProxyJump` hop.
Edit jump routes in OpenSSH configuration. TFM refuses aliases that rely
on settings it cannot apply, including executable `ProxyCommand` and
port forwarding. TFM saves host definitions without passwords,
passphrases or MFA answers.

Debian and Ubuntu OpenSSH can accept group-writable SSH configuration files
when the file's group contains only its owner. On Unix, TFM rejects group-writable
SSH configuration by default. Run `chmod g-w` on the file named in the error.
If you trust everyone who can write your user SSH configuration, set the
following in your [TFM config.toml](#configuration-and-sessions) and restart
TFM.

```toml
[ssh]
allow_group_writable_config = true
```

The setting covers user configuration and its includes. For details, see
[SSH configuration on Unix](SECURITY.md#ssh-configuration-on-unix).

**SSH session capacity.** Allow at least four sessions per connection for
full concurrency (`MaxSessions 4` or higher on OpenSSH). With fewer slots,
TFM gives browsing priority and queues work. One slot can serve both panes
in turn. Optional capability checks may remain unverified.

After the first listing on a new SSH connection, TFM can run an optional
remote executable check when another session slot is available. It looks
for zoxide and potential Trash tools in absolute directories, then runs
`zoxide --version` if it finds zoxide. Panes sharing the connection share
the result. Recovery checks the replacement connection. Servers that
offer only SFTP or deny remote commands still support browsing.

In an SSH pane, **Alt+s** shows the current host and its capabilities.
Press **F1** for Help while editing the connection form. The form treats
`?` as text in the endpoint field.
Disconnect to return to the pane's previous local directory, or connect to
another host. If the connection drops, TFM keeps the last listing marked
stale and retries. Use Alt+s to cancel or reconnect by hand. Enter fresh
credentials if prompted.

**First connection to Windows OpenSSH.** A newly created Windows account may
take long enough to initialise its user profile that TFM disconnects before the
first SFTP listing. If this happens, sign in with the OpenSSH `sftp` client
using the same account and run `ls`. Once it lists the directory, retry in TFM.

Browsing and transfers need only SFTP on the server. Use **F5** to copy
between a local pane and an SSH pane, or **F6** to move. A move removes each
source only after TFM verifies the destination. Remote ownership appears as
numeric IDs when available. TFM can download readable symbolic links to Unix
filesystems. TFM uploads the link itself and preserves its target as read
from the source, including relative, absolute, and dangling targets. Unix keeps
the raw target bytes. Windows requires a target that TFM can encode as UTF-8
without loss. TFM uses the order advertised by the SFTP server, then an explicit SSH host
override, then the order for a recognised server. OpenSSH (including Windows),
Paramiko and ProFTPD's mod_sftp use target-first. AsyncSSH uses link-first.
TFM refuses the upload and keeps the source when the order is unknown.

If you know the server's order, set `SFTPSymlinkOrder link-first` or
`SFTPSymlinkOrder target-first` in the selected `Host` stanza of your SSH
config. If you share the file with system OpenSSH, put
`IgnoreUnknown SFTPSymlinkOrder` before the first `SFTPSymlinkOrder` directive.
Use the OpenSSH alias if you need this override. When you duplicate the alias,
TFM lists the setting as omitted because saved hosts cannot store it.

## Work with files

Press **Alt+n** to create an empty file or **F7** to create a directory.
In local and SSH panes, TFM highlights the new entry if it's visible and
keeps your existing marks. If you move the cursor or change the selection
while the job runs, TFM keeps your choice.

File operations use the visible marked entries, or the highlighted entry if
no marked entries are visible. Hidden or filtered-out marks stay selected but
are excluded from operations. With two visible panes, copy and move target
the other pane. For local and local ↔ SSH transfers, a single entry starts at
once and multiple entries ask for confirmation. Shift+F5 and Shift+F6 skip
that routine confirmation. In one-pane mode, edit the destination in the
dialog. Press **F3** to change the destination backend or host. An SSH
**To** field shows `sftp://user@host:port/directory`. Edit the directory
only. **F2** toggles SHA-256 verification. For SSH transfers, turn it off
or remove symbolic links from the selection.

Matching directories merge. Conflict prompts default to **Skip**, including
with a quick shortcut. If the destination cannot represent a filename, edit
or paste a name and press **Enter**. Press **F2** to skip the entry, **Esc**
to cancel the job or **F9** to open Jobs without losing your edits.

Copy and Move transfer the logical contents of NTFS-compressed files. The
destination filesystem applies its own compression settings. Transfer progress
shows logical bytes, and Jobs reports known compression differences.

Within the same authenticated SSH endpoint, use **F5** to copy or **F6** to
move. TFM uses server-side transfers where supported. If TFM offers to
stream the data through your client, approve that route before starting.
Shift cannot skip route approval.

Between independent SSH servers, F5 and F6 ask you to approve a client
relay. Check **From**, **To**, **Route** and **Verification** before you
start or retry. Enlarge the terminal if those details don't fit.

Client streaming and relay both download the file to your client and upload
it to the destination. SHA-256 verification also reads both remote files
back through your client, even for a server-side copy.

TFM refuses Copy and Move between different accounts or authentication
identities on the same SSH service. Both logins may reach the same file
under different paths. Download a local copy, then upload it from there.
Check the destination before deleting any original.

Open **Jobs** with **F9** to check the source and destination of a queued
SFTP transfer. Press **e** for individual paths. During a transfer, Jobs shows
acknowledged file bytes and, once enough data has arrived, the transfer rate
and estimated time remaining. Verification and publication
appear as separate stages. If the connection has one usable session slot, a
directory listing waits for the active SFTP operation to release it. You can
continue using the local pane or request cancellation while the listing waits.

In an SSH pane, you can create an empty file or directory, rename an entry
and change permissions where the server supports it. Changing permissions on
a symbolic link requires server support for changing the link itself.
For Win32 OpenSSH, use a distinct intermediate name to change only the case
of an entry's name.

Press **F8** to check whether the selected SSH entries can move to the
server’s Freedesktop Trash. When Trash is unavailable, you can open a
separate permanent-deletion preview. Permanent deletion requires its own
confirmation, including when you use a shortcut.

Review the Trash or permanent-deletion preview before confirming. **Enter
cancels permanent deletion.** If Windows asks whether to delete an item it
cannot recycle, choose **No** to keep it. Open **Jobs** with F9 for progress,
cancellation and retry. SFTP retries keep the original route and destination.
Confirm retries that use client streaming or relay. If the original destination
directory has changed, review the destination before starting a new transfer.

In **Jobs**, press **e** for **Evidence** and use **Inspect recovery paths**
when available. An unresolved outcome blocks retry. If TFM opens the
recovery exit prompt, press **F10** when enabled to save a private report and
quit. If saving fails, retry, return to TFM or choose **Exit without report**.
Notification history (Alt+h or Shift+F9) keeps expired toasts until you quit.

Press `y` to copy names or paths as plain text. For example, `y h f` copies
the highlighted entry's full path. Choose **Relative** to copy from the
current base. At **From**, use `s` to **Set base** or Shift+s for **Other base**.
Wait for confirmation before copying. The base must be accessible and stays
fixed as you browse. **Other base** requires compatible panes: for SSH, both
must use the same endpoint, verified host key and authentication identity.
Each SSH pane starts with its initial remote directory as its base. Press F1
in Copy Path for base selection and clipboard limits. Reconnecting to recover
an existing pane keeps its chosen base.

In an SSH pane, **SFTP URL** includes the endpoint and preserves paths whose
bytes require escaping. On Linux, clipboard copying uses `wl-copy` on Wayland
or `xclip`/`xsel` on X11. When TFM itself runs over SSH it uses OSC 52, which
your terminal may reject even after TFM reports **Sent**.

## Default shortcuts

| Keys | Action |
| --- | --- |
| Up / Down or `k` / `j` | Move through the listing |
| Enter / Backspace or Alt+Up | Enter a directory / go to its parent |
| Alt+Left / Alt+Right | Back / forward |
| Alt+p / Tab / Alt+m | Toggle two panes / switch pane / maximise or restore |
| Ctrl+Left / Ctrl+Right | Adjust the pane split |
| Space / Shift+Up or Shift+Down | Toggle a mark / extend or shrink a range |
| Ctrl+a / Ctrl+u | Mark all / clear marks in the visible listing |
| Alt+b / Alt+e / Alt+Shift+e | Mark by pattern / extension / final extension |
| `/` / `h` / `i` | Filter / toggle hidden entries / cycle Git-ignore mode |
| `s` / `v` / `g` | Cycle sort / reverse sort / group directories |
| `S` / `G` / `H` / `I` | Open Sort / Group / Hidden / Ignore options |
| Shift+v / Alt+v | View options / view profiles |
| `r` | Refresh the listing |
| Alt+i / Alt+o / F2 | Metadata sidebar / popup / preferred view |
| `c` in metadata | Count a local directory's items and size |
| F5 or Alt+c / F6 or Alt+x / F7 | Copy / move / create directory |
| Alt+n / Alt+r / Alt+a | Create empty file / rename / edit attributes |
| F8 / Shift+F8 / F9 or Alt+j | Trash preview / permanent-deletion preview / Jobs |
| Alt+h or Shift+F9 | Notification history |
| `q` or F10 / Shift+q | Quit / save local navigation session and quit |

Wildcard patterns match whole filenames. Regex can match part of a name.
Pattern **Replace** and the extension shortcuts clear all marks in the active
pane before marking visible matches. A pattern with zero matches clears that
pane's marks in Replace mode. The other pane keeps its marks. Alt+e respects
compound endings such as `.tar.gz`. Alt+Shift+e uses the final extension.

Esc clears the active filter from the listing. Hidden entries are off and
Git-ignored entries are dimmed by default. Ignore matching is case-sensitive
and skips Git configuration includes. Git itself is optional for browsing.
TFM refreshes local listings on Linux and macOS as files change. Use `r` for
external changes on Windows and in SSH panes.

If your terminal captures a shortcut, use an alternate binding or reassign it
in `config.toml`. Alt+o opens metadata when Windows Terminal uses Alt+Enter for
fullscreen. In Zellij, Ctrl+G toggles locked mode so TFM receives shortcuts.
Zellij and the Herdr desktop app may capture Alt+h. Use Shift+F9 for history.
Herdr may also reserve Alt+j, Alt+k, Alt+l and F2.

## Views and metadata

Shift+v opens View Options for columns and formatting. Alt+v offers
**Compact**, **Detailed** and **Minimal**, plus saved profiles. Choose **Apply
to both** to use a view in both panes. Click an attribute, owner or timestamp
in metadata to change its format.

On Windows, red filenames identify the **System** attribute. Windows
permissions still govern access. **Symbolic** shows `RHSA` flags, with `-`
for unset attributes. **Native hex** shows the full bitmask. Owner names
appear as `DOMAIN\user` where available. **Numeric** shows the SID, which TFM
also displays if name lookup fails. On Unix, choose **Symbolic** for file
type and permission letters or **Octal** for four permission digits.

## Configuration and sessions

Preferences live in `tfm/config.toml` under your configuration directory. TFM
creates the file on interactive startup if needed. An invalid or unreadable
configuration reports an error instead of replacing your settings.

| Platform | Configuration directory |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME` or `~/.config` |
| macOS | `$XDG_CONFIG_HOME` or `~/Library/Application Support` |
| Windows | `%APPDATA%` |

Example:

```toml
two_panes = true
keep_filter_on_navigation = true
ignore = "dim" # "dim", "hide" or "off"
human_sizes = true

[columns]
size = true
modified = true
attributes = true
owner = false

[bindings]
"Ctrl+f" = "filter"
```

| Setting | Values and effect |
| --- | --- |
| `split_percent` | Left pane share, 20–80. Default 50. |
| `mouse` | Enable mouse input. Default `true`. |
| `fuzzy_timestamps`, `owner_display` | Relative times with `true`, dates by default. Owners use `"names"` or `"numeric"`. |
| `path_hover`, `inactive_pane_border`, `ssh_pane_border` | Hex colours such as `"#70e080"` for path hover, inactive borders and the active SSH border. The SSH border defaults to bright green. |
| `operation_concurrency` | Active file operation jobs. Default 2, minimum 1. Changes take effect when you restart tfm. |
| `toast_placement`, `toast_expiry_seconds` | `"top-left"`, `"top-right"`, `"bottom-left"` or `"bottom-right"` (default). Expiry 1–60 seconds, default 5. |
| `clipboard.osc52_fallback` | Set `osc52_fallback = true` under `[clipboard]` to allow local terminal clipboard fallback. Default `false`. |
| `pattern_mode`, `pattern_case_sensitive` | Startup pattern defaults. Use `"wildcard"` (default) or `"regex"`, with case sensitivity on by default. |

Settings remain active for the current run if a save fails. Check notification
history for the path and error. Use the typed character when binding
punctuation in `[bindings]`.

Use **Keep filter on navigation** in View Options to retain the filter
when changing directories. Use
`compound_extensions_extend` to add suffixes such as `.tar.br`, or set
`compound_extensions` to replace the defaults. Set `NO_COLOR` to disable
colours.

With local panes, Shift+q saves their locations, layout and relative-path base.
Use `tfm --restore-session` by itself or with `-2`. Set `restore_session = true`
to restore automatically when you launch TFM without directory arguments.
To save locations without opening the interface, use
`tfm --save-session -2 /path/to/left /path/to/right`.
Remote sessions, marks, filters, directory history and Jobs stay in the
current run.

## Project information

[Contributing](CONTRIBUTING.md) · [Architecture](docs/architecture.md) ·
[Planned work](TODO.md) · [Security reporting](SECURITY.md)

TFM is licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
See [third-party notices](THIRD_PARTY_NOTICES.md) and
[source attribution](docs/provenance.md).
