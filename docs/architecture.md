# Architecture

## Implemented local browser and foundation

M0 includes the standard-library CLI, quality and security tooling, Unix and
PowerShell installers, binary/archive verifiers and the nonpublishing
eight-target release rehearsal. [Acceptance](acceptance.md) records the completed
native checkpoints and the remaining production-release gates.

`src/main.rs` owns native CLI arguments, output and exit status. `src/lib.rs`
parses help/version, native startup locations and explicit session options.
Help has aligned short/long options and an interactive-help hint; version output
includes the executable name, package version, copyright and manifest licence.
Both use `colored_text`'s stdout policy. Closing an output pipe early exits
quietly; other stdout write failures produce a normal CLI error.
Interactive browsing needs terminal stdin and stdout. `--` permits native paths
that start with a hyphen. Help and version requests return 0. Invalid arguments
and startup failures report to stderr and return 2. A startup path must be
accessible to open its pane.

`cli_diagnostics` renders stderr errors with the `tfm:` prefix and exit code 2.
It normalises CRLF to LF, preserves blank/trailing lines and applies `ui::clean`
to each line, leaving the TUI sanitiser unchanged. Standalone carriage returns,
terminal escapes and unsafe Unicode controls remain escaped. Semantic styling
distinguishes headings, unambiguous absolute paths, numeric gutters and pointers.
Only the explanation immediately following a pointer receives summary styling;
an intervening gutter clears that state. Explicit quoted valid-option lists
receive an accent. The stderr colour policy, including `NO_COLOR`, remains owned
by `colored_text`; plain and coloured output retain the same diagnostic text.

The M1 browser retains two independent pane models, with configurable one/two-pane
startup, bounded divider adjustment and temporary active-pane maximisation.
Cursor, scroll, marks, filter and back/forward history are session-only;
preferences persist after explicit changes, with completed startup compatibility
checks saved immediately.

`app` owns pure transitions and request generations; `input` maps keyboard and
mouse to the same application actions. `ui` renders cached data through Ratatui,
using width-based geometry shared with hit testing. `colored_text` owns colour
capability/downgrade policy; a Labeldeck-derived adapter maps its public resolved
colours into semantic Ratatui styles. No backend calls occur in input or draw.

`fs` supplies no-follow local snapshots, platform metadata, refreshed ignore
rules and cancellable descendant totals. Exact PathBuf/OsString identities stay
separate from sanitized display text. Unix identity uses device/inode; Windows
uses native volume/file ID. The private Windows boundary has exactly two
approved function-scoped unsafe exceptions for read-only reparse-tag and
no-follow identity queries. Search handles use FindClose through RAII; File
handles use standard ownership. Neither adjusts privileges or changes files.
Unsupported reparse points remain visible and cannot be entered or recursed.

`workers` gives each pane two interchangeable slots and one replaceable
pending request for listings. Parent identity lookups, metadata and totals each
have their own slot and replaceable pending request. New listings cancel older
ones and can start in a free slot while a cancelled listing is still in a
kernel read. When Parent needs the exited entry's identity, a separate worker
looks it up without following links. The parent listing can open on `..`
while the lookup runs. A late match can restore the exited entry if the user
has left the selection alone.
Metadata is debounced and shared by sidebar/popup; generations reject stale
listing, selection and count results. Cancellation is cooperative: a running
kernel read cannot be forcibly interrupted, and no mutation is submitted.
Traversal has a 128-directory depth bound and bounded error diagnostics;
errors, cancellation and overflow never become complete totals.

On Linux and macOS, `watch` keeps one logical native subscription per local pane,
including hidden panes, with nonrecursive current-directory and immediate-parent targets.
Two bounded background owners register, retry and release native watchers;
callbacks coalesce invalidations and errors into pane-local atomic flags and
a bounded set of precise immediate-child metadata hints.
Changing the directory context replaces those flags, so old callbacks cannot
invalidate the new context. Registration completion requests a catch-up scan.

Precise known-child writes use the existing listing lane to inspect only affected
metadata, bracket physical and lexical directory identities, and preserve ignore
evidence. Missing/replaced children, namespace changes, ignore-policy inputs,
overflow and ambiguous events fall back to full enumeration. Targeted work never
postpones the unconditional full sweep. Unchanged snapshots preserve existing
rows and selection without reinstalling or requesting a listing redraw. Windows
retains its manual-refresh policy; ambiguous macOS events remain conservative.

The deterministic coordinator debounces changes for 200 ms, caps continuous
deferral at one second and spaces sustained scan starts by at least one second.
It retains late dirty state through an in-flight scan. Each pane also receives
an unconditional 30-second reconciliation on those platforms. Native errors request
one catch-up listing, then fallback intervals of 2, 4, 8, 16 and 30 seconds, capped
at 30 seconds. Repeated error hints do not request extra listings. Registration
retries use 1, 2, 4, 8, 16 and then 30 seconds; only 30 seconds of stable registration
resets that backoff and reports recovery with a catch-up listing. A successful
current-directory watch cannot compensate for a failed parent subscription:
TFM retains fallback to cover namespace replacement and rename.

A failed listing retains its unsafe state and retries after 1, 2, 4, 8, 16 and
then 30 seconds, capped at 30 seconds. These deadlines start when the coordinator
observes an idle failed listing; navigation and active listings take precedence.
Only an identity-verified successful listing clears the error. This bounds retry
work while allowing prompt recovery from a transient read failure. Degraded idle
changes may take 30 seconds to appear. Linux/macOS CPU cost has not been measured;
the historical large-directory CPU measurements concern Windows polling.

Windows uses intentional manual refresh. Its coordinator creates no native watch
owner and schedules no timed listing, reconciliation, retry or failure warning.
Both panes retain their last listing until deliberate refresh or navigation;
hidden panes do not stay automatically current. The `r` action refreshes the
active pane through the existing bounded workers.

All enumeration uses the existing six read-only lanes. Manual refresh and M2
completion use the same coalesced ordinary refresh intent; navigation retains
priority and its separate pending path/history state.

The Linux/macOS-only `notify` 8.2.0 has no event-kind configuration mask. TFM filters
access and access-time-only events in its adapter, along with unrelated parent
sibling paths. Its Linux backend still subscribes to open events. Notifications
describe possible changes; snapshots determine the displayed result.
Ordinary refresh requires the same physical directory identity, including
available creation evidence, and native namespace. Enumeration brackets that
evidence before accepting a snapshot. Missing or changed evidence retains the last
good view and blocks new mutation approvals. Explicit reopening establishes a new context. A missing
cursor chooses the nearest surviving row; marks require object continuity.
Metadata and count generations invalidate on changed snapshots and explicit
refresh. Recursive totals remain cached count snapshots, not continuously
updated descendant totals; explicit recount/refresh,
selection changes, replacement or errors invalidate them.

Linux/macOS watcher shutdown signals its owners without waiting for a potentially stalled
filesystem call on the UI thread. Normal owners release their watches on exit;
an owner stalled inside a kernel call releases them when that call returns.
Native notifications may miss changes on network or pseudo-filesystems. Periodic
enumeration supplies eventual reconciliation on Linux/macOS where enumeration
still works. Windows manual refresh avoids persistent watch handles and idle
enumeration, although deliberate listings still use transient handles and can
race external operations. Native directory watches blocked ancestor renames;
regular polling consumed substantial CPU in large directories. Buffered NTFS
records returned stale hard-link/open-writer metadata despite matching identities.
The original listing and independent M2 validation remain authoritative.
See [acceptance evidence](acceptance.md) for historical and current proof.
SSH panes use explicit refresh and refresh again after reconnecting.

`terminal` restores attempted raw/alternate-screen/mouse/paste/keyboard modes on
normal exit, I/O errors and unwind. Keyboard protocol pushes are capability
negotiated and paired with pops. Unix selects Crossterm's level-triggered
use-dev-tty input source: its default Mio path can lose a keyboard readiness
edge when resize is returned first. Native PTY/ConPTY tests exercise resize,
quit and error/unwind cleanup. `settings::Configuration` owns configuration
loading, defaults, validation and persistence policy. The browser requests a
synchronization at startup and after input; ordinary preference changes and
completed compatibility checks share the same owned, synced same-directory
stage. Missing configuration is scheduled for creation. Invalid or inaccessible
existing configuration fails startup without fallback. Write failures retain
effective settings and pending state, report the full path and diagnostic through
notification history once per continuing error, and attempt another save only
when configuration changes. Unrelated input does not retry failed writes.
Interactive startup also runs a SemVer-gated compound-extension check. The shared
modal first resolves replacement differences, then offers additive cleanup only
for entries already supplied by the chosen base. Each dialog has a safe Keep
default; only explicit choices change either list. Completion records the running
version in `compound_extensions_checked_version` and saves through the same
atomic store, including checks with no popup. An equal or newer marker skips
the check. Invalid markers produce a configuration error. The default suffixes
are `.tar.gz`, `.tar.xz`, `.tar.bz2`, `.tar.zst`, `.tar.lz`, `.tar.lzma` and
`.tar.Z`.
A replacement, including an empty list, overrides these defaults. Additions
extend the resulting list. Matching is case-sensitive, and duplicates keep
their first occurrence.
Configuration reads accept links to valid files; writes refuse linked destinations.
`session` owns a separate strict version-1
navigation schema: current native locations, relative-path base and layout.
Unix byte arrays
and Windows UTF-16 arrays preserve identity without Unicode coercion. Q saves
after teardown through the same owned atomic staging; normal quit never replaces
session bytes. Restore is opt-in and validates both paths without fallback.

Browsing workers are read-only. Local file operations use the separate planner
and executor below. Preference and session actions write TFM's own data.
Unavailable viewer, editor and zoxide actions give feedback in the UI.

### Implemented path navigation

The virtual `..` row uses a native parent cursor target outside `entries` and
`visible`. Listing row coordinates include it; selection counts, marks, metadata
and operation operands continue to use filesystem entries. Enter and double-click
reuse `App::parent`, including identity-aware exited-directory restoration.

Header geometry projects the existing native path elision onto lexical ancestor
slices. Display text never reconstructs a navigation target. A one-cell ellipsis
control opens the shared full-path shell; complete components wrap where possible,
and oversized components wrap on grapheme boundaries. Its pane/path-bound state
captures input and yields to operation approvals and the existing Ctrl+C exit flow.
The configurable `FullPath` action (Alt+l) opens the same picker for the active
pane regardless of truncation. Both routes select the current directory and use
the measured terminal area to reveal it. Immediate Enter normally closes without
a listing request. An explicit current-directory choice supersedes any pending
navigation. Successful directory changes close that pane's picker and child Help
before the next input event. Ctrl+l retains the reserved manual-path action.
The picker registers a `FullPath` context-Help topic and uses the shared title
Help control, prose renderer and input layer. Help closes before its parent;
shared resize handling retains a visible path selection when Help closes.
The same semantic `PathHover` foreground resolves through `colored_text` on both
surfaces. `path_hover` configures its colour; monochrome uses bold. No persistent
row, new navigation engine, dependency or clipboard behavior is introduced.

Both panes use the same cyan breadcrumb foreground. `InactivePaneBorder` gives
the inactive border a neutral grey foreground, configurable with
`inactive_pane_border`; the active border retains `Header` cyan and bold.
Monochrome keeps the inactive border plain and the active border bold. Border
styling leaves pane contents and path hover unchanged.

### Implemented pattern selection

`app::PatternSelection` captures the active pane's visible selectable native
names and identities, including directories. Its shared modal edits wildcard
or regex expressions independently of the fuzzy listing filter. Matching uses
native filename bytes rather than display text. Rendering caches preview counts;
Apply independently revalidates the captured directory and complete visible
identity set before changing any marks. Mark and Unmark affect matching visible
entries and preserve excluded marks. Replace clears all marks in the active
pane, including hidden and filtered-out marks, then marks visible matches. Zero
matches leaves that pane with no marks. The other pane keeps its marks. The
Replace preview reports the total marks it will clear.

The extension-selection actions (`Alt+e` and `Alt+Shift+e`) use
`Pane::mark_extension` to replace all active-pane marks with matching visible
files. They validate the highlighted file's extension before clearing marks;
a missing or unusable extension leaves all marks unchanged. Both actions leave
the other pane's marks untouched.

An edit exceeding 4,096 bytes is rejected atomically and blocks all Apply routes
until deliberate correction or cancellation. Rendering, focus, mouse targets and
keyboard eligibility share measured modal geometry. Input stays within the active
form; a higher-priority operation/conflict transition consumes its triggering
event, and Ctrl+C retains Quit. Marked rows retain `[*]` independently of cursor
and focus styling.

### Git-ignore rules

Local and SSH listings share one case-sensitive matcher. It applies inherited
and nested `.gitignore` rules, repository excludes and global excludes without
running Git. It reads `core.excludesFile` from directly discovered configuration
files. Git `include`, `includeIf` and `core.ignoreCase` are outside this
implementation. Remote global excludes use the initial SFTP directory as home.
In Dim or Hide mode, a background SFTP request retrieves and caches rules for
the connection. Refresh reloads the rules. Entries with unknown ignore status
stay visible.

## SSH configuration, trust and sessions

TFM uses registry russh with ring and RSA/SHA-2, and russh-sftp with raw strings
for byte-exact remote paths. The embedded client needs no system SSH or SFTP
executable. It refuses legacy RSA/SHA-1 and unsupported certificate-based
host trust.

A literal `user@host[:port]` connects directly. An alias resolves through user
and system OpenSSH configuration, including matching `Include` files. TFM
honours `HostKeyAlias`, `UserKnownHostsFile` and `GlobalKnownHostsFile`.
`ProxyJump` accepts up to eight hops in order as aliases or `[user@]host[:port]`.
Each hop verifies trust and authenticates independently. TFM supports `Match all`
and unconditional `Match final` rules. On Linux it reads the vendor configuration
under `/usr/etc/ssh` when `/etc/ssh/ssh_config` is absent. Enabled configuration
must use settings TFM can apply or safely treat as inactive. Executable
`ProxyCommand`, port forwarding, GSSAPI key exchange and automatic credential
management through `AddKeysToAgent` or `UseKeychain` are refused when enabled.
`IPQoS` controls packet marking and does not affect TFM's connection policy.

On Unix, TFM checks the owner and permissions of each SSH configuration file
it opens, including `Include` targets. It always rejects world-writable files
and rejects group-writable files by default. Set
`ssh.allow_group_writable_config = true` in TFM's `config.toml` to allow group
writes to user configuration and its includes. TFM always rejects group writes
to system configuration and its includes.
On Windows, TFM checks the opened file's ACL.
See the [security policy](../SECURITY.md#ssh-configuration-on-unix).

Explicit transport algorithm lists retain the configured order within TFM's
approved set. An empty intersection is an error. `PubkeyAcceptedAlgorithms`
restricts offered user keys and RSA signature algorithms. `RequiredRSASize`
constrains both server and user RSA keys before trust or authentication. CA
signature and GSSAPI algorithm lists are inactive when those mechanisms are
unavailable. Windows uses the local OpenSSH agent pipe by default and accepts
an explicit local named pipe in `SSH_AUTH_SOCK`.

The host picker probes Include paths whose tokens depend on the destination.
It lists a candidate only if resolving that candidate reaches its declaration.
The picker skips malformed or insecure files found during this probe and
reports a warning. Resolving an alias still rejects errors in any Include
file reached by that alias.
An alias that cannot be inferred from a literal `Host` entry within the bounded
Include scan can still be entered directly. Candidate discovery works within
individual path components, so a token whose value introduces directory
separators may require entering the alias directly.

Host verification reads up to 16 MiB across the configured known-hosts files.
That fits over 100,000 typical Ed25519 entries. Identity files have a 256 KiB
limit per file. TFM reads only regular files and stops waiting for these
reads after 30 seconds. If a filesystem call stalls, it holds one of four
file-worker slots until the operating system returns it.
OpenSSH resolution, alias discovery and duplication, and private-key discovery
share that worker and deadline. A worker reads files synchronously within its
own slot. It releases the slot before authentication or other SSH work can
request another one.

Automatic authentication respects `PreferredAuthentications` and
`KbdInteractiveAuthentication` and tries eligible agent identities before
loading key files. For literal endpoints, it can discover `id_rsa`, `id_ecdsa`
and `id_ed25519` under `~/.ssh`. With `IdentitiesOnly yes`, agent identities must
match configured identity files. `Ciphers`, `KexAlgorithms` and `MACs` support
replacement lists and the `+`, `-` and `^` modifiers within TFM's supported
algorithm sets. The picker retains the 24 most recently used connections.
`ssh-hosts.toml` holds saved definitions beside the preferences, including
authentication choices and key paths. TFM never persists passwords, passphrases
or MFA answers.

The pool rechecks live connections against the effective route, settings,
credentials and host trust. Panes share compatible transports and keep their
own directories and requests. A transport closes when its final owner releases
it. SFTP requests use short-lived channels. Channel admission gives browsing
priority and adapts to the server's limit. Recovery revalidates trust for the
destination and each jump host and requests fresh secrets when needed. A
directory that no longer exists stays stale until a readable listing succeeds.

After the first listing, bounded read-only probes check SFTP and remote tools.
Executable discovery searches remote `PATH`, `$HOME/.local/bin` and
`${CARGO_HOME:-$HOME/.cargo}/bin` without sourcing shell startup files.
Discovery distinguishes inconclusive checks and advertised extensions from
verified functionality and path-specific permission. Browsing remains usable
on SFTP-only servers and with one session slot.

Remote metadata reports available fields, including numeric ownership, link
targets and canonical paths. The capability probe verifies remote zoxide
availability; M5 owns ranked loading and navigation. Remote recursive totals
belong to M6 and remain required for v1.

SFTP publication moves a verified sibling stage into place. TFM prefers
advertised hardlink for a new name and POSIX rename for an approved replacement.
If the extension is absent or definitively unsupported, TFM checks the
destination with LSTAT immediately before standard rename. An existing name
requires a conflict decision. Replace requires fresh evidence matching the
approved destination. An inconclusive check stops publication. An uncertain
mutation keeps recovery evidence and blocks fallback and source removal.

When a later operand reaches an output already published by the same SFTP
job, choose Keep both, Skip or Cancel. This applies to case aliases even
after an earlier Replace or Newer decision with Apply to all. Jobs retain
the chosen destination and publication evidence, including a directory
created before a child transfer failed.

TFM checks directory spellings when existing case variants could refer to
the same entry. Two distinct directory entries remain eligible for normal
conflict review, including distinct hardlink names. A same-entry case rename
uses the server's POSIX rename when supported. TFM refuses it on Win32
OpenSSH because some deployments can lose the original entry.

When Win32 OpenSSH reports a regular read handle with mode `0666`, TFM
compares the type, size, modification time and available ownership against
the named entry. Named-path checks still compare the reported permissions.

A server can overwrite a file created between LSTAT and rename. OpenSSH uses a
similar stat-and-rename fallback when server-side hardlink is unavailable.
SFTPGo issue #2068 documents overwrite on standard rename. This window applies
to the SFTP fallback. Native local operations keep their no-clobber guarantees.
Local ↔ SSH copy and move use this publication contract through F5 and F6. Each
job retains its approved authenticated connection while queued and running. [OpenSSH rename](https://sources.debian.org/src/openssh/1:10.0p1-7~bpo12%2B1/sftp-server.c/#L3411)
· [SFTPGo #2068](https://github.com/drakkan/sftpgo/issues/2068)

The [M0 dependency handover](m0-dependency-feasibility.md) records earlier
experiments.

### Native SFTP download access policy

TFM leaves access control to the filesystem that holds the file. Source mode
and ownership describe access on the SSH server and remain part of source
revalidation. On Linux, macOS and Windows, new native files and directories
use the destination's normal creation permissions, including umask and
inherited ACLs where supported.

TFM creates an empty regular file in the destination parent to acquire that
access policy, then moves it into owned staging before streaming. Publication
keeps those permissions and supported file timestamps. A replacement file
uses the same creation policy, and a directory merge keeps the existing
directory's permissions. New directories on SSH destinations start private
and receive their supported final modes after their children finish.

For transfers, TFM validates names using the destination's pathname rules.
Win32 OpenSSH uses Windows filename rules and accepts the server's
slash-prefixed drive paths. Unix SFTP destinations retain legal raw names.
If a name is incompatible, edit the suggested destination name, skip the
entry or cancel the job. TFM keeps the original source name and reviews
conflicts at the chosen destination.

## Local operations and future application contracts

### Implemented M2 operation engine

`operations::Plan` captures native operands from the visible working set at
submission. It rejects pending listings, unresolved ignore-hidden scope and
changed marked objects. The shared coordinator acquires source-read and
destructive subtree/object claims together, with two active jobs by default.
Workers revalidate the captured objects; they do not consult later pane state.

The local transfer executor recursively merges directories and stages regular
files or links in private destination-local directories. It verifies byte counts,
size, applicable metadata and optional SHA-256 before commit. Conflict decisions
default to Skip; apply-to-all stays within one job and type pair. Keep both uses
native no-clobber commit. Unsupported atomic type replacements require Keep both
or Skip. Partial moves retain skipped children and their parent directories.

Rename and no-clobber stage/Trash commits use Linux `renameat2(RENAME_NOREPLACE)`,
macOS `renamex_np(RENAME_EXCL)` or Windows `MoveFileExW` with zero flags.
An unavailable native primitive refuses the operation; there is no
hard-link/unlink or cross-volume copy/delete fallback.

Regular-file transfers coalesce zero sectors into destination holes while
verifying logical bytes and optional SHA-256. Windows marks only the held owned
stage sparse when the source has the sparse attribute. Allocation validation
refuses substantial expansion of a sparse source before commit. NTFS-compressed
files transfer as logical bytes and inherit the destination filesystem's
compression behaviour. Destination access and modification times come from held
source metadata captured before content reads; timestamps are applied after
checksum reads. Metadata/allocation failures preserve the source.

New Unix transfer directories request mode `0700` at creation, before receiving children.
Only a newly created, fully populated directory receives the source's final
permissions, after fresh source-parent and object checks. Unix final modes come
from the frozen source snapshot. Cancellation and incomplete children retain private ancestors.
Merges preserve existing directory permissions, including permissive parents;
they do not promise to make those parents private. A retry treats directories
retained from an earlier attempt as existing merge targets and preserves their
private mode. Directory finalisation uses the existing no-follow attribute
descriptor. Incomplete parents retain source/destination/parent evidence and
completed child records. Validated retained sources produce partial outcomes;
uncertain identities stay unknown and quarantined. A retry carries directory
evidence into worker-side validation before any new mutation; retaining evidence
alone does not authorize retry. Reconciliation rechecks ownership without
repeating source removal.

Linux permission edits pin the selected object with `O_PATH | O_NOFOLLOW` and
change its mode through the held descriptor's `/proc/self/fd` reference. They
require accessible procfs, but no content-read permission. Parent/namespace and
selected-object checks precede chmod; a replacement name cannot retarget the
held descriptor. Windows retains its native attribute handle. macOS keeps its
no-follow read handle and rejects unreadable objects, as the maintainer approved
on 23 October 2026. Native tests showed that `O_EVTONLY` could not remove the
read requirement. A pathname fallback would weaken the selected-inode guarantee
and is not permitted. Native regressions check unchanged modes/identity on
rejection and descriptor safety for readable macOS objects.

Workers check parent identity and namespace around reads, commit and source
removal. A move removes each source only after destination commit and fresh
source/destination checks. Cancellation waits for owned cleanup; uncertain
cleanup or removal retains recovery evidence and reports OutcomeUnknown.
These checks do not isolate files from external writers or detect every
same-size/time change. Checksums describe the verified read, not an atomic
source snapshot. Crash durability remains filesystem-dependent.

The browser submits pure operation intents to a bounded coordinator, with at
most two mutation threads. Progress is coalesced; conflicts and terminal records
remain reliable. The terminal restores before queue teardown waits on writers.
Destructive previews run on workers and need separate confirmation. Jobs retain
skipped, failed, partial, cancelled, unknown and critical outcomes separately.
An all-skipped or empty result does not count as completed work. Retry and
reconciliation controls share guards with the browser bridge and queue;
reconciliation requires an unknown entry with retained ownership evidence.
On the merged baseline, unknown outcomes quarantine claims and block retry or
exit. Q freezes the navigation snapshot before waiting for acknowledgement. A new
exit request abandons the earlier waiting intent.
While an exit waits, visible conflict and Jobs controls remain usable; ordinary
pane actions, retries and reconciliation stay blocked, including under
diagnostics. Esc cancels a visible conflict, closes Jobs, or abandons a pending
exit when neither surface is active. Abandoning exit discards its frozen session
snapshot. Diagnostics hides conflicts without taking their input; Esc there
abandons the pending exit. Keyboard and rendered mouse controls share these
rules. A conflict reply alone does not acknowledge worker completion.
Reconciliation runs under the original quarantined claims. It checks retained
identities and cleans only proven owned staging; missing evidence keeps the job
unknown. It never repeats source removal.

An observed native permanent deletion during Trash remains a critical incident,
with its record and claims intact. After all mutation workers acknowledge
completion or cancellation, a separate exit dialog accepts manually typed
`ACKNOWLEDGE` followed by F10. Enter/Esc stay in the manager; paste and key
release/repeat events cannot confirm. An ordinary unknown outcome blocks this
path, including when it accompanies an incident. Acknowledgement does not
reconcile an incident, retry a mutation or write a recovery file. Terminal
restoration precedes navigation-session persistence. Job diagnostics remain
session-local.

`ui::modal` supplies the shared measured shell for operation dialogs and floating
metadata. Content rows wrap prose and fields, while structured file/result rows
truncate filenames and right-align indivisible sizes. Lexical common parents
reduce repeated source paths without changing native operands. Standard action
groups return typed intents with safe defaults; M2 controllers retain approval,
preview, conflict and incident authorization. The docked metadata sidebar keeps
its own layout and shares its existing fields and cache with the popup.

File confirmations show selected roots, with type indicators and directory
suffixes. Recursive Trash/Delete totals describe the completed worker preview;
they do not expand the visible root list. Context and editable fields stay above
the list, while errors, the permanent-delete warning and actions stay below it.
PgUp/PgDown and wheel input over the list scroll its measured viewport. Short
dialogs shrink to content; long lists normally use at most 75% of terminal
height. Small terminals may exceed that height target to retain fixed controls.
The shared shell centres its bounded height in the original usable terminal
area. Scroll cues occupy a measured interior gap; a muted context divider
collapses before it can remove the last operand row. Trash/Delete controls
remain visible while previews run, but stay disabled until a completed preview,
the required context/warnings and at least one readable operand row are visible.
Mouse hit-testing and the submit guard use that same measured eligibility.
Standard preview errors have a reserved layout budget to keep the controls
stable through counting, success and failure. Unused space collapses before
operand rows disappear; longer errors may need more room.
Enlarge the terminal or cancel when approval is disabled.
Editable dialog values use the input colour, distinct from labels and
read-only values. Long values scroll horizontally without changing the input.
Create directory and Create empty file share the same form, field editor,
measured geometry and controls. Both disable Create for empty or invalid names;
the read-only parent path uses the ordinary value colour. Shared `name_valid()` and
`name_error()` methods supply form eligibility and submit feedback while retaining
distinct directory and native file-name rules. Windows file-name feedback
identifies reserved device names, prohibited characters and trailing dots/spaces
before generic path checks, including drive-like input such as `a:b`.

CreateFile uses the existing operation plan, directory guard, coordinator and
Jobs results, with native exclusive creation preserving collisions. The plan
captures the dialog's originating pane and retains it through Jobs retries;
registration does not redirect focus to whichever pane is active. A per-pane
cursor intent waits for success and a subsequent listing. Ordinary refresh
failures retain it, and completion during an older scan schedules a deferred
refresh. Navigation or newer cursor/selection changes discard the intent;
listing visibility rules still apply. The footer retains its existing layout
with compact `F7 Dir` and `Alt+N File` labels; `Alt+Enter Info` remains visible
and clickable at 80 columns.

Copy and Move align **From** and **To**. The fixed SSH endpoint in **To**
uses the same colour as the read-only **From** path. It stays outside the
directory editor and its horizontal scroll area. Transfer and retry dialogs
keep the route and verification level visible above the file list. Help and
the README explain client traffic and checksum rereads. The F2 button
shows the next SHA-256 toggle action.
Detailed floating metadata retains the same available native sizes as the
sidebar; a compact directory row's em dash denotes an uncomputed payload size.

Operation forms and transfer retries start at 68 columns where possible.
Content can widen them to 75% of the terminal width. Narrow terminals can
use more than that fraction to keep fields and actions usable. The renderer
and input controller share exact button, field and job-row rectangles. Jobs use
a bounded selection viewport and a separate details scroll position; completed
execution duration freezes at acknowledgement. Display sanitization preserves
the model's native paths. Detail offsets use full-size row indices and rendering
passes only visible rows to the terminal widget. Geometry and rendering reuse
the same wrapped layout for each draw. Non-Press events stay inside active
operation surfaces, including paging while safe exit waits. Non-Unicode Rename
shows escaped native text and requires an explicit replacement edit; display
text never substitutes for the selected operand. Operation outcomes use the
shared status and notification owner described below. Toast expiry and dismissal
leave Jobs evidence and session history intact; unresolved incidents retain
their independent warning and safe-exit controls.

Future milestones preserve native local byte/UTF-16 path identities separately
from display text. Remote POSIX paths remain exact bytes on every client OS;
Windows native paths are not remote identifiers. Stable entry/job identities,
generation-tagged asynchronous results and bounded queues prevent stale results
from authorizing mutations. Navigation sessions remain distinct from named
view profiles: profiles contain only display/sort/visibility policies, while
sessions contain local locations, the captured relative-path base and layout.
Full navigation history persistence
remains outside the implemented contract. Future preference/bookmark/history
writes must remain lazy and atomic.

Mutations use owned staging and three layers: exact identity where guaranteed,
fresh best-effort revalidation at every boundary, and explicit residual race
limits. Check-then-rename/remove is not an atomic conditional operation.
Detectable change, uncertainty or an ambiguous sent request blocks destructive
finalization and source removal. Cancellation after send preserves unknown
outcomes for reconciliation; retries never invent safe completion.

Linux Trash uses a checked same-filesystem rename into home Trash or Freedesktop
per-volume storage. Per-volume discovery resolves the physical source parent,
refuses ambiguous stacks and source-ancestor/subtree bind topology, and validates
sticky shared or private
user storage before reserving matching payload/metadata names. It never follows
the selected final link or uses cross-device copy/delete. Native Trash results
retain platform-specific recovery references. One top-level acknowledgement does
not fabricate descendant operations: recursive inventory is labelled as validated
before the move. Unknown results retain locks; a native permanent-deletion report
during F8 is a critical safety incident. Permanent deletion needs separate explicit
confirmation.

Stage construction cleans only a newly owned, revalidated empty directory on
ordinary failure. Foreign content or uncertain ownership preserves the artifact
and reports uncertainty. Crash recovery has no durable ownership catalogue or
startup sweep; the pre-v1 reliability item in [TODO](../TODO.md#pre-v1-reliability)
defines that remaining contract.

macOS calls Foundation's native Trash method with lossless filesystem URLs and
keeps successful recycling separate from its optional resulting URL. Windows
uses a dedicated STA, one frozen Shell item and a non-agile progress sink. It
requests recycling/undo, checks per-item acknowledgements and abort state, and
extracts an opaque recovery reference while the returned Shell item is live.
Optional metadata failure does not erase a recycle acknowledgement. No auto-Yes
flag authorizes permanent deletion; unexpected native Shell behaviour remains a
residual risk. A successful delete callback with no recycled item is a critical
incident, never Trash success. Native recoverability tests use owned fixtures and
supported Shell moves; Linux cross-builds do not establish this native proof.

The maintainer accepted the M4 transfer architecture and its remediation at
`c80066189aeeb1ba32b9c2b54a7f8951226ec820`. [M4 acceptance and remaining gates](acceptance.md#architectural-remediation-accepted)

The shared operation queue runs local, local ↔ SSH, same-endpoint SSH and
explicit SSH relay transfers. Its active limit comes from configuration and defaults to two.
SSH channel admission remains independent. Streamed file payloads pass
through bounded buffers into an exclusive stage. Recursive copies merge directories. Moves recheck each
committed destination and its source before removal. Incomplete branches
retain the source directory. Retry skips committed entries and requires the
original verified endpoint and authentication identity.

The SFTP worker walks directory transfers with a stack of frames. Each frame
holds its child iterator, destination, completion status and pending metadata
finalisation. The worker resolves one child at a time, then finalises and
removes each directory after its children complete. The 128-directory bound
applies without nesting worker futures. Conflict review, retained retry
destinations and cancellation use the same walk.

The approved endpoint context selects the source or relay destination session
for both the worker and payload adapter. A regular download opens one scoped
SFTP exchange for source checks and bytes. Production and payload tests share
stage reservation, verification, publication and cleanup. The worker transport
seam still supplies deterministic traversal faults, while the payload seam
tests request and stage failures. Neither selects another endpoint.

At SFTP writer close, match the open handle and the staged path on file
type, exact size, modification time and UID/GID. Win32 OpenSSH reports
permission bits through different APIs for the handle and path. Check
requested metadata against the closed path and retain that snapshot for
strict revalidation, including mode, before publication or cleanup.

Same-endpoint operations bind the source and destination to one authenticated
SSH connection. Eligible moves use a validated server-side rename on the same
filesystem. Regular-file copies use the SFTP `copy-data` extension when the
server supports the required semantics. The worker copies into an owned
destination-side stage and uses the existing verification, conflict and
publication rules. A server-side move still checks source, ancestry and
destination evidence and records an uncertain rename reply for recovery.

When TFM can offer client streaming, the approval identifies the route before
the job starts. Shift cannot skip that approval. The plan retains the route,
destination and verification options. A material route or destination change
requires a fresh approval. TFM discloses when the route cannot provide
requested SHA-256 verification and preserves the approved verification
level. A rejected or uncertain request cannot authorise a route change.
Client streaming uses the connection's channel admission. The same-endpoint
route must work within a single SFTP slot.

Relay holds an independent job lease for each authenticated endpoint. For a
regular file, the worker acquires one SFTP channel slot on each connection in
stable session order. It observes cancellation and retirement of either
transport during acquisition. Healthy contention for the first local slot can
wait without a fixed deadline, and the SSH OPEN has its own deadline. The
second acquisition is bounded while the first slot is held. If it fails, the
worker releases the first channel. Cleanup retains uncertain slots while it
waits for the peer to resolve a late OPEN or confirm channel release, or for
the transport to retire.

The worker fills a source window of up to four read ranges, then submits a
destination window of up to four writes. Each chunk is capped at 64 KiB and
fits both servers' request limits. The worker drains the write replies before
opening the next read window. It credits only acknowledged write bytes to
transfer progress.

The worker claims a private stage in the destination namespace and records
the destination server's mutation replies. Before publication, it checks the
source and closed stage and verifies the transferred length and supported
metadata. With SHA-256 enabled, it rereads the source and stage independently
through the client. Both staging exchanges enter channel teardown before
publication. The worker uses the destination session's admission guards to
publish and recheck the named destination. For a move, it verifies the
committed destination and source again before removing the source.

The destination mutation owner drains submitted replies within the existing
deadlines. The worker preserves acknowledged progress and publication
evidence through cancellation and source-channel teardown. Unresolved
mutations retain their receipts and affected path claims for reconciliation.
The worker keeps the source when it cannot establish safe removal.

Standalone SSH mutations use the same queue, claims, lease and recovery
records. An approved deletion preview captures the exact subtree without
following links. The worker rechecks the subtree before deleting children
before parents. It records each acknowledgement and stops on uncertainty.

For remote permissions, the worker prefers an advertised no-follow operation
or a validated regular-file handle. It can use standard SETSTAT for files and
directories after fresh type, target and ancestor checks, including when it
cannot open an unreadable file. Link permissions require no-follow support.
Another client can still change the remote pathname between the final check
and a pathname mutation. SFTP v3 offers no atomic conditional SETSTAT.

Remote Trash uses bounded, read-only Linux discovery and cross-checks the
account and mount evidence over SFTP. TFM uses `$HOME/.local/share` when
`XDG_DATA_HOME` is unset or empty on the server. A relative value makes
Trash unavailable. Same-filesystem home Trash takes priority. A qualified
per-volume store uses a volume-relative restore path.
TFM claims the source, payload, metadata and any missing setup directories
through the existing queue. Servers that restrict discovery or expose
different exec and SFTP filesystem views can still use ordinary SFTP.

TFM exclusively reserves and verifies the matching `.trashinfo` before
renaming the selected entry into `files/`. The metadata encodes the exact
original path bytes and records the deletion time using the server's
UTC offset observed during qualification.
Rename preserves link identity. As with other SFTP pathname mutations,
another client can still race the final checks.
Jobs retains the original path, recovery paths and acknowledged phase when
a reply is lost. The permanent-deletion offer comes from an unavailable
qualification result before Trash starts.

TFM resolves the SFTP SYMLINK operand order before it sends a mutation. A
recognised value from the `symlink-order@rjk.greenend.org.uk` extension takes
precedence. Next comes `SFTPSymlinkOrder link-first` or
`SFTPSymlinkOrder target-first` from the selected OpenSSH `Host` stanza.
For a config shared with system OpenSSH, put `IgnoreUnknown SFTPSymlinkOrder`
before the first use of that directive. Otherwise TFM uses the authenticated
destination's SSH identification. OpenSSH, OpenSSH for Windows, Paramiko and
ProFTPD's mod_sftp select target-first. AsyncSSH selects link-first. TFM refuses
the entry if it cannot resolve the order. An SSH banner can identify the SSH
transport even when a different implementation handles its SFTP subsystem.

TFM reads the source link target without resolving it. Unix sends the raw
target bytes. Windows sends a lossless UTF-8 encoding of the native target
or refuses the entry. Relative, absolute, and dangling targets keep their spelling.
An incorrect override can create a link at the target path. TFM sends no
reversed request after rejection or an uncertain reply.

Reuse the upload ancestry, destination and staging guards. Reserve a private
sibling, check that it is absent, then create the link there. Verify its type
and exact target with LSTAT and READLINK. Publish the link itself by rename.
A new name requires a fresh destination LSTAT, and an explicitly approved
replacement uses the supported rename semantics. Clean up only with current
ownership evidence. An uncertain mutation retains exact paths, recovery
evidence and claims. Recheck the published link and source before a move
removes the source. File SHA-256 verification and file metadata preservation
are unavailable for link uploads. SFTP checks and publication remain separate
operations, so the existing check-to-mutation race limits apply. Native
publication keeps its no-clobber guarantees.

Safe exit waits for local writers and drains outstanding remote mutations
within a bounded interval. TFM attempts read-only reconciliation under the
original claims. If uncertainty remains, explicitly confirmed exit saves a
private report of the known outcomes and affected paths. The existing
critical-incident acknowledgement remains in force.

Viewer, search and comparison must remain bounded and cancellable. Incomplete
or failed scans never prove equality or authorize deletion. Optional
capabilities expose unavailable reasons without preventing unrelated browsing.

Jobs uses a responsive viewport derived from terminal size, with fixed history,
safety and action regions. Job selection, action eligibility and Summary/Evidence
changes leave those rectangles fixed. Summary projects the frozen plan and
record into top-level rows, one meaningful lexical source root and an applicable
destination. It shares component-aware path elision with pane titles. Evidence
retains per-entry outcomes, full source paths, unique native receipt targets and
recovery metadata; display labels never become operation operands. Switching
jobs or detail mode resets detail scroll. Each new Jobs opening starts in Summary.

The browser requests animation redraws every 150 ms while a destructive preview
is visible and pending. Monotonic elapsed time selects one of four ASCII frames;
readiness, worker generations and destructive confirmation remain independent.
Hidden, ready, failed and cancelled previews request no animation redraws.

Jobs centres Evidence/Summary and Close in a stable primary action row. A second
reserved band centres only eligible contextual controls, using the shared action
packing and hit rectangles. At constrained sizes, those controls become
informational shortcuts in the existing footer. Whole shortcut labels pack into
at most the available two footer rows; an ellipsis marks omitted hints. Warnings
retain their first row, including unknown-outcome retry/exit restrictions. The
renderer creates no hit targets for shortcut hints or unused action-band space.

Conflict dialogs present cached Incoming/Existing snapshots as side-by-side
columns or stacked fields. One meaningful lexical root replaces repeated
absolute paths. Comparison paths reuse component-aware title elision and share
a grapheme-safe endpoint fallback for oversized final components; pane/Jobs
formatting retains its existing policy. Semantic key/value rows create no input
targets. UTC display omits fractional seconds, while newer direction compares
the full frozen SystemTime values under the recorded availability contract.

Replace/Newer controls remain visible but disabled when their existing guards
reject them. Arrow navigation skips those choices; keyboard and mouse decisions
still pass the existing input checks. Skip starts selected for each prompt.
Apply-to-All uses a neutral, fixed-size On/Off control. The modifier wraps the
actual submitted choice and retains current-job/type-pair scope. Replace and
Newer require the measured filename/root and comparison rows to fit; both input
routing and mouse eligibility enforce this guard. Skip and Cancel remain safe
responses when comparison context is hidden. A new visible conflict resets detail scrolling; clipped conflict
footers prioritise safety warnings. The filesystem engine and native identities
remain unchanged.

Copy/Move workers retain execution-time overlap and native-identity checks.
Refusals distinguish the same output item, a source folder containing its
output, and aliases of the same native item. Renamed outputs and Keep both keep
their existing eligibility; the planner does not pre-reject an entire batch.
Notifications show a recorded primary reason, prioritising uncertain outcomes,
with the existing lifecycle-derived counts. Jobs Summary groups exact recorded
(outcome, reason) pairs once with an affected count, before the operand rows.
It preserves distinct causes and uncertainty restrictions. Evidence retains each
full individual reason, native source/target spelling, receipts and recovery
records. Mixed/special-object selection summaries use neutral entry counts;
recursive preview accounting and lifecycle-derived job counts are unchanged.

## Categorised Help

Help groups the effective action keymap into one document. One metadata table
owns each action's description, section and display priority; row order puts
common commands before specialised and unavailable commands. That definition
generates an exhaustive Action match, so missing metadata fails compilation.
Effective bindings still come from the live keymap, independently of the Action enum order. Measured wrapped rows
supply section/action anchors, scrolling bounds and landing highlights. The
shared modal shell contains the temporary fuzzy jump picker; it keeps the main
document and its scroll position. Search ranks title/action matches before keys
and bounded word abbreviations, retaining document order for ties. Fuzzy matches
start at a word boundary and keep at least half the spanned letters; separate
fields cannot combine scattered letters into a result. Phrase words may appear
in either order within a description. Input routing consumes
picker events before browser and operation handlers.

The shared modal shell measures a safe title-border close control and an optional
Help control, displayed as `[?]─[×]`. A close click enters the owning layer
through its existing Esc route, including preview cleanup and safe exit. Controls
that cannot fit beside the full title stay hidden without resizing the shell.
View Options, View Profiles and Save Profile also use the shared measured shell.
Their menu rows and title controls use its body and header rectangles for input;
Save Profile keeps literal question marks in the name field and cancels back to
the profile list.
The default ? and F1 bindings open the same Help: the main document from the
file manager and contextual Help in applicable dialogs. Printable characters
remain literal in text fields; F1 supplies Help there and in narrow shells. Context Help stores
only its topic and scroll; the parent retains its fields, focus, selection and
geometry. Its read-only input layer consumes events before the parent, while
the existing exact Ctrl+c safe-exit route remains available. Fixed dialog keys
use lowercase labels for case-insensitive controls; uppercase-only destructive
confirmation keeps its existing restrictions.

Effective shortcut hints share the same preferred-alias lookup as the footer.
Metadata count/cancel/refresh hints, its measured Close action and Jobs detail
routes follow configured bindings. Shared modal actions own their display labels
so runtime key text uses the same measurement and hit regions as fixed controls.

Help section headings use the dedicated SectionHeader role: light cyan
(`#89dceb`) resolved for the terminal, bold, and underlined in monochrome.
Create dialogs present the parent as a Label/Value row. Informational progress, search feedback and reasons
for unavailable actions use readable text roles; disabled controls retain the
Disabled role. Other theme roles and operation eligibility remain unchanged.

The jump picker gives sections one selectable row and commands a title with a
separate shortcut/category line. Its plain query field and separator sit outside
result hit regions. Measured result heights keep the selected entry in view.
Context Help carries literal shortcut fragments through Help-local word wrapping
and semantic Key styling. Long tokens fall back to existing grapheme-safe cell
wrapping; metadata and other shared text renderers keep their existing rules.

## Responsive status and session notifications

PM3-05 is complete and merged through [PR #10](https://github.com/seapagan/terminal-file-manager/pull/10)
at `1ece1a1`, with final feature head `b924083`. The [acceptance record](acceptance.md#pm3-05-accepted-and-merged--6-november-2026)
records completed independent reviews, maintainer acceptance and feature/merge
verification. [PR #11](https://github.com/seapagan/terminal-file-manager/pull/11),
merged as `41a913e`, subsequently narrowed notification delivery to noteworthy
events. PM3-06 path navigation is complete through
[PR #13](https://github.com/seapagan/terminal-file-manager/pull/13), merged as
`56bf891`; its [acceptance record](acceptance.md#pm3-06-accepted-and-merged--8-november-2026)
records the final feature-head verification. PM3-07 OS path-text copying is complete
through [PR #14](https://github.com/seapagan/terminal-file-manager/pull/14), merged
as `7e55683`; its [acceptance record](acceptance.md#pm3-07-accepted-and-merged--12-november-2026)
separates feature-head and merge-head proof.
The internal file-operation clipboard is deferred indefinitely; snapshot testing
remains deferred.

The application owns notification events independently of filesystem jobs.
Toasts reference those events in chronological order, with newer groups nearest
the configured terminal corner. Complete cards and spacing use at most 80% of
terminal height. Before drawing, the runtime retires displaced presentations and
presentations that cannot fit a tiny terminal; they cannot return after dismissal
or resize. Rendering only reads state. Expiry and dismissal retain session history. Operation notifications
link to Jobs records for full evidence and recovery actions. Application events,
including safety-related rejected requests and filesystem-watch warnings,
create no filesystem jobs. Routine input feedback, pattern marking and profile
changes use existing status or inline form fields without recording an event.
Pre-submission name/path validation and disabled controls stay contextual;
changed operation scope, failed previews and queue rejections remain retained
notifications. Empty and NUL-containing destinations receive distinct inline
messages; editing a form clears its stale validation error. Pending destructive
previews request waiting, while failed previews require cancellation and reopening.
Neither route enables confirmation early. Save-profile name errors remain in
that dialog, and marking feedback reports the resulting visible selection count.
Concise toast titles/messages remain separate from
retained diagnostic text. Within two seconds, matching failures on the same
native operation targets share a toast across Job IDs, with occurrence counts;
each Job keeps its own history link and evidence. Repeats extend the same group
when each arrives within two seconds of its predecessor. Indexed event lookup
and stored group counts avoid scanning session history during publication or
toast rendering. History remains unlimited for the session. A newer result for a job
replaces its pending toast while history keeps its earlier result notification.

The status composer orders structured current-context, selection, Jobs and
history segments by priority, with shared render/hit-test geometry. It uses one
row by default and at most two for critical information; short terminals and
open modals preserve their content space. Critical incidents and unresolved
outcomes remain independent of notification expiry. Notification history uses
the existing measured modal shell for a compact selectable list. The detail
toggle retains full diagnostics; Enter opens the selected Job's evidence. Esc
returns to the underlying surface. Incoming events update the open viewer and
follow the newest selection without disturbing an older selection or its detail
scroll. Opening history clears pending toasts; events received there remain in
history without subsequent toast presentation.

Toasts render above other interfaces, including critical-incident surfaces.
Mouse hit-testing and configurable global dismissal actions run before modal
input. A left click dismisses one visual group and consumes the event. Alt+k
dismisses the oldest visible group; Ctrl+Alt+k clears all pending presentations.
Neither action changes operation state, retained events or Jobs evidence.
Passive per-entry metadata diagnostics stay inline; accepted worker failures
and listing errors retain Error notifications. Watch recovery remains Info.
Placement and expiry use the existing strict TOML settings and atomic save path.

## Footer workflows and OS path copy

`workflow::Flow` owns ordered conditional stages, enabled-choice defaults,
highlights, Backspace, cancellation, physical key/click history and the final
semantic choice path. Direct letters and Enter activate choices; arrow and Tab
keys are consumed without traversal.
Consumer predicates select relevant stages from the accepted semantic path; Back
visits the actual stage history. Definitions require an enabled starting choice.
If a reachable later stage has no enabled choices, the engine reports the blocked
stage and restores both stages' prior highlights without accepting a partial path.
Consumer-marked completing choices bypass later stages and invoke the same
one-shot callback with the accepted semantic path. The callback's generic result
supports distinct actions without domain branching in the engine.
Letter shortcuts distinguish lowercase and Shift
using the shared binding normalization and explicit Shift+letter display.
Its opaque context and one-shot handler keep it independent of filesystem and
clipboard rules. The measured workflow renderer shares complete text-cell
rectangles with mouse input and occupies only `Geometry.footer`. Pane/status
allocation and scroll state remain unchanged. Choices share square brackets;
selected choices retain bold/reverse emphasis, unselected brackets use Muted and
disabled choices use Disabled. Clicking a disabled choice returns its existing
reason through the generic engine. Resize events reach normal viewport handling
while the flow retains keyboard and mouse ownership. Higher input owners invalidate
the flow before the next draw; global toast dismissal retains priority.

The engine retains at most 1,024 physical inputs, including activation, for its
completion callback. A successful callback receives the complete ordered history.
The next event after the limit cancels with an explicit error and no callback;
the engine does not truncate a successful history. Backspace at the root cancels.
The renderer reserves the Esc mouse target when at least three cells are available,
and Backspace plus Esc when a non-root stage has at least thirteen cells.

The path-copy consumer presents Copy Path / From and captures the originating
pane, highlighted and visible marked entries, current directory and relative
base. Startup captures the first explicit CLI directory (or process cwd without
arguments) as an absolute native startup base. The selected relative base is session state.
From offers Marked, Highlighted and Current folder sources followed by the Format stage.
Each format completes immediately, including Relative using the captured session
base. Set base and Other base complete directly from From with a distinct
base-set outcome. They validate the captured directory and confirm without
copying. Other base requires a compatible logical opposite pane and rechecks
its snapshot before setting the base.

Activation captures cached directory identities and waits for a valid listing
when identity evidence is unavailable. Completion checks current pane/selection
state using a visible-path index, then queues frozen work. The existing clipboard
worker revalidates native directories and selected entry identities without
owner/group resolution, constructs the bounded Unicode payload and invokes a
provider only after the whole batch passes. Native relative copies open the
selected base directory in the worker to check existence, directory type and read
access. A failed check preserves the selected base and clipboard. The lexical
calculation retains the original native spelling, including directory links. Name and Full path do
not validate the relative base. Base actions use the same worker;
the UI rechecks pane context before applying a validated base result. Lexical
relative paths never follow symlinks or cross incomparable roots. Capturing the
opposite pane works while
maximised or hidden. Subsequent navigation cannot change a captured base.
Normal path components retain exact case during lexical relative-path comparison.
Windows supports per-directory case sensitivity, and macOS volumes may be case
sensitive. Global case folding could therefore select a different path. TFM keeps
exact component comparison without filesystem queries; paths can be non-minimal
on case-insensitive filesystems. Windows drive-prefix comparison remains unchanged.

Existing session saves persist native path units; explicit/automatic restoration
uses that path, with the first restored pane as the fallback for older sessions.
Ordinary exit does not save it.

Each SSH pane starts with its initial server directory as its base and keeps it
through connection recovery, until the pane disconnects or connects to another
host. SSH Other base requires a matching endpoint, verified host key and
authentication identity. The clipboard worker validates
the base by listing it over the active SSH connection. The calculation compares
raw slash-delimited components before producing clipboard text. SFTP URL
preserves exact bytes when plain text cannot carry them.

The clipboard router adapts git-diff-out's provider and fallback implementation
and tests. External providers use literal stdin and bounded command/output I/O.
One background request at a time keeps provider waits outside event processing.
OSC52 preparation returns bytes to the terminal owner for serial emission between
frames, and reports sent with acceptance unconfirmed. Normal exit drains pending
work for at most four seconds before terminal teardown; a blocked worker is not
joined, and timeout/error reports remain visible after terminal restoration.
External-provider EPIPE closes stdin while preserving stderr/exit diagnostics,
the original deadline and failure process-group cleanup. Local providers report
copied only after a successful invocation. Preflight failures never invoke a
provider or clear the clipboard. Clipboard settings use the existing strict,
atomic preference storage. In-progress workflow state never persists.

### Single-line input ownership

The shared `editor::Editor` delegates cursor movement, grapheme deletion and
text insertion to `tui-input`. Field owners retain validation, length limits,
native operands and submission rules. The adapter rejects oversized edits
atomically and retains each field's overwrite mode.

Fields render only their text through a shared horizontal viewport. Ratatui
positions the real terminal cursor for the topmost visible editable field;
covered or clipped fields do not request a cursor. TFM requests a blinking
bar for insertion and a blinking block for overwrite. The terminal controls
blinking. TFM restores the user's cursor style on exit.
Incident acknowledgement still requires manual typing and its existing explicit
approval; paste cannot acknowledge an incident.

## Coverage aggregation

The [coverage merger](../scripts/merge_llvm_coverage.py) reads matching LCOV and
LLVM JSON 3.1.0 exports from each native run. It reproduces LLVM's function
grouping by the first region in the main-view file, validates instantiation
names, lines and counts against JSON, and checks line records against segments.
It identifies branches by function, source range, definition and expansion
locations because native branch IDs are local to each export. The validator
checks expansion records and counters against the owning function and supports
both unified and separate branch-instantiation exports.

The combined LCOV summaries count emitted unique records. The JSON diagnostics
retain each platform's native summaries, whose function grouping may yield
different line or branch counts. Conflicting checksums, incomplete exports,
ambiguous identities and unsupported formats fail verification. That includes
MC/DC and folded-branch exports whose records cannot reproduce native summaries.
