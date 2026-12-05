# Terminal File Manager

`tfm` is a keyboard-first terminal file manager for Linux, macOS and Windows.
Browse in one or two panes, copy and move files, rename entries, filter and mark
selections, and inspect file information without leaving the terminal.

Browse remote directories over SSH/SFTP in a read-only pane. Enter opens
directories. A file viewer and editor are planned.

## Installation

There is no public release yet. Build and install from source with Rust 1.95.0
or newer:

```sh
git clone https://github.com/seapagan/terminal-file-manager.git
cd terminal-file-manager
cargo install --path . --locked
```

The installed command is `tfm`. To try it without installing, use
`cargo run --locked` and put CLI arguments after `--`.

## Getting started

```sh
tfm                              # Browse the current directory
tfm /path/to/directory           # Browse a chosen directory
tfm -2                           # Start with two panes
tfm /path/to/left /path/to/right # Start with two different locations
tfm --help                       # See command-line options
```

A single directory argument sets both panes. Each pane keeps its own location
and view settings; narrow terminals show the active pane.

Click to focus a pane, double-click a folder to enter it and use the wheel to
scroll. Click a path component to jump to an ancestor, or use Alt+l to open
**Go to directory**.

Press `?` or F1 for Help. In the file list, you can search Help; in a dialog,
you see instructions for that dialog. Use F1 while editing a text field, where
`?` stays part of the text.

## Browse an SSH server

Press Alt+s in a local pane and enter `user@host[:port]` in the SSH host field. TFM checks the server key against
the default OpenSSH `known_hosts` files before sending credentials. For a new
host, compare the SHA256 fingerprint with one from your administrator or another
trusted source. Choose **Trust once** or **Trust and remember**. TFM refuses
changed or revoked keys.

**SSH session capacity.** For full concurrency, allow at least four session
channels per SSH connection (`MaxSessions 4` or higher on OpenSSH). TFM
starts browsing before checking channel capacity. With fewer slots, TFM
queues work and gives browsing priority. One slot still supports both panes
over the same connection, with listings taking turns. Optional checks can
remain unverified when there is too little room to run them safely.

**Automatic** is the default. TFM uses the methods the server offers and the
OpenSSH alias allows. For public-key authentication, it tries eligible agent
identities before private-key files. For a literal endpoint, it looks for
`id_rsa`, `id_ecdsa` and `id_ed25519` in `~/.ssh`. It prompts for a key
passphrase, password or keyboard-interactive answers when needed, including an OTP
after key authentication. Use Left or
Right on the Authentication row to choose **SSH agent**, **Private key**,
**Password**, or **Keyboard-interactive** explicitly. In Private key mode,
press F4 to search `~/.ssh`, or enter a key path and its passphrase if needed.

A second pane connecting to the same account can reuse a compatible live
session after TFM checks host trust. If the connection is lost, TFM needs
fresh answers to reconnect. The history keeps the 24 most recently used hosts.

Use Tab or Shift+Tab to move between fields and buttons. Press Enter to
connect or activate the focused button. Press `?` for dialogue help, or F1
while typing a key path or secret.

The active pane opens the server's initial directory in read-only mode.
Click a path segment to open that directory. Click the ellipsis or press Alt+l
to choose an ancestor from the full path. You can mark entries, inspect
listing metadata and copy paths from the SSH pane.
Type a configured alias on its own to use OpenSSH settings. TFM reads
`~/.ssh/config` and the system SSH config, including matching `Include` files.
A literal `user@host[:port]` connects directly. An alias uses its configured
host, port, user and `ProxyJump` route. List up to eight jump hosts in order,
using aliases or `[user@]host[:port]` entries separated by commas. TFM
verifies and authenticates each host separately. Edit jump routes in
OpenSSH configuration. TFM rejects executable `ProxyCommand` settings.
TFM uses configured identity files and the agent, and honours `HostKeyAlias`,
`UserKnownHostsFile` and `GlobalKnownHostsFile`. Select Private key to enter
a passphrase for an encrypted key. TFM rejects settings that require
unsupported routing, authentication or trust. For aliases, TFM honours
`KbdInteractiveAuthentication` and the enabled methods in
`PreferredAuthentications`.
`IdentitiesOnly yes` limits the agent to keys matching configured identity
files. `Ciphers`, `KexAlgorithms` and `MACs` accept replacement lists and
the `+`, `-` and `^` modifiers within TFM’s supported transport algorithms.

The F3 picker groups recently used connections, TFM saved hosts and OpenSSH
aliases. Use F3 New for an empty editor, F4 Save to promote a recent manual
endpoint, F5 Edit for manual or saved entries, and F6 Duplicate to make a new
saved host from any entry. TFM warns when an OpenSSH copy leaves out a setting that changes how it connects. F8 removes a recent entry from history or
removes a definition from the saved section.

TFM stores saved names, endpoints, authentication methods and key paths in
`ssh-hosts.toml` beside its preferences. Enter passwords and passphrases
when you connect.

Use Alt+s in an SSH pane to disconnect, connect to another host or check
remote capabilities. TFM checks SFTP support and runs a fixed, read-only SSH
probe after the first listing loads. It looks for executables in the remote
`PATH`, then `$HOME/.local/bin` and the Cargo bin directory
(`${CARGO_HOME:-$HOME/.cargo}/bin`). The dialogue distinguishes reduced SSH
session capacity from an inconclusive check. Browsing works on SFTP-only
servers. Advertised extensions and
detected tools do not grant permission to modify remote files.
Disconnecting returns that pane to its previous local directory.
Both panes can share one SSH connection and browse independently when they
use the same route, compatible settings and credentials, and matching
`known_hosts` entries.
The connection stays open until both panes disconnect or you quit TFM.
Press Esc to cancel a connection attempt.

If SSH drops, TFM keeps the last listing while it reconnects. Panes sharing
one connection recover together and refresh their own directories. Use Alt+s
to cancel a retry or reconnect by hand. If TFM needs a password or passphrase,
enter it again in the reconnect dialogue. If a directory is gone, its last
listing stays marked stale until you navigate to a directory you can read.

## Keyboard shortcuts

Customise these default shortcuts in `config.toml`. The tables show uppercase
letter shortcuts as `Shift+` plus the lowercase letter.

### Navigation and layout

Newly opened directories highlight `..`, so Enter returns to the parent.
Going up selects the directory you left; back and forward restore saved focus.

| Keys | Action |
| --- | --- |
| Up/Down or `k`/`j` | Move through the listing |
| Home / End / PageUp / PageDown | Jump or scroll through the listing |
| Enter / Backspace (or Alt+Up) | Enter a directory / go to its parent |
| Alt+Left / Alt+Right | Go back / forward in directory history |
| Alt+l | Open Go to directory |
| Alt+s | Connect or disconnect SSH in the active pane |
| Alt+p | Toggle one or two panes |
| Tab / Shift+Tab | Switch active pane |
| Ctrl+Left / Ctrl+Right | Adjust the pane split |
| Alt+m | Maximise or restore the active pane |

### Selection and display

| Keys | Action |
| --- | --- |
| Space / Insert | Toggle a mark / toggle a mark and advance |
| Shift+Up / Shift+Down or Shift+click | Extend or shrink a marked range |
| Ctrl+a / Ctrl+u | Mark all / clear marks in the visible listing |
| Alt+b | Select by wildcard or regex |
| Alt+e / Alt+Shift+e | Replace all marks in the active pane by extension / final extension |
| `/` | Filter the listing; Enter accepts, Esc cancels or clears |
| `h` | Show or hide hidden entries |
| `i` | Cycle Git-ignore display: dim, hide, off |
| `s` / `v` / `g` | Cycle sort order / reverse order / directory grouping |
| `S` / `G` / `H` / `I` | Open Sort / Group / Hidden / Ignore choices |
| `r` | Refresh the directory |
| Shift+v / Alt+v | View options / view profiles |

On Linux and macOS, TFM refreshes the listing as files change, including their
sizes and modification times. **On Windows, press `r` to refresh after external
changes.** Reopen an unavailable or replaced directory after resolving the error.

### Information and exit

| Keys | Action |
| --- | --- |
| Alt+i | Toggle metadata sidebar |
| Alt+Enter / Alt+o | Open metadata popup |
| F2 | Open the preferred metadata view |
| `c` (in metadata) | Count a directory's contents and size |
| F12 | Toggle colour diagnostics |
| Alt+PageUp / Alt+PageDown | Scroll colour diagnostics |
| `?` / F1 | Open Help |
| Alt+h / Shift+F9 | Open session notification history |
| Alt+k / Ctrl+Alt+k | Dismiss oldest toast / dismiss all toasts |
| `q` / F10 / Ctrl+c | Quit without saving a session |
| Shift+q | Save the navigation session and quit |

### Local operations

| Keys | Action |
| --- | --- |
| F5 / Alt+c | Copy the visible selection |
| F6 / Alt+x | Move the visible selection |
| Shift+F5 / Shift+c | Copy without multi-entry confirmation |
| Shift+F6 / Shift+m | Move without multi-entry confirmation |
| F7 | Create a directory |
| Shift+F7 / Alt+n | Create an empty file |
| Alt+r / Alt+a | Rename one entry / edit supported attributes |
| F8 / Delete / Alt+t | Preview and move the selection to native Trash |
| Shift+F8 / Shift+Delete / Alt+d | Preview permanent deletion; Enter cancels |
| F9 / Alt+j | Jobs, progress and results |
| `y` | Copy names or paths to the clipboard |

### Filters and pane options

An active filter appears as **FILTER:** at the bottom of the pane. A filtered
listing with no matches shows **No matches — FILTER active**.

TFM clears the pane's filter after you enter another folder. To keep filters as
you browse, set `keep_filter_on_navigation = true` in `config.toml` or select
**Keep filter on navigation** in View Options (Shift+v). Refreshes and failed
navigation keep the filter.

Press `S`, `G`, `H` or `I` to open **Sort**, **Group**, **Hidden** or **Ignore**
choices for the active pane, or click the corresponding control at the bottom
of a pane. The menu highlights the current setting and opens above the control.
If the control is hidden at a narrow width, the keyboard shortcut still opens
the menu near the bottom of the active pane.
Use Up/Down and Enter, or click a choice; Esc closes the menu without applying
it. Press the same popup shortcut to close it, or another popup shortcut to
switch menus. Switching discards the pending choice. Press F1 or click `[?]` to
read about each option. Esc closes Help and returns to the same highlighted
choice. Lowercase `s`, `g`, `h` and `i` keep their direct
cycle or toggle behavior. Configure the popup shortcuts with the `sort-menu`,
`group-menu`, `hidden-menu` and `ignore-menu` actions in `[bindings]`.

View Options (Shift+v) also lets you switch between one and two panes for the
current session. The `two_panes` setting controls the startup layout.

### Terminal shortcut conflicts

Terminal emulators, multiplexers and desktop terminal hosts can capture shortcuts
before TFM receives them. Windows Terminal can use `Alt+Enter` for fullscreen;
use `Alt+o` to open TFM's metadata popup. Zellij and the Herdr desktop app can
use `Alt+h` for pane focus; use `Shift+F9` for TFM's notification history. The
Herdr desktop app may also reserve `Alt+j`, `Alt+k`, `Alt+l` and F2.

In Zellij, press **Ctrl+G** to toggle locked mode. While locked, Zellij passes
its usual shortcuts through to TFM; press Ctrl+G again to unlock.

For a shortcut your terminal still captures, choose a key combination it passes
through and bind it in TFM's `config.toml`. You can keep your terminal settings
unchanged. For example, add these entries to `[bindings]`:

```toml
"Ctrl+F9" = "notifications"
"Ctrl+F2" = "metadata"
```

Help shows the shortcuts in use after your changes.

## Working with files

File operations use the visible marked entries. If no marked entries are
visible, TFM uses the highlighted entry. Filtering or hiding an entry keeps
its mark but excludes it from operations. The `..` row is for navigation; you
cannot mark it or use it in file operations. TFM hides hidden entries and dims
Git-ignored entries by default. The same display controls work in SSH panes.
TFM honors inherited and nested `.gitignore` files, repository excludes and
global excludes in local and SSH checkouts. In Dim or Hide mode, SSH panes
read rules over SFTP. Press `r` to refresh the directory and its rules.
Entries stay visible if TFM cannot determine their ignore status. For remote
global excludes, TFM uses the server’s initial SFTP directory as the home.
Ignore rules match case-sensitively, regardless of Git's `core.ignoreCase`
setting. TFM reads `core.excludesFile` from the configuration files it
discovers directly. It does not follow Git `include` or `includeIf` directives.
Git is optional.

On Windows, red filenames identify files and directories with the System
attribute. Windows permissions still determine access.

Use `Alt+e` to select visible files with the same extension as the highlighted
file. Configured compound extensions such as `.tar.gz` stay distinct from `.gz`.
Use `Alt+Shift+e` to match the final extension, including both `.gz` and `.tar.gz`
files. By default, TFM recognises seven compound extensions: `.tar.gz`,
`.tar.xz`, `.tar.bz2`, `.tar.zst`, `.tar.lz`, `.tar.lzma` and `.tar.Z`.

To add extensions while keeping these defaults, set this in `config.toml`:

```toml
compound_extensions_extend = [".tar.br", ".user.js"]
```

To replace the defaults, use `compound_extensions`:

```toml
compound_extensions = [".tar.gz", ".tar.xz"]
```

You can combine both settings. This recognises only the four listed extensions:

```toml
compound_extensions = [".tar.gz", ".tar.xz"]
compound_extensions_extend = [".tar.br", ".user.js"]
```

An empty replacement (`compound_extensions = []`) disables the defaults; any
additions still apply. An empty additive list has no effect. Matching is case
sensitive. Duplicate extensions count once, keeping their first occurrence.

On the first interactive start of each newer TFM version, TFM checks these
settings against its shipped defaults. If your replacement differs, a
dialog shows your complete list, the current defaults and their differences.
Choose **Keep my configuration** or **Use current defaults**. Choosing defaults
removes the replacement setting.

TFM then checks your additions against the chosen base list. If it finds
duplicates, a separate dialog shows those entries and the custom additions to
keep. Choose **Keep additions** or **Remove duplicates**. Entries excluded by a
retained replacement stay in the additive list.

Each dialog starts with its Keep action focused. Use Tab or Left/Right to
choose and Space or Enter to select. Use Up/Down or Page Up/Page Down to scroll
long lists. Esc or the close control keeps the current list; earlier approved
choices remain in effect. TFM shows only the dialogs that need a decision.

TFM saves the completed check, even if you keep your lists or no dialog appears,
with this marker:

```toml
compound_extensions_checked_version = "0.1.0"
```

TFM compares semantic versions, including prereleases. Equal or newer markers
skip the check and retain their recorded value. An invalid marker produces a
configuration error.

Both shortcuts clear all marks in the active pane, including marks on hidden
and filtered-out entries, then mark visible matches. The other pane keeps its
marks. If the highlighted entry has no usable extension, both shortcuts leave
all marks unchanged.

Alt+b opens pattern selection. Use a wildcard such as `*.rs` or a regular
expression (regex). Wildcards match whole filenames; regex matches within
filenames. Mark and Unmark affect matching visible entries. **Replace clears
all marks in the active pane, including marks on hidden and filtered-out
entries, then marks visible matches. Zero matches leaves the pane with no
marks.** The other pane keeps its marks. Review the preview before applying
a pattern.

TFM remembers the matching mode and case sensitivity until you quit. Each time
you open pattern selection, the pattern starts empty. Set
`pattern_mode = "wildcard"` (or `"regex"`) and `pattern_case_sensitive = true`
in `config.toml` to choose startup defaults.

With two panes, copy and move target the other pane: one entry starts at once,
while multiple entries ask for confirmation. With one pane, choose a destination
in the dialog. F2 in a transfer dialog toggles SHA-256 verification. Conflicts
default to Skip; directories merge.

Use Left/Right or Home/End to move through a text field. Backspace and Delete
edit at the cursor; Insert switches between insert and overwrite modes. On
terminals that support cursor shapes, a bar indicates insertion and a block
indicates overwrite. Pasted text starts at the cursor, and long fields scroll
horizontally.

Enter a single name to create a file or directory. TFM does not overwrite
existing entries.

Review Trash and permanent-deletion previews before confirming. **Enter cancels
permanent deletion.** TFM requires explicit approval for permanent deletion.
On Windows, TFM skips the ordinary Recycle Bin confirmation after you approve
its preview. Windows still warns if it cannot recycle an item: **No keeps the
item; Yes permits permanent deletion.** Jobs labels completed permanent
deletions on Windows as irreversible. Unverified or conflicting deletion
results remain critical or unknown.

In Jobs, `c` requests cancellation, `r` retries incomplete work and `x`
reconciles an unknown outcome by checking what happened. **Unknown outcomes
block retries and normal exit until resolved.** To quit during an operation,
choose whether to wait or request cancellation. TFM waits for active work and
cleanup to finish before exiting.

## Copy names and paths

Wait for the directory listing to load, then press `y`. Choose `m` Marked,
`h` Highlighted or `c` Current folder, followed by `n` Name, `r` Relative or
`f` Full path. For example, `y h f` copies the highlighted entry's full path.
Enter accepts defaults, Backspace returns to the previous step and Esc cancels.
TFM copies plain, unquoted text, with one line per marked entry.

Full path copies the plain absolute path in either pane. In an SSH pane,
choose `u` SFTP URL to include the username, host and port, or to copy a path
whose bytes cannot be represented as plain text.

While you choose, marked and highlighted entries keep their normal colours.
Other entries and browser controls in both panes use muted grey, or faint text
without colour. After choosing Marked or Highlighted, only that source stays
fully styled. Finishing or cancelling restores the browser.

The base folder for relative paths stays the same as you browse. The local base
starts at the first directory argument or the folder you launched TFM from.
Each SSH pane starts with its initial remote directory as its base and keeps it
until disconnect or replacement. At **From**, use `s` to set the base to this
pane's folder, or `Shift+s` for the other pane's folder in two-pane mode.
SSH panes can use **Other base** when both connections use the same endpoint,
verified host key and authentication identity. Wait for confirmation before
copying relative paths from the new base.

TFM must be able to access the base folder, including after restoring a
session. If it cannot, it leaves the base and clipboard unchanged. Choose
another base or use Name or Full path.

On Linux, clipboard copying needs `wl-copy` (Wayland) or `xclip`/`xsel` (X11).
TFM running over SSH copies through OSC 52, which requires terminal support.
**A `Sent` message means TFM sent the request; your terminal may still reject it.**
Press `F1` or `?` during Copy Path for clipboard setup, compatibility and limits.
Press `Esc` to return to the same choice, then `Esc` again to cancel.

## Views and metadata

Use Shift+v to choose columns, sorting and size, date, permission or ownership
formats. Alt+v offers **Compact**, **Detailed** and **Minimal** profiles, or you
can save a named view. Profiles apply to the active pane unless you choose
**Apply to both**.

Metadata views show the highlighted entry's details. For a local directory,
press `c` to count its contents and size. Press it again to refresh the count.
SSH metadata shows numeric user and group IDs when the server supplies them.
SSH panes do not calculate recursive totals.

On Unix, choose **Symbolic** for the file type and permissions (`drwxrwxr-x`),
or **Octal** for four permission digits (`0775`).

On Windows, **Symbolic** shows `RHSA` (read-only, hidden, system, archive),
with `-` for unset attributes. **Native hex** shows the full Windows bitmask.
Click metadata attributes, owner or time values to change their format.
The popup and sidebar share these choices for each pane during the session.

Windows owners appear as `DOMAIN\user`; **Numeric** shows the SID. TFM looks up
account names in the background and keeps the SID if it cannot find a name.
You can see ownership lookup errors in metadata.

## Notifications

Use `Alt+h` or `Shift+F9` to open notification history. TFM shows results and
errors in toasts or the status area. History includes expired toasts and lasts
until you quit. Critical incidents and unknown outcomes remain available in
Jobs after their toasts expire.

## Saving and restoring sessions

Shift+q saves both pane locations, the layout and relative-path base. Restore a
saved session, or save locations without opening the interface, with:

```sh
tfm --restore-session
tfm --save-session -2 /path/to/left /path/to/right
```

Quit without saving to keep the previous saved session. Set
`restore_session = true` to restore it on startup; paths you provide on the
command line take precedence. Marks, filters, directory history, notifications
and Jobs last for the current run.

## Configuration

You can start TFM without a configuration file. On interactive startup, TFM
creates or updates it to record completed compound-extension checks and saves
your preference changes as you make them in
`tfm/config.toml` under your platform's configuration directory:

| Platform | Configuration directory |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME` or `~/.config` |
| macOS | `$XDG_CONFIG_HOME` or `~/Library/Application Support` |
| Windows | `%APPDATA%` |

If a save fails, your settings remain active for the current run. TFM reports
the path and error in notifications and history. A later configuration change
triggers another save attempt; unrelated input does not retry the failed save.
Invalid or unreadable existing configuration produces a startup error; TFM
does not replace it with defaults.

Example:

```toml
two_panes = true
restore_session = false
split_percent = 50 # Range: 20–80
human_sizes = true
fuzzy_timestamps = true
owner_display = "names" # or "numeric"
ignore = "dim" # "dim", "hide" or "off"
mouse = true
# path_hover = "#b4f5ff"
# inactive_pane_border = "#767676"
# ssh_pane_border = "#70e080" # Active SSH border, defaults to terminal bright green
toast_placement = "bottom-right" # top-left, top-right, bottom-left, bottom-right
toast_expiry_seconds = 5 # Range: 1–60

[columns]
size = true
modified = true
attributes = true
owner = false

[clipboard]
osc52_fallback = false # Opt in to terminal clipboard fallback

[bindings]
"Ctrl+f" = "filter"
```

Custom bindings override defaults. To bind punctuation, use the character you
type rather than a `Shift+` symbol combination. Terminals cannot distinguish
every modified-key combination. Set `NO_COLOR` to disable colours.

## Contributing and licence

See [Contributing](CONTRIBUTING.md) for development instructions,
[security reporting](SECURITY.md) to report a vulnerability, and the
[architecture](docs/architecture.md) and [planned work](TODO.md) for project details.

TFM is licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE).
See [third-party notices](THIRD_PARTY_NOTICES.md) and
[source attribution](docs/provenance.md) for dependency and adapted-code details.
