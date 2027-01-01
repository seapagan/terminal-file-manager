# TODO

## Cross-account SSH transfers

If users need transfers between accounts on the same SSH service, revisit
how to prove that the two logins see distinct source and destination entries.
Different paths alone cannot establish that when the accounts have different roots.

## M7: Windows navigation and ownership performance (pre-v1)

During M4 testing on Windows, the ownership column filled in row by row
both with owner names and with numeric IDs. Navigation also felt slower
in general. Investigate both observations before v1.

Measure the time from opening a directory to the first usable listing and
to the last visible ownership value. Compare the same directories with the
column hidden, set to names and set to numeric IDs. Check navigation latency
in all three cases before attributing the slowdown to ownership lookups.

## Windows ownership worker cancellation

An in-flight ownership job cancelled by `cancel_except` stays cancelled if the
same key and epoch become wanted again before it finishes. The job retains its
worker slot until completion and discards its result, delaying the requested
owner display and potentially repeating a native SID or account lookup.

Before changing this behaviour, add deterministic concurrency tests for
cancellation followed by renewed demand, completion races, stale epochs and
bounded worker slots. Preserve cancellation and stale-result safety. Runtime
changes require separate approval.

## Replace chrono in Linux Trash timestamps

Investigate replacing the Linux-only `chrono` dependency with the existing
`time` crate following `RUSTSEC-2026-0543`. Identify and enable the features
needed for local-time conversion and formatting. Preserve local Trash
`DeletionDate` timestamps, their format and timezone/daylight-saving behaviour.
Keep the advisory-specific exception in `deny.toml` until both the Linux Trash
dependency and the WASM-only dependency through `russh-util` are gone.
Implementation requires separate approval.

## Terminal-default colour audit

Audit TFM's reliance on terminal-default foreground and background colours.
Identify contrast and theme-portability risks across terminal palettes and
colour capabilities, including `NO_COLOR`. Propose explicit semantic theme
roles where appropriate. This investigation requires separate approval.

## Automatic minimal layout for constrained terminals

Explore an automatic minimal layout that removes decorative borders, secondary
status information and shortcut hints. Prioritise the file list, navigation,
marking and essential file operations, with support for future viewing.
Keep critical warnings and safety controls accessible. Define activation rules
in a separately approved scope; this is outside the current milestone.

## Pre-v1 compatibility

Enable permission changes for unreadable owned files and directories on macOS
before v1 without weakening object-identity or no-follow safety guarantees.
The current implementation deliberately fails closed. Never introduce an unsafe
pathname fallback.

## Pre-v1 reliability

Define durable ownership, discovery, quarantine and reconciliation for orphan
`.tfm-stage-*` artifacts after a crash or panic. Current payload sync and
session-local recovery records do not establish ownership after restart.
Do not sweep stages by filename or erase uncertain payloads.

Before shipping, exercise process termination before and after stage commit and
source removal, missing records and replaced identities. Discovery must preserve
the only remaining payload, quarantine uncertainty, avoid deleting user files
and require validated evidence before cleanup or any new mutation. See the
[M2 correction checkpoint](docs/acceptance.md#m2-deepseek-correction-round--23-october-2026).

## Future native interoperability infrastructure

These approved improvements are deferred. They are neither M3 acceptance
blockers nor M4 prerequisites.

- Extend native-password testing to all eight hosted environments.
- Provide safely isolated local native-password fixtures for Windows and
  macOS developers.
- Standardise cross-platform test invocation and verification.

## Post-initial-release development

Plan these features after the initial release. Approve each scope and its
acceptance tests before implementation.

| Priority / scope | Rationale | Acceptance before shipping |
| --- | --- | --- |
| First: byte-level transfer resume | Avoid repeating large transfers while preserving integrity | Persist/validate stage and source identities and verified prefix; changed sources, capability mismatch, cleanup, committed destination preservation; local/SSH and approved relay; direct only after its separate route exists |
| First: one-way Update and Mirror together | Reuse comparison/planning/execution with explicit deletion semantics | Preview, direction, fresh validation and opt-in Mirror; Update keeps destination-only entries; Mirror uses Trash-first planned removals; local/local, local/SSH, SSH/SSH cancel/partial/recovery/error tests; optional rsync never bypasses verified plans or route approval |
| High priority: filesystem mutation undo/redo | Recover from reversible file operations across local and remote backends | Record acknowledged changes and their inverse operations, revalidate identity and conflicts before replay, and expose support and failures in Jobs. Cover partial and uncertain outcomes, reconnect, stale targets, and reversibility limits including permanent deletion. |
| Genuine direct SSH-to-SSH transfer | The initial release’s explicitly labelled relay is sufficient; exact-path and supervision proof is incomplete | Both directions: existing trust/auth, exact-byte namespace/frame/stage, independent payload-bypass accounting and relay control, finite owned worker identity, reachable cancel acknowledgement and partition reconciliation; no forwarded/copied credentials, silent route switch or unverified removal |
| Native macOS remote Trash and Windows remote Recycle Bin | M4 supports Freedesktop-compatible remote Trash. These are remote server facilities, independent of the client OS. | Prove recoverable placement and restoration, exact namespace, per-path capability, collision and acknowledgement handling, and refusal on unsupported paths. Permanent deletion requires separate confirmation. |
| Internal text editor | Keep read-only viewing focused for the initial release | Evaluate embeddable component; undo, dirty state, search, staged save and conflict tests |
| Remote external editing | Requires a safe upload lifecycle | Download/edit/revalidate/upload/commit and cleanup; no silent overwrite |
| Keyboard/right-click context menu | Additional action access beyond the initial release’s dispatcher | Shared dispatcher, visible disabled reasons and accessible navigation |
| Configurable pane-header path display | Choose absolute paths with smart middle elision (default) or paths relative to an explicit base, likely startup; consider basename-only if justified | Design the base, navigation outside it, independently navigated panes and Windows roots before implementing a display toggle |
| Terminal identification through SSH and multiplexers | `VTE_VERSION` may not reach TFM, leaving terminal-specific faint behaviour unidentified | Test whether forwarding `VTE_VERSION` is necessary and effective across SSH; compare GNOME Terminal, Ptyxis and Ghostty with and without forwarding; verify OpenSSH `SendEnv`/`AcceptEnv` behaviour and the effect of multiplexers; investigate terminal capability queries and reliable fallbacks. Only after confirming the results, add concise README troubleshooting with tested configuration examples and a verification command |
| Detached transfers and persistent queue | Requires durable ownership and recovery | Reconnect/orphan/cancel lifecycle, desktop/OS notifications including Wayland/headless fallback; the initial release has no daemon or OS notifications |
| Recursive content search | The initial release searches filenames | Optional local/remote ripgrep with safe framing and usable fallback |
| Bidirectional synchronization | Needs history and conflict/deletion model | Separate model after one-way Update/Mirror; conflict, stale history and deletion/recovery tests |
| Syntax highlighting and hex viewer | Optional richer viewing | Preserve bounded memory and text/terminal safety |
| Extract lsplus or git-diff-out libraries | Only if reuse proves worthwhile | Demonstrate stable filesystem/clipboard boundary and consumer tests; the initial release does not require extraction |
| Advanced actions, pane-contained previews, richer clipboard or agent forwarding | Need a later explicit product/security request | Reviewed action semantics, capability errors and targeted security/native proof |

Multimedia/image/Kitty/Sixel previews, implicit external execution/launchers,
embedded terminal, plugin/scripting ecosystem, drag-and-drop and cloud backends
remain outside the initial release.

### Post-v1: desktop drag and drop and file clipboard

After M8, reassess terminal and multiplexer support for
[Kitty drag and drop (OSC 72)](https://sw.kovidgoyal.net/kitty/dnd-protocol/).
Check [Ghostty #12852](https://github.com/ghostty-org/ghostty/issues/12852)
and [Yazi’s implementation](https://github.com/sxyazi/yazi/tree/7bce957fa27c35bee3f83fc94e920beeb9849e5b/yazi-term/src/dnd).
Test dragging files and directories from the desktop into TFM and from TFM
back to the desktop, both directly and through multiplexers.

Support native file copy, cut and paste in both directions with Linux file
managers, macOS Finder and Windows Explorer. Exchange filesystem items, not
just path text. Preserve conflict checks and cancellation. Never remove a
source on a cancelled or unconfirmed move.

## Future Windows automatic refresh investigation

Windows currently requires `r` to refresh. Manual mode avoids persistent watch
handles and idle directory enumeration; it is the approved policy, not a hidden
polling fallback. Linux/macOS retain native automatic refresh.

Before revisiting Windows auto-refresh, read the private local archive at
`specs/windows-refresh-investigations-2026-10/FULL_REPORT.md`. This Git-ignored
path is unavailable in public clones. External readers can use the signed
[Windows polling performance report](https://github.com/seapagan/terminal-file-manager/blob/a8b205564ba6c2af272a271f719bdf6e4b2b8caa/research/windows-polling-report.md)
and [Shell registration isolation](https://github.com/seapagan/terminal-file-manager/actions/runs/40123944312).

On Windows Server 2025, per-directory `ReadDirectoryChangesW`/`notify` and Shell
registrations blocked ancestor renames despite deletion sharing. Shell-only
notifications missed ordinary external writes; interrupt delivery still blocked
renames and failed extended-path registration. Wider-root recursive watching
passed the owned rename topology but produced sibling noise, without whole-volume,
UNC, overflow or resource proof.

Two-second polling passed correctness tests but consumed about 17% of one logical
core at 2,000 entries and 72–75% at 10,000 in release TUI measurements. Identical
and hidden panes duplicated scans. Buffered NTFS metadata then returned stale
3-byte sizes where fresh inspection returned 35 bytes for hard links and open
writers; matching file IDs and birth stamps did not establish metadata freshness.
Do not repeat these approaches without new evidence addressing their failures.

Fresh one-handle inspection, scan coalescing, wider-root notification or opt-in
automatic refresh remain unselected alternatives requiring separate approval.
Before reintroduction, prove native Windows 11 desktop and Server behaviour,
ordinary external writers, raw/long paths and mount/UNC variation, genuine denied
cases, complete metadata parity, current/parent/grandparent rename during activity
and after cleanup, bounded CPU/resources, stale generations and independent M2
operation-time validation. A stable-fixture API benchmark alone is insufficient.

## Future Windows-focused PR: attributes and ownership

Add compact `RHSA` attributes with `-` for unset flags, retaining the existing
full hexadecimal display as an alternative. Propose compact RHSA as the Windows
default, subject to implementation review. Select the display through the
existing View-menu mechanisms and keep Info presentation consistent. Reuse
`lsplus` behaviour and tests where appropriate.

Include native SID/account resolution for Windows owner/group names and IDs in
the same PR. Cover local and domain users, unresolved identities, lookup and
access failures, and worker-side caching without blocking rendering. M1 keeps
`unavailable` for Names and Numeric modes until this work is approved and
implemented; `lsplus` does not implement account lookup.
