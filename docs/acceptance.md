# Acceptance gates

## M4 accepted

On 1 January 2027 the maintainer formally accepted M4 at
[`5a6e5c0`](https://github.com/seapagan/terminal-file-manager/commit/5a6e5c0d4c7cd3bb8d77d1a67abe4b1edc337452)
on [PR #22](https://github.com/seapagan/terminal-file-manager/pull/22).
Practical testing passed on Linux and Windows. The maintainer deferred
manual macOS testing. The macOS results below cover automated tests only.

All 23 hosted checks passed at that commit, including both Codacy checks.
[Native Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/53139285310)
and [SSH interoperability](https://github.com/seapagan/terminal-file-manager/actions/runs/53139285457)
passed on all three platforms. The long-path dialog test passed on Linux and
macOS. The hosted container job ran the SSH smoke suite.

| Native Rust job | Passed | Skipped | Practical testing |
| --- | ---: | ---: | --- |
| Linux | 2,293 | 27 | Passed |
| macOS | 2,263 | 28 | Deferred |
| Windows | 2,214 | 29 | Passed |

[M7 will investigate Windows performance before v1](../TODO.md#m7-windows-navigation-and-ownership-performance-pre-v1).
The ownership column filled in progressively in both name and numeric-ID
modes. Navigation also felt slower. Neither observation blocks M4 acceptance.

### M4 implementation and automated verification accepted

The maintainer accepted M4-8 at GPG-signed and signed-off `5bee960`, including
the Unix SSH configuration permission correction. All 23 published hosted
checks passed. Independent measurement from the combined hosted coverage
artifact covered 98.14% of changed M4 lines and 100% of the correction.
The full Docker matrix passed 100 scenarios, and the writable native matrix
passed 64 scenarios across Linux, macOS and Windows.

### Architectural remediation accepted

The maintainer accepted the remediation baseline on 15 December 2026.
The maintainer formally accepted A5 and the complete Astra architectural
remediation at `c80066189aeeb1ba32b9c2b54a7f8951226ec820`. All ten re-review
findings are resolved or have accepted dispositions. All 38 applicable
hosted checks passed, with two intentional skips. Combined native coverage
reached 96.67% of lines and 94.43% of functions. The queued destructive-preview
depth regression passed in debug builds on Linux, macOS and Windows.
Both writable native SSH matrices passed, including the APFS and NTFS
Keep-both checks. [Native SSH](https://github.com/seapagan/terminal-file-manager/actions/runs/52156050735) ·
[Disposable-account native SSH](https://github.com/seapagan/terminal-file-manager/actions/runs/52156053064) ·
[Combined coverage](https://github.com/seapagan/terminal-file-manager/actions/runs/52156029179/artifacts/17995209762)

### Transfer dialog checks

Independent review and remediation closed at `6f95fd6`. The following
checks cover Copy, Move and retry after the dialog refinements:

- Short forms start around 68 columns where space permits. Longer content
  can expand the dialog, normally up to 75% of the terminal width. On narrow
  terminals, check wrapping, scrolling, the cursor and button hit areas.
- SSH **From** and **To** show one path each, including the login, host and
  port. Editing or clearing **To** changes only the directory. Changing the
  destination with F3 updates the endpoint. Retry keeps both approved paths.
- Check the **Route** and **Verification** rows. F2 and F4 should not move
  the dialog when the new labels fit. Help and the README explain client
  uploads, downloads and SHA-256 rereads, without extra rows in the dialog.
- Shift cannot bypass required route approval. Keyboard and mouse approval
  must stay disabled if the endpoints, route, verification or selection
  cannot be reviewed. Resize and confirm that the same request can proceed.

## M3 accepted and merged — 8 December 2026

The maintainer formally accepted secure, read-only SSH/SFTP browsing and its
backend primitives, then merged [PR #21](https://github.com/seapagan/terminal-file-manager/pull/21)
as `c8ba9f5c33d5a13e57fce0a22789edd5258bd386`. The merge preserved all
151 feature commits through `d9db5a62fce4f999597ee64ef8d87bdd824fc974`.
M3 does not enable remote file mutations or transfers; M4 requires separate
authorization. No public release occurred.

On the final feature head, `cargo make verify` passed 1,735 ordinary and
1,735 instrumented Rust tests with 12 skips in each run, one doctest, and the
Windows MSVC cross checks. `cargo make verify-infra` passed. Clean-tree
`cargo make verify-postcommit` passed exact Rust 1.95.0 with 1,735 tests,
12 ignored and one doctest; both strict package builds verified 553 files.
The full Docker interoperability matrix passed 65/65 scenarios across nine
servers. Native Linux OpenSSH passed 6/6 key-only and 6/6 isolated-password
scenarios, with daemon-side accepted and rejected password records. All 37
accepted Lizard advisory identities and metric values matched exactly.
Linux LCOV covered 32,289/33,278 executable lines (97.03%); cumulative
second-review executable diff coverage was 3,525/3,638 (96.89%). The
maintainer accepted the hosted results before merge. The local, ignored
`plans/tfm-m3-live-progress-2026-11-28.md` retains the
review dispositions, commands, per-platform limits and raw evidence paths.
The Stage 8 rehearsal below establishes an earlier ABI checkpoint; M8 still
owns final shipping-artifact and release acceptance.

## M3 Stage 8E platform and packaging evidence

The [non-publishing rehearsal](https://github.com/seapagan/terminal-file-manager/actions/runs/47537461050)
built `tfm` 0.1.0 from `f89619a` with Rust 1.99.0. The hosted jobs ran native
version checks and offline installation from the actual archives on all eight
targets. Both Linux GNU builds required at most GLIBC 2.28. Both Linux MUSL
builds passed static linkage checks. The macOS and Windows jobs verified Mach-O
and PE architecture. Both Windows targets exercised PowerShell 7 and 5.1.
The [aggregate inventory check](https://github.com/seapagan/terminal-file-manager/actions/runs/47537461050/job/145730442401)
verified eight archives and eight SHA256 sidecars.

On the clean source commit, exact Rust 1.95.0 and development Rust 1.99.1 both
passed strict source packaging. The source package contained 513 files. The
rehearsal covers these builds and runner environments. M8 still owns final
shipping artifacts, minimum-OS evidence and release acceptance.

## M3 Stage 8D acceptance

The maintainer accepted Stage 8D at [`f89619a`](https://github.com/seapagan/terminal-file-manager/commit/f89619a8b58f35dae723782d6dfbddc02f6a9296).
All 23 [PR #21 checks](https://github.com/seapagan/terminal-file-manager/pull/21/checks)
passed, including native SSH interoperability on Linux, macOS and Windows.
The full Docker matrix passed 65 scenarios across nine servers. The browser
offers read-only SSH panes. M4 owns remote mutations and transfers.

## M3-GATE closed — 12 November 2026

PM3-01 through PM3-07 are accepted and merged. On 12 November 2026 the
maintainer deferred the local Windows Trash confirmation UX investigation to
separate Windows-focused polish before M3, preserving the existing safety
requirements.

[PR #17](https://github.com/seapagan/terminal-file-manager/pull/17), merged as
`d6bd4eb`, resolved the implementation deferral. Native ConPTY evidence
covers recycling, cancellation and replaced-object refusal. Manual restoration
and the permanent-warning Yes/No cases remain separate evidence requirements.

All four M3-GATE criteria are satisfied: merged milestone acceptance, reconciled
implemented-behaviour documentation, full repository QC and native-platform
evidence with stated limits, and the scope/binding/limitation handoff. The
internal file-operation clipboard and snapshot testing remain explicitly deferred.
At gate closure, Windows polish and M3 implementation each still required
separate authorisation. Both have since been completed and merged.

### Pre-M3 baseline — 26 November 2026

Windows polish shipped in PRs #15 and #16. PR #17 resolved the local Windows
Trash confirmation deferral with the native evidence and manual limits above.
The pre-M3 baseline includes PRs #15–20 through `b2c244a`.

## PM3-07 accepted and merged — 12 November 2026

PM3-07 is **Complete**. The maintainer merged
[PR #14](https://github.com/seapagan/terminal-file-manager/pull/14) at
**19:12:06 UTC** as
[`7e55683`](https://github.com/seapagan/terminal-file-manager/commit/7e5568375be5d240b028f9edb3439a6bdaac8310).
The final feature head was GPG-signed/Signed-off-by
[`2c9516b`](https://github.com/seapagan/terminal-file-manager/commit/2c9516b8d1eb8b16f85cc79fb2453847e923a27d).
The merge tree is identical to that feature head. The maintainer accepted the
completed milestone by merging PR #14. Manual platform tests remain limited to
the evidence recorded below; M3 still requires separate authorisation.

### Final review dispositions

The supplied DeepSeek findings led to provider process-identity/cleanup fixes,
bounded ordered workflow history and recovery controls, stronger regressions,
and startup/session recovery. The approved rustix 1.1.6 update resolved the
dependency security gate. DeepSeek #3/#4 were dismissed: no session/config schema
migration or public-release compatibility change was required.

| Original Claude finding | Final disposition |
| --- | --- |
| #1 Resize ownership | Fixed: active workflows retain normal resize handling. |
| #2 Pending OSC 52 on exit | Fixed: drain pending delivery before teardown with a bounded worker wait; report unconfirmed completion on timeout. |
| #3 EPIPE diagnostics | Fixed: retain provider stderr/exit status, deadline and process-group cleanup. |
| #4 Restored relative base | Fixed in `2c9516b`: validate existence, directory type and read access in the worker; preserve base and clipboard on failure. |
| #5 Disabled mouse choice | Fixed generically: return the existing disabled reason. |
| #6 Backtracking selection | Retained intentionally: Back preserves the previous selection. |
| #7 Context exception | Removed: require exact pane-context equality. |
| #8 Clipboard size limit | Consolidated into one authoritative constant. |
| #9 Rejected advancement | Fixed: preserve prior highlights and accepted selections. |
| #10 Public test APIs and source identity | Retained intentionally. |

The supplied external reviews and their dispositions are recorded separately
from GitHub approvals. GitHub reports no formal reviews or review threads for
PR #14; no further independent-review sequence is inferred.

### Verification evidence

Final feature-head local verification passed full `cargo make verify`, including
Linux Windows MSVC check/Clippy/build, in **112.92 s**: **1,161 native** and
**1,161 instrumented** tests, with two established skips per run. Clean committed
`cargo make verify-postcommit` passed in **68.19 s**, including full exact Rust
**1.95.0** checks/package and strict current Rust **1.99.1** packaging, **339 files**
each. Audit/deny passed; 30 retained Lizard advisories were inspected without
new production hotspots or suppression changes.

The feature head passed **19/19 checks** across five workflows, including
[Rust CI 43283731938](https://github.com/seapagan/terminal-file-manager/actions/runs/43283731938).
The merge independently passed all five push workflows. Its **16 checks** contain
**14 successes** and two expected PR-only report skips; none failed.
[Merge Rust CI 43287716543](https://github.com/seapagan/terminal-file-manager/actions/runs/43287716543)
ran Linux **1,161 / 2 skipped**, macOS **1,135 / 2 skipped** and Windows
**1,084 / 3 skipped**. Native paired LCOV/JSON and combined coverage passed:
**96.3% lines**, with feature **19,179/19,921** and merge **19,178/19,921** covered
lines. The feature's three Codacy checks passed with zero static annotations;
no merge-head Codacy result is inferred from push CI.

### Delivered behaviour

The implementation adds reusable one-row footer workflows and their local
name/path-copy consumer. Two-stage `y → m/h/c → n/r/f` copying, immediate
From-stage base actions, contextual Enter defaults, Backspace/Esc, mouse choices, effective
bindings and detailed Help use the existing browser geometry and status owners.
Copy Path / From presents bracketed options, including c Current folder; direct
letters and Enter activate choices. Arrow and Tab keys do not navigate the workflow.
An open workflow consumes Ctrl+c, F5 and F6 without quitting or starting file
operations; those bindings resume their ordinary-browser behavior after it closes.

Native source snapshots, visible-mark order, fixed session-relative bases,
Unicode/control validation and all-or-nothing text precede
clipboard submission. Platform providers and opt-in local OSC52 fallback run
outside the UI thread; OSC52 reports sent without claiming terminal acceptance.
Activation uses cached directory evidence and waits for a valid listing. Native
identity checks, base validation and text preparation share the clipboard worker;
late base results must still match the originating pane context.
The approved Windows provider adds clipboard-win5.4.3 and its BSL-1.0 notice.

Relative bases initialise from the first CLI directory or cwd. Users can capture
either pane with From-stage s Set base / Shift+s Other base; each confirms and
exits without copying. Relative completes at Format. Session saves persist the native base;
restoration supports older sessions, and ordinary quit leaves saved data unchanged.

Automated coverage includes generic early completion and distinct callback
outcomes, blocked and disabled conditional stages,
bracket styling and mouse hitboxes, modifier-sensitive shortcuts,
startup/session compatibility, base capture and navigation persistence,
a non-clipboard consumer, ordered physical and semantic history, one-shot
callbacks, bounded ordered input history with explicit overflow cancellation,
source/default rules, stale identities,
relative bases, literal payloads, one-row geometry, theme emphasis, input
ownership, provider/fallback failures, bounded I/O and asynchronous outcomes.
Review regressions cover 40,000 marked entries, frozen order and bases, stale
native identities, blocked inspection, validation errors and worker failure.
Final regressions also cover resize clamping, disabled-choice mouse feedback,
failed-transition state, exact context, the shared payload limit, EPIPE diagnostics
and bounded shutdown delivery. Relative-base tests cover valid, deleted,
unreadable and non-directory bases, restored sessions, no provider invocation on
failure and unchanged Name/Full copying. Native PTY/ConPTY tests prove serial OSC 52
emission before terminal restoration.

No real desktop or live SSH/Zellij/tmux clipboard receipt test is recorded.
Fake providers and PTY/ConPTY emission tests establish the automated results above.
These evidence limits remain separate from the maintainer's milestone acceptance.
The internal file-operation clipboard and snapshot-testing proposal remain deferred.
M3 requires the separate M3-GATE assessment and a new scope/branch authorisation.

## PM3-06 accepted and merged — 8 November 2026

PM3-06 is **Complete**. The maintainer merged
[PR #13](https://github.com/seapagan/terminal-file-manager/pull/13) at
**20:25:22 UTC** as
[`56bf891`](https://github.com/seapagan/terminal-file-manager/commit/56bf89114afcf160e274b4a889a36cd6b7e37195).
The final feature head was GPG-signed/Signed-off-by
[`7ac7fca`](https://github.com/seapagan/terminal-file-manager/commit/7ac7fca1d634421a44b2b303f8f688493e199af8)
on `feat/pm3-06-path-navigation`, based on `151ddaef`.

At this 8 November checkpoint PM3-07 was not yet implemented. Its subsequent
accepted merge and final evidence are recorded above. The internal file-operation
clipboard remains deferred indefinitely. Earlier implementation, draft-delivery
and verification checkpoints below describe their recorded revisions.

The synthetic `..` row remains outside filesystem entries, marking/counting and
operation operands. Home focuses it; Enter/double-click reuse parent navigation,
including native identity checks and exited-directory restoration. Filtering,
sorting and single/dual/maximised layouts preserve this navigation-only boundary.

Header components retain native paths behind measured display slices. Single-click
navigates to the selected lexical ancestor; truncated headers expose a one-cell
ellipsis that opens a shared content-sized modal. The picker
wraps complete components where possible and oversized names by grapheme, supports
keyboard/mouse selection and scrolling, and captures input until cancellation or
navigation. Existing operation approvals and Ctrl+C safety retain priority.
Alt+l opens the same picker even when the header path fits; both keyboard and
ellipsis openings select and reveal the current directory. Immediate Enter and
Esc close without navigating. The action appears in effective bindings and
searchable Help; Ctrl+l remains reserved for future manual path entry.
Choosing the current directory supersedes pending navigation and rejects its late
completion. Successful directory changes close the bound picker before further
keyboard or mouse input. Shift+Up and Shift+click on `..` end the range gesture
while preserving existing marks.
The shared title `?` button, `?` and F1 open contextual navigation Help. Closing
Help restores the picker selection and scroll; input stays isolated in Help.

`PathHover` uses a configurable foreground through `path_hover`, with terminal
colour-depth resolution. Colour hover changes neither underline nor background;
monochrome uses normal/bold weight. The full-path picker uses the same role.
Tests assert rendered cells, native ancestor targets, layout/divider bounds,
Unicode/non-UTF names, filtering, cursor/history, operation exclusions, modal
capture, cancellation and resize. Native Windows-only cases cover drive, UNC,
verbatim and unpaired UTF-16 paths; existing link fixtures also exercise virtual
parent navigation through Unix symlinks and Windows junctions.

The final feature head passed **19/19 hosted checks** across all five workflows.
[Rust CI 42516674920](https://github.com/seapagan/terminal-file-manager/actions/runs/42516674920)
passed native Linux **1,044 / 2 skipped**, macOS **1,019 / 2 skipped** and Windows
**985 / 3 skipped**, plus one doctest on each platform. Combined coverage was
**96.3% lines / 94.4% functions**. Codacy static analysis passed with zero
annotations; diff coverage was 97.44%, with +0.09 percentage-point variation.

The final navigation and cleanup commits passed elevated
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` in 86.70 and 109.29 seconds,
including Windows MSVC check/Clippy/build. Clean `cargo make verify-postcommit`
passed in 64.66 seconds, including exact MSRV and current-toolchain verification
of the 310-file source package. Help title/prose dispatchers each measure CCN 9;
20 inherited Lizard advisories remain. Existing Node deprecation and Codacy
JGitText uploader warnings did not prevent coverage upload or final notification.

These results describe the final feature head, not new tests on the merge commit
or this documentation update. Native automated tests do not establish a physical
terminal acceptance matrix. Infrastructure, dependencies, QC policy and release
tooling are unchanged; no release rehearsal is part of this feature.

## Post-PM3-05 follow-ups accepted and merged — 8 November 2026

The merged maintenance work preserves PM3-05 completion and the existing
filesystem, Jobs and safe-exit contracts. At this checkpoint, PM3-06 was
**Ready, not authorised**; PM3-07 and M3-GATE were **Not started**. The PM3-06
closeout above supersedes those status labels. Dated checkpoints retain their
original scope and evidence.

| Follow-up | Final feature head | Accepted merge |
| --- | --- | --- |
| [PR #11: notification-noise cleanup](https://github.com/seapagan/terminal-file-manager/pull/11) | `d5b95fe` | `41a913e`, 7 November 2026, 10:26:42 UTC |
| [PR #12: CLI output and installer compatibility](https://github.com/seapagan/terminal-file-manager/pull/12) | `43ce4fe` | `c198480`, 8 November 2026, 08:14:14 UTC |

PR #11 routes routine marking, profile actions, unsupported commands and field
validation to status or the active form without adding toast/history records.
Pattern feedback reports the resulting visible selection count. Profile-name
errors remain inside Save profile; bounded field geometry and editing preserve
the dialog's controls. Empty destinations request a path; NUL-containing paths
identify the invalid character. Edits clear stale field errors. Pending counts
ask the user to wait; failed destructive previews require cancellation and
reopening, with confirmation still blocked. Operation outcomes, failed previews,
background/listing failures, watch recovery and safety warnings remain retained
notifications. Filesystem Jobs keep their independent evidence; application-only
events create no Jobs. Rendered/controller regressions cover these boundaries,
disabled controls and unchanged source/destination bytes.

PR #12 preserves multiline CLI diagnostics, normalises CRLF, escapes standalone
carriage returns and unsafe controls, and confines explanation styling to the
line immediately after an error pointer. It adds semantic colour to CLI errors,
aligned help and metadata-driven multiline version/licence output under the
existing colour policy. Help/version exit quietly when their stdout pipe closes;
other write errors use normal CLI failure output. Regression coverage includes
blank/trailing lines, intervening gutters, forced/plain colour, all four
help/version flags with a closed pipe and Linux `/dev/full` write failures.
Installer and rehearsal checks validate successful execution and the complete
expected first-line version while accepting later banner text; collisions and
wrong versions remain failures. Stable release-tag restrictions are unchanged.

Both final feature heads passed **19/19 hosted checks**, including native
Linux/macOS/Windows, exact MSRV, source packaging, combined coverage and Codacy:
[PR #11 Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/42362022606)
and [PR #12 Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/42461290234).
The accepted `c198480` merge independently passed **14 checks**, with its two
PR-only report jobs intentionally skipped:
[merge Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/42462059130).
No merge-head Codacy check or new manual visual-acceptance matrix is inferred.

The [eight-target nonpublishing rehearsal on 7 November](https://github.com/seapagan/terminal-file-manager/actions/runs/42382535639)
passed at intermediate PR #12 revision `f45dda8`. Later validation corrections
landed before final head `43ce4fe`; that rehearsal is not final-head or
production-release certification.

## PM3-05 accepted and merged — 6 November 2026

The maintainer accepted Status & Notifications and merged [PR #10](https://github.com/seapagan/terminal-file-manager/pull/10)
at **20:27:57 UTC** as
[`1ece1a124e9aab2169c3ac47a3180103c18db045`](https://github.com/seapagan/terminal-file-manager/commit/1ece1a124e9aab2169c3ac47a3180103c18db045).
The final GPG-signed/Signed-off-by feature head was
[`b9240833109d2d7305850fcc5f1f4e12e006d466`](https://github.com/seapagan/terminal-file-manager/commit/b9240833109d2d7305850fcc5f1f4e12e006d466).
The merge retains the feature head's source, tests and documentation unchanged.
PM3-05 is **Complete**; no review, visual-acceptance or merge gate remains.

The maintainer confirms all three independent cold reviews and final visual
acceptance. These external reviews are separate from GitHub's formal review
list, which is empty. No per-platform or terminal-specific manual acceptance
matrix was supplied; native automated results below cover all three platforms.

| Independent review | Final disposition and remediation |
| --- | --- |
| Codex | Three findings corrected in `46c0abc`: suspend/restore the operation dialog while linked Jobs owns input, retain typed current-status severity, and redraw live history timestamps after toast expiry. |
| DeepSeek | Second-review dispositions retained with `ef3b09d`: correct expiry fixtures, keep passive metadata errors inline, preserve listing Error severity, reuse dismissal, consume foreground toast clicks before modal input, and protect both history-follow directions. History/status overlap was not reproduced and gained a regression; watch recovery remains informational. |
| Claude | Ten findings dispositioned in `b924083`: move overflow retirement out of rendering; correct operation targets and diagnostic rewriting; route pattern/profile status through `App::notify()`; index event lookup and two-second group counts; remove duplicate critical hints; share measured status segments; centralize toast settings. Existing metadata routing and unchanged listing-warning suppression were retained with recovery/exception regressions. |

The accepted implementation provides one persistent status row, at most two for
critical information, chronological foreground toasts, four placement settings,
1–60-second expiry (default five), global dismissal and live Alt+h history.
Newest cards take priority within the 80% height budget. Overflow and tiny-terminal
presentations retire permanently; unlimited session history and independent Jobs
evidence survive expiry, dismissal and resize. Critical incidents, unknown
outcomes, reconciliation, safe exit and underlying modal edits retain their
existing safety contracts.

| Evidence revision | Rust CI | Linux passed/skipped | macOS passed/skipped | Windows passed/skipped |
| --- | --- | --- | --- | --- |
| Final feature head `b924083` | [42269430925](https://github.com/seapagan/terminal-file-manager/actions/runs/42269430925) | 947 / 2 | 924 / 2 | 892 / 3 |
| Accepted merge `1ece1a1` | [42288581768](https://github.com/seapagan/terminal-file-manager/actions/runs/42288581768) | 947 / 2 | 924 / 2 | 892 / 3 |

Both revisions passed all five workflows, native doctests, exact MSRV and combined
coverage. The feature head passed **19/19 checks**, including all three Codacy
checks: zero new issues, 97.60% diff coverage and +0.27 percentage-point variation.
The merge passed **14 checks**; its two PR-only report jobs skipped as designed.
No merge-head Codacy check records exist; feature-head Codacy results are not
substituted for merge-head results.

Final feature delivery passed elevated
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` in 106.61 seconds, including mandatory
Windows MSVC xwin check/Clippy/build, and clean `cargo make verify-postcommit`
in 71.13 seconds, including exact MSRV and strict 290-file packages.
The preceding toast-redesign delivery also passed applicable `verify-infra`
checks, including 169 Python tests; infrastructure did not change in the final
Claude corrections. Seventeen existing Lizard NLOC parser-span advisories and
nonblocking uploader Node deprecation warnings remain; thresholds and
suppressions are unchanged.

See the [PM3-06 closeout](#pm3-06-accepted-and-merged--8-november-2026) for current
milestone status. Snapshot testing remains a separately deferred proposal, not an
outstanding PM3-05 acceptance condition.

## PM3-05 review corrections — 6 November 2026

The runtime retires overflow and tiny-terminal toast presentations before drawing.
Rendering leaves notification state unchanged. Enlarging the terminal or dismissing
cards does not revive retired presentations; history and Jobs retain their evidence.

Rename success identifies the resulting name; Copy/Move identify the destination
and selection scope. Concise diagnostics preserve directory/type errors and
unrelated source/destination failures. Pattern and profile notifications retain
typed status severity. Wrapped critical status carries one details hint, with
both rows routing to Jobs. Rendering and mouse input share measured status segments.

Focused regressions cover chained two-second groups and stable counts, independent
Job links, overflow and tiny-terminal retirement, read-only rendering, operation
success/error copy, inline metadata errors versus exceptional worker failures,
unchanged listing warnings versus recovery and renewed failure, typed pattern/profile
status, cancellation, and startup/preference toast settings. History remains
unlimited. Existing global dismissal, live history, modal and operation-safety
regressions remain required. Exact gate results belong to the controller checkpoint.

## PM3-05 toast redesign — 5 November 2026

Toasts separate severity/title, a word-wrapped message and a details hint.
The severity accent and panel background retain monochrome and colour-depth
support. Toasts render above underlying interfaces, including modal and safety
surfaces. Newer groups sit nearest the configured corner in chronological order;
complete cards and spacing use up to 80% of terminal height. Overflow retires
older presentations without losing history. Click dismisses one group, Alt+k
dismisses the oldest visible group and Ctrl+Alt+k clears all active toasts.
Dismissal shortcuts remain available inside dialogs and editors.
The Alt+h list shows selectable event summaries, relative times and
repeat counts; **e** toggles full details, and Enter opens linked Jobs evidence.
Incoming events update the viewer live. It follows the newest entry while
preserving older selections and their scroll position. History suppresses and
consumes toast presentation, including events received while open.

Repeated failures on the same operation targets share a toast across Job IDs.
History retains each Job link, diagnostic record and recovery action. Different
targets, operation kinds and errors remain distinct. Critical incidents and
unknown outcomes keep their existing Jobs and exit safeguards.

Regressions cover actual self-copy/move failures, file/directory collisions,
permission presentation, grouped counts under queue pressure, per-Job evidence,
list selection/paging/mouse input, detail scrolling, resize, Unicode word
boundaries, all colour levels and existing native terminal round trips.
The maintainer accepted this redesign and the subsequent review corrections.
Final review, merge and verification evidence appears in the completed PM3-05
record above.

## PM3-05 implementation checkpoint — 2 November 2026

The status and notification implementation includes retained session history.
Alt+h and the status history segment open a measured Notifications modal;
Older/Newer, Up/Down and Home/End choose events, while PageUp/PageDown and the
wheel scroll complete details. Enter opens the corresponding Jobs evidence.
Application notifications create no filesystem jobs. Toast expiry and queue
pressure retain history, including earlier outcomes after reconciliation.

Focused regressions cover injected expiry clocks, configuration round trips and
bounds, chronological grouping, height-based presentation capacity, non-operation
history, mouse controls, widths 20–120, small heights, Unicode/control escaping,
all colour depths, persistent safety warnings and parent-surface restoration.
The Create File collision regression checks the visible filename/error, retained
Jobs evidence and unchanged existing bytes. A native PTY/ConPTY case opens
history from an application notification and returns to the browser before quit.
Existing operation, critical-incident, reconciliation and safe-exit regressions
remain in place. The completed PM3-05 record above supersedes this dated
implementation checkpoint and records final review, acceptance and merge evidence.

## PM3-04 accepted and merged — 1 November 2026

The maintainer accepted the completed Help work and merged
[PR #8](https://github.com/seapagan/terminal-file-manager/pull/8) at
**09:30:59 UTC** as
[`aebd41f43c44d12b756c4fbe3450b7defe6cc9ac`](https://github.com/seapagan/terminal-file-manager/commit/aebd41f43c44d12b756c4fbe3450b7defe6cc9ac).
The final GPG-signed/Signed-off-by feature head was
[`ab69db1c0cd2a3c89150b489d7f20d6e0e10eab2`](https://github.com/seapagan/terminal-file-manager/commit/ab69db1c0cd2a3c89150b489d7f20d6e0e10eab2).
Earlier delivery heads, including `d27cad5`, retain their checkpoint evidence
below and in the local controller; they are not the final head.

The completed external review records cover DeepSeek's menu-density, behavioural
coverage and Help feedback corrections, followed by Claude's nine findings on
safe confirmation, Help state, exhaustive routing, configured shortcuts and
result/metadata reuse. Subsequent corrections cleared the Codacy complexity
finding and stabilised the Linux overlong-input PTY and macOS watcher fixtures.
The watcher correction separated delayed relevant setup events from unrelated
parent chatter without changing production scheduling or filtering. GitHub's
formal review list is empty; these external reviews are not GitHub approvals.
This closeout records acceptance and native automated proof, without adding a
new manual visual-test claim.

| Evidence revision | Rust CI | Linux passed/skipped | macOS passed/skipped | Windows passed/skipped |
| --- | --- | --- | --- | --- |
| Final feature head `ab69db1` | [41288291844](https://github.com/seapagan/terminal-file-manager/actions/runs/41288291844) | 848/2 | 825/2 | 794/3 |
| Merge commit `aebd41f` | [41289189940](https://github.com/seapagan/terminal-file-manager/actions/runs/41289189940) | 848/2 | 825/2 | 794/3 |

Both revisions passed all five Actions workflows, native doctests, exact MSRV
1.95.0, source quality, dependency/workflow policy, strict source packaging and
combined coverage. The feature head passed all **19 checks**, including Codacy
static analysis, diff coverage and coverage variation. Its
[Codacy summary](https://github.com/seapagan/terminal-file-manager/pull/8#issuecomment-6542471104)
identifies `ab69db1`, zero new issues, **98.28% diff coverage** and **+0.27
percentage points** coverage variation. The post-merge push has **14 successful
checks and two skipped PR-only reporting jobs**; it has no Codacy check records.
These merge-commit results were retrieved independently of the feature-head
results. Neither set establishes hosted verification for this documentation edit.

## Lizard 1.24.3 QC maintenance accepted and merged — 1 November 2026

After PM3-04, the maintainer merged
[PR #9](https://github.com/seapagan/terminal-file-manager/pull/9) at
**11:43:08 UTC** as
[`595ae5ddb4f8a38261f27ca8f03fa58a5767a775`](https://github.com/seapagan/terminal-file-manager/commit/595ae5ddb4f8a38261f27ca8f03fa58a5767a775).
The final GPG-signed/Signed-off-by maintenance head was
[`66a889728d3f851ef5218f97723d8bce91601862`](https://github.com/seapagan/terminal-file-manager/commit/66a889728d3f851ef5218f97723d8bce91601862).
This maintenance sits between PM3-04 and PM3-05; it adds no PM3-05 functionality.

The tooling and scanner fixtures now agree on **Lizard 1.24.3**, including
corrected Rust match-arm and Python f-string counting. Scoped complexity
remediation preserved behaviour, safety checks and cross-platform contracts.
The limits remain **CCN 10 / function NLOC 50 / parameters 8 / file NLOC 500**,
with metric exceedances advisory and scanner-integrity failures fatal. The
scanner, suppressions, thresholds and dependency policy retain their contracts.

Claude's eight review findings received these dispositions:

| Finding | Final disposition |
| --- | --- |
| #1 action dispatch | Exhaustive final `Action` match; routing precedence preserved. Dispatch/application/pane CCN 6/10/10. |
| #2 named colours | One exhaustive mapping without the separate bright-variant classification; CCN 9. |
| #3 entry indicators | Exhaustive `EntryKind` match with explicit file/link helpers; CCN 9, helpers 2. |
| #4 settings grouping | Retained. |
| #5 relative time | Typed units and shared duration buckets; past/future wording and boundaries preserved; maximum CCN 7. |
| #6 zero-scroll sentinel | Retained as harmless. |
| #7 movement ownership | Retained in `scroll.rs`. |
| #8 documentation | Deferred during code correction; reconciled by this documentation closeout after merge. |

The final source-quality report retains **13 known Rust function-NLOC parser
artefacts**, with no CCN, parameter or file-NLOC exceedance. Preserve these
individual dispositions; do not reshape valid source or add suppressions to
silence them. The final reports identify:

| Source and reported function | Reported NLOC / limit |
| --- | --- |
| `src/browser/operations/reconciliation_summary_tests.rs` — `queued_and_running_reconciliation_distinguishes_previous_results_until_finish` | 177/50 |
| `src/browser/operations/tests.rs` — `open_delete_retry` | 128/50 |
| `src/input/pattern.rs` — `shortcut_target` | 154/50 |
| `src/permissions.rs` — `file_type` | 55/50 |
| `src/ui/operations/layout.rs` — `guard_approval` | 65/50 |
| `src/ui/operations/layout_tests.rs` — `assert_jobs_regions` | 239/50 |
| `tests/conflict_controls.rs` — `unavailable_choices_are_visible_inert_and_skipped_by_arrow_navigation` | 345/50 |
| `tests/dialog_scrolling.rs` — `assert_clipped_delete_blocked` | 77/50 |
| `tests/jobs_presentation.rs` — `evidence_toggle_is_reversible_and_keeps_each_receipt_and_full_source` | 270/50 |
| `tests/operation_controls/lifecycle.rs` — `cancel_then_exit_waits_for_acknowledgement_and_return_abandons_exit_intent` | 88/50 |
| `tests/operation_controls/preview.rs` — `changed_destructive_scope_cancels_the_old_preview_before_replacing_it` | 94/50 |
| `tests/operation_incidents.rs` — `active_workers_must_acknowledge_stop_before_incident_exit_is_available` | 113/50 |
| `tests/operation_ui.rs` — `conflict_disables_unsafe_choices_and_formats_optional_metadata` | 244/50 |

| Evidence revision | Rust CI | Linux passed/skipped | macOS passed/skipped | Windows passed/skipped |
| --- | --- | --- | --- | --- |
| Final maintenance head `66a8897` | [41300979276](https://github.com/seapagan/terminal-file-manager/actions/runs/41300979276) | 861/2 | 838/2 | 806/3 |
| Merge commit `595ae5d` | [41303122034](https://github.com/seapagan/terminal-file-manager/actions/runs/41303122034) | 861/2 | 838/2 | 806/3 |

Both revisions passed all five Actions workflows, native doctests, exact MSRV
1.95.0, source quality, dependency/workflow policy, strict source packaging and
combined coverage. The maintenance head passed all **19 checks**, including all
three Codacy checks. Its
[Codacy summary](https://github.com/seapagan/terminal-file-manager/pull/9#issuecomment-6555686949)
identifies `66a8897`, zero new issues, **96.93% diff coverage** and **+0.05
percentage points** variation. Codacy's aggregate complexity/duplication metrics
are separate from per-function Lizard limits. GitHub has no formal review
approvals. The post-merge push has **14 successful checks and two skipped PR-only
reporting jobs**, with no Codacy check records; its results were retrieved
independently of the maintenance-head results.

Inherited Node `DEP0005` artifact-download and Codacy JGit file-matching warnings
remain nonblocking; the native coverage merge and uploader succeeded. These
records do not claim hosted verification of this later documentation commit.
Earlier 1.23.0 checkpoints below remain historical; 1.24.3 and the 13 artefacts
above define the current tooling disposition.

## PM3-03 accepted and merged — 31 October 2026

The maintainer merged [PR #7](https://github.com/seapagan/terminal-file-manager/pull/7)
at 07:49:24 UTC as
[`35ad78d`](https://github.com/seapagan/terminal-file-manager/commit/35ad78dcd03b595741e9bf3e4582b87efd961eb5).
The final feature head was GPG-signed/Signed-off-by
[`709e8a0`](https://github.com/seapagan/terminal-file-manager/commit/709e8a0220a5fc00d34aecd7fa13e9731ab31323).
At that checkpoint, local empty-file creation was complete and PM3-04 Help was
ready for a separate assignment; that closeout did not authorise implementation.

Independent external AI cold reviews ran in sequence: **Codex → DeepSeek →
Claude**. Codex returned zero findings. DeepSeek identified two minor focus defects:
a failed ordinary refresh lost pending creation focus, and successful Create File
retries omitted focus registration. Both received fixes and regressions. Claude's
third review findings were validated and dispositioned; confirmed fixes shipped,
while investigation found no behavioural defect warranting the proposed
creation-state or revision-counter refactors. These reviews were not formal
GitHub approval records.

The maintainer tested Create File on Linux, accepted its functionality and modal
appearance/behaviour, inspected and accepted the compact footer, then authorised
and completed the merge after remediation and green checks. Linux received
maintainer functional and visual acceptance. macOS and Windows received native
automated verification without manual visual acceptance.

[Final feature-head Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/41181351150)
passed on all three native hosts:

| Host | Tests passed | Established skips |
| --- | --- | --- |
| Linux | 746 | 2 |
| macOS | 723 | 2 |
| Windows | 693 | 3 |

Each host passed one doctest. Exact MSRV, combined coverage and all five
feature-head workflows passed; all 19 PR checks passed, including Codacy static
analysis, diff coverage and coverage variation. The final Linux
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed in 99.53s, including coverage
and mandatory xwin check/Clippy/build. Clean `cargo make verify-postcommit`
passed in 52.33s, including the full Rust 1.95.0 MSRV gate and strict packages
under Rust 1.95.0 and 1.99.0. These results belong to the feature head, not a
new verification run on the merge commit or this documentation edit.

Review corrections restored 80-column Info rendering and click dispatch, clear
Windows filename errors and originating-pane focus on Jobs retries. Native
Windows tests proved that `CLOCK$`, `COM0`, `LPT0` and console-name extensions
create regular files; bare `CONIN$` and `CONOUT$` are rejected. Permission-denial
tests now skip root and restore permissions during unwinding. Actual root
execution was unavailable because sudo required authentication. Investigations
of creation-state ordering and the shared revision found no behavioural defect;
regressions cover deferred refresh and pattern-preview caching without a refactor.

Fourteen baseline complexity advisories remain, along with inherited Node
DEP0005 and Codacy JGit reporting warnings. The unchanged Windows metadata-viewport
test failed on an intermediate head and passed on the final head; its intermittent
cause remains unresolved; no diagnosis or fix is claimed. The Linux acceptance
above comes from the maintainer's confirmation, not an inference from CI or the
merge. Earlier checkpoints below retain their historical status.

## PM3-02 accepted and merged — 30 October 2026

[PR #6](https://github.com/seapagan/terminal-file-manager/pull/6) merged at
19:38:40 UTC as
[`e65b9bec`](https://github.com/seapagan/terminal-file-manager/commit/e65b9bec45bc1c4900578cffd6135f4f35a7cddd).
The final reviewed feature head was GPG-signed/Signed-off-by
[`f6055f4`](https://github.com/seapagan/terminal-file-manager/commit/f6055f4ce066e2584c9d158f97c5a81d2d5e73bf).
Pattern selection and the consistent `[*]` marked-row cue are accepted.

The maintainer confirms three independent serial cold AI reviews: Codex,
DeepSeek, then Claude/GLM, with agreed findings corrected or dispositioned.
These were external review sessions, not formal GitHub review approvals.
The maintainer visually and functionally accepted the remediated feature on
Linux. Windows and macOS acceptance rests on native automated tests; neither
received manual visual acceptance.

[Final feature-head Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/41112374378)
passed 725 Linux, 702 macOS and 671 Windows tests, with 2/2/3 established skips
respectively, plus a doctest on each host. Both short Windows ConPTY smoke tests,
Linux/macOS bracketed-paste recovery, cross-platform model/controller rejection
of oversized edits, exact MSRV 1.95.0 and combined coverage passed. All five
feature-head workflows and 19 checks passed. The final test-only correction
separated the 4,096-byte contract from the excessive Windows key replay.

Fourteen function-NLOC advisories remain; `shortcut` has a confirmed parser span
misattribution. Other advisories retain their existing dispositions. Node and
Codacy JGit reporting warnings remain nonblocking. The earlier macOS watcher
failure passed at the final head without a watcher change; its cause remains
unresolved. Earlier checkpoints below retain their historical status.

## PM3-01 local conflict clarity and failure feedback — 27 October 2026

Apply-to-All uses a neutral On/Off label and modifies the actual submitted
decision. Small terminals disable Replace/Newer when the measured comparison
cannot fit. Special-object selections use neutral entry counts. Width regressions
check the measured outer rectangle and rendered borders, including expansion,
terminal limits, middle-elision and the stacked/column transition.

Native fixtures cover same-folder Copy/Move, directory overlap, hard-link and
parent aliases, native case handling and valid renamed/Keep both outputs.
Rendered/input regressions cover immediate reasons, grouped exact causes, mixed
counts, uncertainty, full Evidence, disabled decisions and safe defaults.
The ignored controller records current commands, outcomes and disposable visual
fixtures. PM3-01 remains Review pending physical visual acceptance.

## PM3-01 local conflict comparison — 26 October 2026

Conflict dialogs now compare Incoming with Existing using semantic label/value
rows, one meaningful lexical root and relative, width-aware paths. Wide layouts
use columns; narrow layouts stack and scroll. Compact UTC dates omit fractions;
newer direction uses the full recorded timestamps and distinguishes sub-second
differences. Default output omits object IDs. Skip starts selected, unavailable
choices remain visible and inert, and arrows skip them. All Off/On retains
current-job/type-pair scope; Enter and Esc keep their decision meanings.

Final Linux native and instrumented suites passed **634 tests**, with two
established child-entry skips, plus one doctest. Strict Clippy/maintainability,
Rust docs/builds, xwin and independent security/workflow checks passed. Strict
`verify`/`msrv` aggregates stopped at dirty-package guards; interim
`cargo package --locked --allow-dirty` passed. Thirteen complexity advisories
remain, including Rust attribution spans; no threshold/suppression changed.
The ignored controller retains full evidence and fixture commands.

The maintainer's previously staged polish remains unchanged. Conflict changes
are local and unstaged. PM3-01 remains Review; physical visual acceptance and
native macOS/Windows execution remain pending. No Git delivery or independent
review occurred.

## PM3-01 local Jobs and preview correction — 25 October 2026

The local, uncommitted correction adds a 150 ms ASCII activity frame to pending
Trash/Delete previews, compact Jobs summaries and an explicit E Evidence/Summary
control. Jobs uses terminal-derived geometry with fixed history, safety and
action slots. Five successful top-level Trash entries fit at 80×24 without detail
scrolling. Source roots use shared component-aware elision; relative rows retain
native type markers and sizes. Evidence retains full source paths, separate
receipt targets, recovery records and recorded errors. Native identities stay in
the authoritative plan/results.

Deterministic tests verify all four spinner frames and boundary times, exactly
one changed buffer cell per animation step, unchanged geometry/hit regions,
and no animation after hiding, readiness, failure or cancellation. Jobs tests
cover 40×15, 80×24, 120×40 and 300×100 layouts, state/action changes, selection,
Summary/Evidence, scrolling, conflict Enter routing, foreign roots, invalid Unix
filename bytes and terminal-control escaping. The existing large-evidence test
still reaches its final record beyond 65,535 rows.

Rust 1.95.0 Linux native and coverage suites passed **611 tests**, with the two
established child entry points skipped and exercised through passing parents.
The doctest, strict Clippy, maintainability, Rust docs/builds, xwin check/Clippy/
build, dependency audit/deny, workflow/security and shell checks passed.
`cargo make verify` stopped at strict dirty-tree package-list validation;
`cargo make msrv` passed its non-package steps and stopped at strict packaging.
Neither aggregate passed. The authorised interim
`cargo package --locked --allow-dirty` passed. Ten Lizard advisories remain,
including a new whole-file parsing misattribution in `jobs_presentation.rs`;
its isolated toggle test measures 32 lines. No new production hotspot,
dependency, suppression or QC-policy change was introduced.

The ignored controller holds complete commands, logs and fixture instructions.
Physical visual acceptance and native macOS/Windows execution remain pending.
PM3-01 remains Review; this checkpoint includes no staging, commit or PR action.

## PM3-01 shared modal source checkpoint — 25 October 2026

Operation overlays and floating metadata use the same measured, padded shell
and centred action geometry. Structured source/result rows retain lexical native
operands, display useful common roots and keep right-aligned binary sizes whole.
M2 controllers retain preview readiness, explicit T/D confirmation, conflict
eligibility and the typed ACKNOWLEDGE/F10 incident-exit protocol. The metadata
sidebar retains its docked layout, shared cache and field formatting. Popup
keyboard input no longer marks, navigates or opens operations behind the overlay.

New TestBackend and input regressions cover 20/40/80/120-cell layouts, tiny
heights, Unicode/graphemes, escaped controls/bidi, fixed actions, centred hit
regions, safe preset defaults, disabled actions, destructive/focused styling,
metadata focus and successive open/resize/close frames. The Jobs stress fixture
still reaches its final result beyond 65,535 rows using long diagnostics now
that filenames truncate. Existing M2 safety and PTY lifecycle regressions remain.

Local Linux native and instrumented suites passed 577 tests, with the two
established child-entry skips. Linux xwin check, Clippy and build passed;
this is compilation evidence, not native Windows execution. Native macOS/Windows
and hosted acceptance remain pending at this source checkpoint. No manual visual
smoke check or release rehearsal was performed. The ignored work controller
records subsequent clean-tree and hosted evidence for the delivered commit.

## Windows manual-refresh decision — 25 October 2026

Windows now requires explicit `r` refresh or navigation. It creates no directory
watch owner, periodic listing, reconciliation timer or watcher-unavailable retry.
Hidden panes retain their last listing. Linux/macOS retain native automatic
notifications, debounce, recovery and 30-second reconciliation; `r` works on
every platform. M2 still validates selected objects and destinations independently
of displayed snapshots.

The maintainer rejected buffered candidate `f85fd78` after
[native Windows run 40178904166](https://github.com/seapagan/terminal-file-manager/actions/runs/40178904166):
directory records returned 3-byte sizes where fresh file inspection returned
35 bytes for both changed hard links and flushed open writers. The hard-link
timestamps were stale despite matching IDs and creation stamps. A third ACL
fixture failed to establish denial even for the original backend; its failure
does not justify an access-bypass claim or weaker assertions.

Signed revert `18fffdf` restores the tracked tree exactly to accepted polling
checkpoint `19e1951`; its unchanged clean Rust 1.95.0 full gate passed in 60.11 s,
including mandatory xwin. The signed
[polling performance report](https://github.com/seapagan/terminal-file-manager/blob/a8b205564ba6c2af272a271f719bdf6e4b2b8caa/research/windows-polling-report.md)
measured substantial release CPU at 2,000/10,000 entries. Native watchers blocked
ancestor renames; polling avoided persistent handles but repeatedly enumerated
large directories. Those findings explain the manual policy.

The ignored local archive
`specs/windows-refresh-investigations-2026-10/FULL_REPORT.md` preserves raw
experiments, failed approaches, exact sources, hosted artifacts and limitations.
Future agents must consult it before revisiting Windows auto-refresh. The
historical checkpoints below retain their original scope.

Signed manual-policy commit `d13e521` passed the unchanged clean Rust 1.95.0
full gate in 60.85 s, including xwin; infrastructure checks passed in 11.66 s.
[Native run 40182448012](https://github.com/seapagan/terminal-file-manager/actions/runs/40182448012)
passed Linux 520, macOS 499 and Windows 481 tests, with two established child-entry
skips per platform. Windows passed the original parent-rename regression,
current/parent/grandparent recovery, deleted/reused paths, navigation and stale
generations, independent hidden panes, surviving marks, frozen/stale Copy refusal
and real `r` input with ConPTY restoration/re-entry. External changes remained
absent before deliberate refresh. Controlled-clock tests also prove no scheduled
listing or retry through 3,600 seconds.
All five ordinary workflows and Codacy static analysis passed; three-platform
coverage merged successfully and its Codacy upload/final notification succeeded.
The four existing complexity advisories remain in unchanged functions.

The same run measured the actual release TUI, Rust 1.99.0, on Windows Server 2025
build 26100. Binary SHA-256:
`bb9e40a711414cc1289e5fb875680838e33467eb35f90c26f1c445a57acaa8cd`.
One visible pane used identical left/right paths; each size had one settled sample
after four seconds of warm-up. CPU is process user+kernel time divided by wall
time; 100% means one logical core.

| Entries | Sample wall | CPU / one-core % | RSS before → after | Handles | `r` to render and exit |
| --- | --- | --- | --- | --- | --- |
| 2,000 | 30.340 s | 343.75 ms / 1.13% | 12,222,464 → 12,140,544 B | 116 → 115 | 135.6 ms |
| 10,000 | 30.324 s | 406.25 ms / 1.34% | 21,745,664 → 21,651,456 B | 110 → 109 | 437.8 ms |

The historical polling report measured 17.12% / 71.66% median for this layout,
with three samples per size. Different hosts/toolchains prevent a same-host speedup
claim. The current check is proportionate idle evidence, not another performance
matrix. The model had zero idle scan starts for both panes, no pending work, and
at most two active lanes during deliberate refresh. Three explicit model updates
took 136.6–142.0 ms at 2k and 629.4–651.1 ms at 10k; final continuous-writer state
converged after explicit refresh. Debug/coverage samples remain separately labelled
in the archived log. Windows 11 desktop, UNC/SMB, ReFS and slow/offline mounts were
not newly verified. Deliberate enumeration still uses transient handles; idle
rename success does not prove freedom from contention during an active scan.

## Windows polling: native acceptance, 24 October 2026

Signed implementation `944c83f` uses intentional two-second reconciliation on
Windows. Linux/macOS retain native `notify`, 200 ms debounce, one-second sustained
scan spacing and 30-second reconciliation. Windows creates no native watch owner
or failure/recovery loop. Both panes use the existing bounded listing lanes,
generation checks and directory identity validation. Overdue polls defer behind
in-flight listings and navigation. Unchanged, identity-verified selected directory
counts survive no-op polls; manual refresh, replacement and errors invalidate old
results. Counts remain on-demand snapshots, not live recursive totals.

The unchanged clean `RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed in 49.06 s,
including exact MSRV, packaging, security, coverage and mandatory Linux xwin.
`cargo make verify-infra` passed in 16.25 s. The completed-tree gate first reached
Cargo's strict uncommitted-source rejection; the approved interim 188-file package,
signed commit and immediate clean full gate completed that sequence. Four
historical complexity advisories remain; no new exception or suppression was added.

[Native CI at 944c83f](https://github.com/seapagan/terminal-file-manager/actions/runs/40128806190)
passed Linux 519, macOS 498 and Windows 479 tests, with the two existing terminal
child-entry skips on each platform. The original parent-rename regression passed
unchanged. Current-directory and grandparent renames, deletion/path reuse,
explicit reopening, mark/approval safety, navigation during polling, manual
refresh, read/sibling cadence and ConPTY refresh without input all passed.
Deterministic tests additionally cover concealed-pane updates, no warning/recovery
loop, held-listing deferral, bounded catch-up and stale generations. Frozen M2
operands and operation-time validation remain covered by the native suites.
The previous Windows failure is closed by these native results, not reclassified.

All five ordinary workflows passed at that implementation head. Combined native
LLVM/LCOV coverage merged successfully and was reported to Codacy; static
analysis, diff coverage and coverage variation checks passed. The draft PR remains
unmerged. Historical checkpoints below describe their original evidence only.

### Owned Windows polling measurements

The actual `windows-2025` host was Windows Server 2025, image
`windows-2025-vs2026` version `20261021.278.1`. The existing workflow executed
`cargo llvm-cov nextest --all-targets --all-features --locked --no-fail-fast
--remap-path-prefix --lcov --output-path=coverage-windows.lcov`, followed by the
JSON report. Successful Nextest logs retain the measurement output. These are
instrumented debug observations, not release-build benchmarks or visibility SLAs.

| Observation | 2,000 entries | 10,000 entries |
| --- | --- | --- |
| Per-pane scan starts | 2.001–2.014 s apart | 2.000–2.013 s apart |
| Listing completion, including collection delay | 131–169 ms | 645–776 ms |
| Three isolated changes, both-pane model visibility | 1.041 / 1.996 / 2.017 s | 1.683 / 2.034 / 1.978 s |
| Sustained writer, final model convergence | 196 writes; 1.985 s | 193 writes; 1.937 s |
| Peak active / pending listing lanes | 2 / 0 | 2 / 0 |
| Fresh manual listing, exact model agreement | 86.97 ms | 436.78 ms |
| Idle model CPU / sampled wall interval | 875 ms / 6.557 s | 4,234 ms / 6.833 s |
| Idle TUI CPU / sampled wall interval | 641 ms / 4.530 s | 2,938 ms / 4.584 s |
| Idle TUI working set, before → after | 14,196,736 → 14,893,056 bytes | 24,711,168 → 26,066,944 bytes |
| Idle TUI handles, before → after | 110 → 110 | 110 → 109 |
| External create, TUI render **and exit** | 1.415 s | 1.985 s |

Each size recorded three idle listings per pane in approximately 6.2–6.5 seconds,
then isolated changes and continuous writes. Both installed snapshots matched a
fresh manual listing, including final size and modification time. No overlap,
pending backlog or repeated cancellation occurred. The 10,000-entry TUI sample
used approximately 64% of one core; polling cost is material, even though scans
finished within the approved interval. Release-build and longer load/idle
benchmarks remain useful future performance evidence; no slower cadence was
silently substituted.

After model shutdown, handle counts returned to their respective pre-runtime
baselines (99 and 102). The native cases renamed current/parent/grandparent while
polling remained enabled and idle listing lanes had drained; teardown allowed
another rename, fixture cleanup and terminal re-entry. This proves absence of a
persistent polling watch-handle obstruction in the owned topology, not immunity
from brief ordinary enumeration handles racing another operation. Allocator
working-set retention is not claimed to be a leak or a fixed memory bound.
Windows 11 desktop, UNC/network mounts and unusually slow/unavailable mounts were
not performance-tested. The deferred notification investigation in TODO retains
its broader native path, mount, lifecycle and platform requirements.

## Live local refresh: implementation checkpoint, 24 October 2026

The first post-M2 feature adds native nonrecursive subscriptions for both local
panes, ordinary refresh intents, 200 ms debounce, one-second sustained scan
spacing, post-registration catch-up and unconditional 30-second reconciliation.
Errors retain the last good view; native registration retries back off from one
to 30 seconds while two-second fallback reconciliation remains available.

Local Linux `RUSTUP_TOOLCHAIN=1.95.0 cargo make test` passed 509 tests, with two
intentional child-entry skips exercised by their parent terminal tests.
Regressions cover scheduler deadlines, late dirty state, silent watches,
failure/recovery, stale subscriptions, navigation, physical directory replacement,
marks, deep cursor recovery, metadata scroll and stale metadata/count results.
Native cases exercise create/write/rename/delete, permissions, parent rename,
symlink spelling, registration failure/retry, read-event and sibling filtering,
bounded bursts and clean owner shutdown. PTY tests show automatic rendering
without input and successful terminal re-entry. An active Copy conflict supplies
a deterministic boundary for external changes while the frozen job remains live.

The pinned `notify` 8.2.0 graph passes `cargo make audit` and `cargo make deny`.
The maintainer approved CC0-1.0 and ISC in the normal licence allowlist and the
exact `windows-sys =0.60.2` duplicate exception. Other policy remains unchanged.
ISC notices accompany the Cargo source package and the README in binary archives.
The exact stable crate lacks `EventKindMask`; access-event exclusion occurs in
TFM's adapter rather than an unavailable backend configuration API.

Linux xwin check/Clippy/build and `cargo make verify-infra` passed at development
checkpoints. The unmodified full gate passed native Rust/static/build checks and
stopped at Cargo's clean-source package requirement on the uncommitted tree.
The exact-MSRV aggregate likewise reached that packaging boundary. These results
are interim evidence; clean-tree full verification and hosted Linux/macOS/Windows,
Codacy and combined coverage remain delivery gates. Four historical complexity
advisories remain; changed functions introduce no new threshold exceptions.

Single-workstation Linux measurements: an isolated create appeared in the
2,000-row release TUI in 233 ms; a 1,000-file burst converged in 1.011 s with one
scan per pane, peak two active listing lanes and zero pending lanes. A fresh
1,000-row manual listing took 1.34 ms and matched both installed snapshots.
Latest-only registration/rebinding took 0.259 ms and owner shutdown after recovery
took 0.129 ms in separate native fixtures. These observations do not guarantee
kernel notification or completed-scan deadlines.

After warmup, a two-second idle release-TUI sample used 0.15 CPU seconds versus
0.13 on the exported merged-main baseline; neither emitted terminal output.
Watch-owner threads accumulated no measurable CPU ticks. Feature RSS stayed at
9.35 MiB during the sample, versus 7.49 MiB for the baseline. These short samples
include the existing UI polling cost and do not establish a general benchmark.

No network mount, UNC server, or interactive GNOME Terminal/Ptyxis/Ghostty/Zellij
session was tested locally. Native notifications remain best effort; periodic
enumeration provides eventual reconciliation where enumeration succeeds. A
stalled filesystem syscall can delay its background owner's resource release;
UI shutdown does not wait for it. SFTP refresh remains separate M3 scope.

The first draft-PR run at `9dd9d5c` passed policy, security, packaging, advisory
quality and Codacy static analysis with zero new issues. Native CI stopped before
tests because Rust 1.99 deprecates `AtomicU8::fetch_update`; the exact Rust 1.95
job passed. A compatible compare-and-exchange loop preserves the same bounded
signal state. Local Rust 1.99 Clippy and all 511 native tests pass after that
correction, including concurrent publication, backend overflow/error and recovery regressions. Native
macOS/Windows execution and combined coverage still require the new-head run.

Review also reproduced immediate directory inode reuse in an owned Linux fixture.
The listing adapter now compares available creation stamps as well as canonical
path and native object ID before accepting the result of enumeration. A focused
regression rejects a recycled ID with a changed creation stamp; ordinary
directory length/mtime changes remain valid. Existing M2 operation-time guards
remain unchanged; no destructive-operation bypass was demonstrated.

At `05e53ef`, hosted Linux passed 511 tests and macOS passed 490; each ran the
watch and PTY regressions with two intentional child-entry skips. Windows ran
467 tests: 466 passed and the parent-directory rename case failed with access
denied while a descendant watch handle remained open. The native Windows policy
requires a maintainer decision before acceptance; the failing regression remains
intact. Combined coverage could not run after that failure.

The nonpublishing [eight-target rehearsal](https://github.com/seapagan/terminal-file-manager/actions/runs/40112763161)
passed at that same code/dependency checkpoint: GNU glibc-cap and static MUSL
checks, Intel/ARM Mach-O and Windows x64/ARM64 PE checks, native installer
regressions, actual-archive installation and complete inventory validation.
This proves that checkpoint's builds and distribution compatibility; it does not
replace the pending Windows watch-policy acceptance or certify a public release.

### Independent verification checkpoint at `2738df5`

The creation-stamp correction has two deterministic regressions: recycled native
object IDs with different creation stamps invalidate directory continuity, while
ordinary directory length/mtime activity preserves it. All three feature commits
have valid GPG signatures and Signed-off-by trailers.

The unchanged clean Linux `RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed in
49.81 seconds, then passed again in 48.49 seconds during the Windows-policy
investigation. The latter run followed an identical elevated retry after three
restricted-environment test failures. Both successful runs include 513 native
tests, exact MSRV, clean source packaging, audit/deny, coverage and mandatory
Windows MSVC xwin check/Clippy/build. Two intentional child-entry skips remain.
The earlier infrastructure verification still applies to the unchanged harness.
Four historical Lizard advisories remain; this feature adds no threshold or
suppression exception.

At this runtime checkpoint, [hosted Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/40114194104)
passed 513 Linux and 492 macOS tests. Windows ran 469: 468 passed and the existing
ancestor-rename regression failed with `AccessDenied` while the native watch was
active. Each platform reports two intentional child-entry skips. The other four
ordinary workflows and Codacy static analysis passed; combined coverage was
skipped after the Windows failure. New combined coverage acceptance remains
outstanding. The draft PR remains unmerged, and Windows policy remains undecided.

A corrected release-TUI collector aggregates threads with duplicate names.
Its owned 2,000-file fixture measured 233.87 ms isolated-change visibility;
2.008 seconds of idle browsing used 0.12 CPU seconds, emitted zero terminal
bytes and retained 9,244,672 bytes of RSS. Watch owners and the notification
backend accumulated zero measurable CPU ticks; the two watch owners recorded
40 context switches combined. These values supersede the earlier feature idle
sample above. The separately measured baseline remains 0.13 CPU seconds and
7.49 MiB RSS; short samples do not establish a general performance comparison.

A separate native Linux coordinator/worker probe used a debug build and 2,000
rows. An external writer made 666 updates over 3.401 seconds. Both panes started
four scans at 1.009, 2.017, 3.024 and 4.027 seconds, with 1.003–1.008 seconds
between starts. Peak listing occupancy was two active lanes and zero pending;
both snapshots matched a fresh manual listing after the final write. Final
catch-up took 642 ms; that manual listing took 4.31 ms. This measures sustained
native scheduling separately from the earlier finite 1,000-file burst and the
release-TUI latency sample. It does not establish Windows Shell-notification
performance or network-filesystem behaviour.

The [eight-target rehearsal at `2738df5`](https://github.com/seapagan/terminal-file-manager/actions/runs/40116517330)
passed preparation, all eight native build jobs and complete inventory checks.
Logs confirm GNU glibc 2.28 limits, static MUSL checks, Mach-O/PE validation,
native installer regressions and actual-archive installation. Windows x64 and
ARM64 each ran PowerShell 5.1 and 7 security/installer cases without native skips.
This closes build/distribution compatibility for the current runtime sources;
the failing Windows watcher gate and combined coverage remain outstanding.

## Current status and evidence

M0's engineering foundation is complete at the accepted checkpoints below. The
application includes the M1 local browser and completed M2 local operations.
The maintainer merged M1 in [PR #2](https://github.com/seapagan/terminal-file-manager/pull/2)
on 18 October 2026 and M2 in [PR #3](https://github.com/seapagan/terminal-file-manager/pull/3)
on 24 October 2026. Local live refresh is complete through PR #4, with Windows
manual refresh, and PM3-01 through PM3-06 are merged. The PR #11/#12 follow-ups
and PR #13 navigation closeout are recorded above. PM3-07 OS path copy is complete
and merged through PR #14 at `7e55683`; its final review dispositions and feature/
merge evidence appear above. M2 local operations are accepted. M3-GATE closed on
12 November 2026. Windows polish and the local Trash confirmation work shipped
before M3. See the [pre-M3 baseline](#pre-m3-baseline--26-november-2026).
The maintainer accepted and merged M3 SSH/SFTP in
[PR #21](#m3-accepted-and-merged--8-december-2026). M4–M8 cover the remaining
application and release work. Genuine direct SSH-to-SSH transfer remains post-v1.

| Checkpoint | Completed proof |
| --- | --- |
| M0-S: feasibility | [Selected dependency graph](m0-dependency-feasibility.md) built and ran on all eight native targets at `1cf5408`, [run 38163834667](https://github.com/seapagan/terminal-file-manager/actions/runs/38163834667) |
| M0-B: CLI and quality foundation | Native Linux/macOS/Windows Rust, exact MSRV, package and policy checks; [Rust CI at `67a25ac`](https://github.com/seapagan/terminal-file-manager/actions/runs/38783314282) and [manual Python support CI at `b3c31aa`](https://github.com/seapagan/terminal-file-manager/actions/runs/38625636018) |
| M0-C: distribution and installers | Eight minimal-binary builds, ABI/object checks, real-archive installer acceptance and the sixteen-file aggregate at `b3c31aa`, [run 38625643530](https://github.com/seapagan/terminal-file-manager/actions/runs/38625643530) |
| M0-D: delivery and hosted proof | Signed foundation delivery and hosted acceptance; [PR #1](https://github.com/seapagan/terminal-file-manager/pull/1) retains the review history. Merged into main at `c84557a`; publication remains separately authorized |

The eight-target rehearsal passed on 2026-10-14. It covered both Linux
architectures with GNU and MUSL, both macOS architectures, and Windows x64/ARM64
with PowerShell 5.1 and 7. The later `f45dda8` rehearsal recorded above is a
separate intermediate checkpoint. Neither run certifies the final PR #12 head
or future release artifacts.

## M1 implementation and current proof

At M1 closure, the browser supported cwd/explicit-path startup, two independent
session panes, width- and cached-content-based columns, single/dual/sidebar
restoration, all local sort/grouping modes, hidden/ignore/filter policies,
visible-only marks and counts, session history, metadata popup/sidebar and
cancellable on-demand totals. File mutations, SSH, viewer/editor and automatic
launching were outside that checkpoint. Preference persistence was lazy and
atomic. At that checkpoint, `-2`, two explicit paths or `two_panes = true`
requested dual startup. Navigation-session restoration was opt-in. `Q` saved
both locations and the layout and quit. Ordinary quit preserved the saved
session. Shell cwd handoff was still future work.

### M1 closure checkpoint, 18 October 2026

PR #2 merged at `0ea80f185dc9adad2385304c0dfc404a22236b02`, with final branch
head `6a755883ac3308e87eee6d6ee8f4dfedff0b7888`. Its five final workflows
succeeded: [Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39130775083),
[Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/39130775084),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/39130775085),
[Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/39130775088)
and [Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/39130775109).
Native suites passed **Linux 284 / macOS 280 / Windows 272**. Each host reported
one intentional skipped `terminal_child` entry point, exercised by its parent
restoration tests through PTY/ConPTY.

The maintainer's final local record reports unchanged clean-tree
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` success, including exact MSRV,
package/security/static/maintainability/coverage gates and mandatory Linux xwin
check/Clippy/build. Xwin supplies cross-build evidence, not native Windows
execution. Final Codacy static analysis and diff coverage succeeded; the
maintainer accepted coverage variation of −3.0% against the −1.0% target.
At that M1 checkpoint, Lizard 1.23.0's `permissions::file_type` 55/50 result
was an accepted parser false positive. No threshold, scanner or dependency-policy
exception changes follow from this record; see [provenance](provenance.md).

These results belong to the final M1 head. On 19 October, upstream `main` was
checked at `10a2682c72de5c6428ae911ea07194d994b6822a`, the README rewrite dated
18 October in Git. Neither that documentation commit nor this reconciliation
constitutes a fresh foreign-native or hosted run.

### Early execution checkpoint, 16 October 2026

Local Linux `cargo make verify` at `d59281b` passed exact Rust 1.95.0,
package/source/security gates, Ruff/mypy/static support checks, strict Rust
maintainability, Lizard 1.23.0 and compulsory xwin check/Clippy/build. Its
44 passed native cases and one owned child-entry skip describe that early
checkpoint only; the final M1 counts above supersede them for closure.

| Evidence | Scope and limits |
| --- | --- |
| State/input/TestBackend | Independent panes/history, visible/excluded marks, empty filter results, stale list/metadata/totals rejection, configurable keys/mouse, 1–200-column Unicode/control-name/monochrome rendering |
| Linux filesystem | Natural and other sorts, nested/global/linked-worktree ignore refresh/precedence, invalid-byte identity, links/broken links/modes, no-follow cancelled/incomplete/overflow totals |
| Native Linux PTY | Real cwd/explicit-path executable, file non-launch, simultaneous resize/input, quit, returned-error and unwind restoration, paired alternate/mouse/paste/keyboard modes |
| Windows source/cross-build | Hidden attributes, junction/broken target/trailing separator, symlink/native-ID replacement, failed queries and lossless native UTF-16/drive/UNC normalization regressions compile under xwin; this is not native execution |
| Hosted native acceptance | Existing Linux/macOS/Windows jobs run the real application tests and native PTY/ConPTY; final results at `6a75588` are recorded above; configuration and cross-compilation alone do not establish execution |

The native Linux PTY check exercised the real executable with an owned fixture:
listing files, toggling dual panes, opening help and quitting.

### Early local coverage and complexity checkpoint, 16 October 2026

The early Linux production coverage record after the reviewed fixes was 1,720/2,052
lines (83.82%), 198/231 functions (85.71%) and 2,679/3,264 regions (82.08%).
LLVM supplied no branch data. This is native Linux evidence, not combined
coverage or proof of Windows-only paths. No new coverage floor was introduced.

At that early checkpoint, exact Lizard 1.23.0 reported no advisory findings under
10/50/8/500 across the maintained Rust/Python sources and tests. Rust maxima
were CCN 10, function NLOC
49, parameters 6 and file NCSS 363. Strict Clippy maintainability passed.
These historical maxima do not describe the final M1 source; its accepted
Lizard anomaly and observed Codacy dispositions are recorded above.

### Measured M1 baseline — 16 October 2026

Measurements used a Linux x86_64 host (kernel 7.0.0-38, glibc 2.43), local warm
filesystem and unoptimized builds; fixture creation is excluded. The listing /
filter measurements use Rust 1.95.0 with the reviewed refresh/sort fixes. Startup
uses the unchanged terminal path measured with Rust 1.99.0 at `d59281b`. These are descriptive measurements, not acceptance thresholds or
macOS/Windows/remote-heavy workload proof.

| Operation | Five-sample median | Observed range |
| --- | --- | --- |
| Snapshot/lstat/ignore, 10,000 owned regular files | 19.440 ms | 19.057–20.871 ms |
| Install + natural sort + visible working set, same files | 7.755 ms | 7.596–7.962 ms |
| Native fuzzy filter to one matching entry, same files | 2.315 ms | 2.303–2.352 ms |
| Spawn through first populated listing, native PTY / five entries | 6.039 ms | 5.078–6.505 ms |

The final-review cached-snapshot reproduction on Rust 1.95.0 measured marked
refresh at 2,875.378 ms before the fix and 18.305 ms after it (10,000 marked
entries; snapshot clone excluded). Reconciliation now makes one entries pass
with native-path hash lookups. Per-snapshot enumeration ordinals restore Unsorted
transitions independently of directory grouping, cursor or marks. Focused tests
also cover order replacement on refresh and missing/replaced/unavailable identity.

Listing/filter measurements call the actual public fs/app APIs, assert 10,000
entries before filtering and one afterward, over five fresh App instances.
Startup starts its timer before PTY fork/exec and stops when the listing marker
is observed. It includes terminal query responses; the owned config is absent.
No sleeps or external filesystem/network data are used. Numeric performance,
memory and subsystem coverage budgets remain a later reviewed decision.

Remaining acceptance distinctions: final native macOS/Windows suites include
PTY/ConPTY and applicable platform tests. UNC normalization/CLI identity tests
do not establish access to a live SMB server.
Representative real terminals/multiplexers, minimum OS versions, all eight
release artifacts and final shipping graph certification retain M7/M8 ownership.
M1 closure rests on the merged PR and its observed native/hosted evidence;
these later release and compatibility limits remain open.

### M0-S: feasibility decisions and limits

The selected-dependency probe established an embedded russh/ring and
byte-preserving Yazi SFTP direction. Production adoption still needs a maintained
fork, the opaque HANDLE correction, licence review and the M3 lifecycle gates.
The handover preserves accepted Windows SDK-inventory and compiler-minimum
limitations. The product's declared Rust floor remains 1.95.0.

Early Linux experiments established raw-path requirements, sent-request
uncertainty and the restriction to same-filesystem Trash that preserves link
identity. Linux PTY parser/restoration fixtures passed ten cases; they did not
establish ConPTY or representative-terminal behaviour. Those contracts remain
in [architecture](architecture.md) and the M1/M2/M3/M7 acceptance below.
The tooling now pins Lizard 1.24.3; its scanner acceptance corpus covers
corrected Rust match-arm counting and Python f-string complexity. Earlier
Lizard 1.23.0 results in this record remain historical evidence.

## M2 implementation checkpoints (historical)

The browser now exposes frozen copy/move plans, a two-worker queue, recursive
merge and conflicts, verified staging, create/rename/attributes, native Trash,
counted permanent-delete confirmation, retained job results, reconciliation and
safe exit.
Local regressions include real executable/PTY creation, copy, conflict replacement,
and permanent-delete cancellation/confirmation. Linux Trash tests use an owned
XDG data root, sticky/private per-volume layouts and an owned file on a separate
real filesystem; no cross-device copy/delete fallback is allowed. Windows/macOS Trash
uses direct Foundation/Shell adapters with hosted-only owned recovery fixtures.
The callback outcome matrix covers missing, contradictory and interrupted
acknowledgements, optional metadata and critical permanent-deletion incidents.

### Native Trash checkpoint, 20 October 2026

At `e0b6184`, [Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39483201039)
passed **Linux 362 / macOS 350 / Windows 338**, plus combined coverage and exact
MSRV. Each host reported two child-entry skips exercised by parent terminal tests.
Native tests recovered owned Linux per-volume payloads, macOS collision-renamed
files and symlinks, and Windows files, recursive trees, symlinks and junctions.
Windows tests used supported Shell moves from opaque recovery references and
verified target preservation. The selected-path parsing regression passed.
[Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/39483200952),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/39483201136),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/39483201032)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/39483201041)
also passed. The unchanged clean-tree local full gate passed, including Linux
xwin check/Clippy/build; xwin remains cross-build evidence.

Codacy cleared the native unsafe-audit findings after approved line-scoped
dispositions. Its existing Lizard false positive in `tests/operation_controls.rs`
remains reported; no threshold or project policy changed.

M2 acceptance was still pending at this checkpoint. It covered the native Trash
correction. Live UNC/SMB recycling, minimum-OS compatibility and other mount
topologies remained outside its evidence. Reconciliation tests cover retained
sources, committed destinations, owned staging and unresolved evidence without
repeating removals.
Preserve the three-layer mutation contract in [architecture](architecture.md).

The existing Theme/Role boundary supplies all operation styles. Selectable
palettes, OSC 11/background detection and theme configuration remain later work.

### M2 remediation source checkpoint, 21 October 2026

Signed checkpoint `0807ae2` separates skipped, failed and critical jobs and guards
contextual retry/reconciliation/cancellation. Its unchanged clean-tree
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed, including mandatory Linux xwin.
Signed checkpoints `4983449` and `5417253` add incident exit, operation UX and
behavioural assurance. Each passed an immediate unchanged clean-tree full gate
after its signed commit, including mandatory Linux xwin check/Clippy/build.

Controller tests cover deliberate incident acknowledgement after worker
drain, accidental keys/paste, ordinary unknown outcomes, retained diagnostics,
Q versus q, and replacement of an earlier exit intent. The existing terminal
child fixture exercises acknowledgement and cleanup without provoking OS data
loss. TestBackend/input cases cover content sizing, narrow/tiny terminals,
resize, four colour capabilities, sanitized Unicode paths, mouse hit regions,
contextual controls, error evidence and notice expiry. Jobs opens the selected
job's conflict without submitting either pending decision; its regression first
reproduced the wrong-job routing. The source checkpoint's clean local suite
passed 401 tests, with two owned child-entry skips.

Assurance additions exercise the real browser/Queue retry and reconciliation
bridge, frozen-source replacement refusal, destructive retry previews,
newer-only replacement, recursive move cleanup, cancellation after commit and
owned-stage failure/quarantine. Input regressions also cover empty/NUL/traversal
rename refusal, invalid attributes, bounded paste, outcome counts/severity and
critical records that cannot become expiring completion notices.

At `5417253`, [Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39650670119)
passed **Linux 401 / macOS 389 / Windows 377**, exact MSRV, source quality and
combined coverage. Each host reported two intentional child-entry skips: the
terminal lifecycle child runs through its PTY/ConPTY parent, and the native
Trash isolation child runs through its native parent. Those parent tests passed,
including terminal cleanup and platform-specific owned Trash recovery.
[Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/39650670086),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/39650669962),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/39650669873)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/39650669959)
also passed. Linux xwin supplies separate cross-build evidence. Infrastructure
files did not change, so this assignment did not run `verify-infra`.

### Coverage investigation baseline, 21 October 2026

Downloaded native LLVM JSON/LCOV and combined artifacts from
[`976cd2b` Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39484254984)
and comparable
[`main` at `10a2682` Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39133765767).
The published source records give:

| Measurement | `main` | M2 baseline |
| --- | ---: | ---: |
| Combined lines | 5,045/5,202 (96.981930%) | 8,803/9,655 (91.175557%) |
| Combined functions | 529/552 (95.833333%) | 915/1,033 (88.576960%) |
| Production-only line projection | 4,538/4,692 (96.717818%) | 8,010/8,853 (90.477804%) |
| Existing production modules | 4,538/4,692 (96.717818%) | 4,588/4,741 (96.772833%) |
| New M2 production modules | Not applicable | 3,422/4,112 (83.219844%) |

The production projection omits explicit test-only modules for analysis only,
following inline and external Rust module declarations transitively. It retains
any module with a production route and test hooks outside those modules.
Collection, uploads and exclusions remain unchanged. The published line delta
is **−5.806373 percentage points**, matching Codacy's −5.806 result against its
−1.0 target. Codacy's **84.72% diff coverage** uses 3,864/4,561 changed coverable
lines. The denominators explain the different percentages; the regression comes
from added M2 runtime code, while coverage of existing modules remains stable.
Native LLVM summaries include overlapping function views; the combined LCOV
uses unique source lines and source-function locations. Neither supplies branch
coverage.

Baseline production-path triage uses each platform's native report. Values below
are covered/found lines; cfg-only modules are absent on other hosts.

| Module/path group | Linux | macOS | Windows | Assurance priority |
| --- | ---: | ---: | ---: | --- |
| Browser operation bridge | 28/100 | 28/100 | 28/100 | Retry linkage, frozen identities and retained-claim reconciliation |
| Operation input/dialog/jobs | 525/707 | 510/707 | 520/707 | Confirmation, disabled conflicts, cancellation and exit routing |
| Execute/transfer | 454/486 | 454/486 | 449/486 | Newer replacement, completed-directory removal and post-commit cancellation |
| Queue/recovery | 437/515 | 438/515 | 440/515 | Same-job reconciliation, ownership and source retention |
| Staging | 136/153 | 136/153 | 148/183 | No-clobber failure, quarantine and native link branches |
| Linux Trash | 191/228 | cfg | cfg | Safe refusal and owned metadata cleanup |
| macOS Trash | cfg | 58/65 | cfg | Native failure and optional receipt evidence |
| Windows Trash/metadata | cfg | cfg | 121/149 | Native error and retained-source paths |
| Windows COM sink | cfg | cfg | 27/125 | Identity refusal; most unhit methods are required no-op callbacks |
| Operations UI | 275/303 | 275/303 | 275/303 | New modal/action/expiry/error branches require fresh evidence |

Required COM interface callbacks, cfg-gated platform code and inline-test
artifacts are separate from missing safety tests. Calling no-op callbacks merely
to raise coverage would add little assurance. Meaningful remediation tests target
the integration and mutation boundaries above. Final native reports and Codacy
variation must be compared with this baseline; no waiver or threshold change
follows from the investigation. That checkpoint retained the established Lizard
1.23 parser anomalies without changing valid source to fit the scanner. The QC
closeout above records the current 1.24.3 disposition.

### Remediation coverage and remaining disposition, 21 October 2026

The three native JSON/LCOV pairs at `5417253` regenerate the uploaded combined
LCOV byte for byte through the existing merger. No collection, exclusion,
threshold or reporting changes accompany these results.

| Measurement | M2 baseline `976cd2b` | Remediated source `5417253` |
| --- | ---: | ---: |
| Combined lines | 8,803/9,655 (91.175557%) | 9,618/10,339 (93.026405%) |
| Combined functions | 915/1,033 (88.576960%) | 993/1,098 (90.437158%) |
| Production-only lines | 8,010/8,853 (90.477804%) | 8,797/9,509 (92.512357%) |
| Production-only functions | 851/967 (88.004137%) | 927/1,030 (90.000000%) |
| Codacy diff lines | 3,864/4,561 (84.72%) | 4,679/5,245 (89.21%) |
| Codacy variation versus main | −5.806373 pp | −3.955525 pp |

Published line coverage improves 1.850848 percentage points; the like-for-like
production projection improves 2.034553 points. Production uncovered lines fall
from 843 to 712 despite 656 additional coverable lines. The four final input and
result tests add 46 covered production lines without changing the denominator.
Codacy's rounded −3.956-point variation agrees with the published comparison to
main. Its **−1.0-point variation target remains unmet**. Diff coverage has no
defined gate. Green Actions workflows do not constitute Codacy or M2 acceptance.

Final production-path triage distinguishes native availability from coverage:

| Module | Combined | Linux | macOS | Windows |
| --- | ---: | ---: | ---: | ---: |
| Browser operation bridge | 99/111 | 99/111 | 99/111 | 99/111 |
| Operation dialog input | 161/197 | 156/197 | 146/197 | 149/197 |
| Exit input | 91/95 | 91/95 | 91/95 | 91/95 |
| Execute | 387/408 | 387/408 | 387/408 | 382/408 |
| Queue | 349/381 | 347/381 | 349/381 | 348/381 |
| Recovery | 119/134 | 119/134 | 119/134 | 119/134 |
| Staging | 170/186 | 145/153 | 145/153 | 157/183 |
| Operation UI, including submodules | 707/788 | 705/788 | 705/788 | 705/788 |

Native Trash counts remain as in the baseline table. Of the Windows COM sink's
98 unhit lines, 96 implement required no-op callbacks; two cover pre-delete
identity refusal. Remaining safety gaps include exceptional native Trash
submission/cleanup failures, lost stage ownership, transfer mismatch refusals,
and successful Queue reconciliation with genuinely retained quarantined claims.
The real bridge tests cover same-job submission and fail-closed missing claims;
existing direct recovery tests cover restored owned cleanup. Destructive retry
tests prove fresh preview and default cancellation, without exercising an
affirmative retry submission. These are assurance limits, not demonstrated
defects or permission to weaken guards. UI detail/error branches remain partly
uncovered. Neither the native nor merged reports provide branch coverage.

At that checkpoint, strict Rust maintainability passed. Lizard 1.23 merged
adjacent valid Rust tests: `operation_controls.rs:145` reported 141 NLOC, and
`operation_incidents.rs:115` reported 113 although that function ended at line 140.
The prior `permissions::file_type` 55/50 parser anomaly remained unchanged.
No suppression, scanner change or authenticated issue dismissal occurred.
The residual coverage variation and new parser finding required separate narrow
maintainer dispositions; M2 acceptance was pending at that checkpoint.

### M2 final safety-assurance source checkpoint, 22 October 2026

This round adds five tests without changing production behavior, dependencies,
QC gates, suppressions or coverage collection. The previous checkpoints and
coverage figures above retain their original attribution.

| Test location | Exercised safety guarantee | Platforms |
| --- | --- | --- |
| `src/operations/queue/tests.rs`, `queue_owned_reconciliation_releases_quarantine_only_after_owned_cleanup` | A Queue-issued move acquires real coordinator stage claims, retains unknown cleanup evidence after payload replacement, refuses conflicting work through an unsuccessful same-job reconciliation, then cleans the restored owned payload and releases the blocked job. Source bytes and foreign content survive; reconciliation never copies or removes the source again. | Portable filesystem fixture |
| `src/browser/operations/tests.rs`, three destructive retry cases | F9/Retry opens a fresh recursive preview; early D submits nothing. A later D submits a distinct child attempt that removes only the unfinished file/tree, preserves a new occupant at the completed path, and reports exact completed counts and a success notice. Replaced roots fail preview; replaced descendants fail final execution. Enter cancels the failed-preview dialog. | Portable filesystem fixtures |
| `tests/operation_assurance.rs`, `transfer_verification_failures_preserve_move_source_and_previous_destination` | Staged size/checksum mismatch and a changed opened source prevent verification, commit and move-source removal. The previous destination survives and owned staging disappears. | Portable filesystem fixtures |

**A: successful queue-owned reconciliation is covered under controlled scheduler
driving.** The test constructs Queue's channels and uses its public submission,
update and reconciliation methods, production `pump`/`receive`, actual workers
and the same Coordinator throughout. It pauses the acknowledged stage claim
before replying to the worker. No unrelated recovery record or ownership claim
is fabricated. This test does not run the background `schedule` loop, progress
forwarding or shutdown; existing Queue integration tests exercise those paths
without this fault. It therefore does not establish the entire background-loop
recovery scenario end to end.

**B: affirmative destructive retry submission is covered through the controller
and real background Queue.** The initial partial deletion comes from direct
execution with a synchronous cancellation callback and enters history as its
actual record. Retry, fresh count, separate D approval, worker acknowledgement,
job linkage and notices use the production controller/Queue path. The original
partial attempt does not pass through the background Queue. Existing Delete and
Trash retry tests retain safe default cancellation. This round deliberately
submits permanent deletion only against disposable fixtures; it does not add an
affirmative native Trash retry or infer native recycling proof from deletion.

**C: bounded transfer failures are covered.** No new exceptional macOS Foundation
or Windows Shell failure is induced: those native APIs lack a deterministic
failure seam for a controlled post-submission/cleanup error, and provoking
ambiguous recycling or OS permanent loss would exceed this round's safety
boundary. Existing native recovery/refusal tests remain required. The test does
not cover every source read/close error or crash durability; process-local
identity checks retain the documented external-writer race limits.

The completed working-tree native Linux suite passes **406 tests**, with the
two existing child-entry skips. The sandbox run failed existing Trash fixtures;
the identical elevated retry passed. Strict Rust maintainability passes. The
precommit full gate and exact-MSRV task reach only Cargo's expected dirty-package
boundary; interim `cargo package --locked --allow-dirty` and its list check pass.
Audit, deny, workflow security, native paired coverage, ShellCheck and compulsory
Linux xwin check/Clippy/build pass separately. Clean signed-tree full verification,
foreign-native results and regenerated combined/production/diff coverage remain
pending delivery below. No infrastructure changed; `verify-infra` is not run.

At that checkpoint, Lizard 1.23.0 reported a new parser merge at
`src/browser/operations/tests.rs:341`: `open_delete_retry` reported **128 NLOC**
although its body ended at line 360; the scanner included the three following
separate tests. Strict Clippy accepted each function. The established
`permissions::file_type` 55/50, `operation_controls.rs:145` 141/50 and
`operation_incidents.rs:115` 113/50 findings remained. No cosmetic restructuring,
suppression, detector change or issue dismissal follows. Maintainer disposition
of each scanner finding, residual Codacy variation and final M2 acceptance
was pending at that checkpoint; behavioral assurance did not waive coverage policy.

#### Native fixture correction, 22 October 2026

The first hosted assurance run at `d575636` passed Linux but failed two new
macOS cases before producing combined coverage. APFS moved the stage's creation
time backward while the worker preserved the source mtime. These faults occur
before `OwnedStage::seal` can refresh evidence through its held handle; cleanup
and later reconciliation retained OutcomeUnknown under the original identity.
The worker retained uncertainty before authorizing source removal. The corrected
fixtures set a fixed future source mtime so they isolate payload replacement and transfer
mismatch without an additional APFS birth-time transition. Ownership checks and
expected failure/cleanup assertions remain intact. Pre-seal failure combined
with APFS birth-time adjustment remains a recovery limitation; this round does
not broaden identity adoption or change production recovery semantics.

#### Corrected native and coverage proof, 22 October 2026

Signed source checkpoint `3280286c5f830ff8c51dc8916b43559c9659687c` passed
[Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39826650209),
including native **Linux 406 / macOS 394 / Windows 382**, exact declared
**Rust 1.95.0**, source quality and combined coverage. All five added tests ran
on each host, including the corrected APFS cases. Each host retained two
intentional ignored entry points: `terminal_child`, exercised by the PTY/ConPTY
lifecycle parent, and `trash_child`, exercised by the native Trash isolation
parent. Those parents passed; the native logs contain no NOT RUN fallback.
[Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/39826650186),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/39826650227),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/39826650239)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/39826650333)
passed. The earlier `d575636` run failed its two macOS cases and skipped combined
coverage; these corrected results supersede that incomplete assurance run.

Immediate unchanged clean-tree
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed at both signed checkpoints:
`d575636` in 35.16 seconds and `3280286` in 37.95 seconds. The latter includes
406 native Linux tests, exact MSRV, clean package checks, audits, source/workflow
security, paired coverage, ShellCheck and mandatory xwin check/Clippy/build.
Xwin remains compilation evidence; the Windows runtime proof comes from its
native job. Infrastructure, collection and reporting policy did not change;
`verify-infra` and distribution rehearsals were not run.

The three native JSON/LCOV pairs regenerate the uploaded combined LCOV and
summary exactly (LCOV SHA-256
`7c67c817ac7d502616e4759e5abf9e4558c57feef60f6c81e6cedfdad73ee90e`).
The same module-graph projection used above removes only explicit test-only
modules for analysis. Raw collection and Codacy uploads retain their existing
source set. Values below count unique source lines/functions in normalized
LCOV, rather than overlapping native LLVM summary views; no branch data exists.

| Measurement | Comparable `main` `10a2682` | Previous delivery `3d13c13` | Assurance source `3280286` |
| --- | ---: | ---: | ---: |
| Combined lines | 5,045/5,202 (96.981930%) | 9,617/10,339 (93.016733%) | 9,657/10,339 (93.403617%) |
| Combined functions | 529/552 (95.833333%) | 993/1,098 (90.437158%) | 998/1,098 (90.892532%) |
| Production-only lines | 4,538/4,692 (96.717818%) | 8,796/9,509 (92.501840%) | 8,836/9,509 (92.922494%) |
| Production-only functions | 489/512 (95.507813%) | 927/1,030 (90.000000%) | 932/1,030 (90.485437%) |
| Codacy diff lines | Not applicable | 4,678/5,245 (89.19%) | 4,718/5,245 (89.95%) |
| Exact published variation versus `main` | Not applicable | −3.965197 pp | −3.578313 pp |

| Native unique LCOV lines | Previous delivery | Assurance source |
| --- | ---: | ---: |
| Linux | 9,151/9,736 (93.991372%) | 9,189/9,736 (94.381676%) |
| macOS | 8,832/9,378 (94.177863%) | 8,871/9,378 (94.593730%) |
| Windows | 8,908/9,624 (92.560266%) | 8,961/9,624 (93.110973%) |

The combined report observes **40 additional covered production lines and five
functions**, with unchanged denominators. Production uncovered lines fall from
713 to 673. This measurement remains distinct from the specific guarantees and
limits above; scheduler/progress timing can vary individual native hits.
[Codacy PR #3](https://app.codacy.com/gh/seapagan/terminal-file-manager/pull-requests/3)
reports **−3.578 pp variation**, **89.95% diff coverage**, and a failed
**−1.0 pp variation target** at this exact source head. Green Actions do not
resolve that failure.

Codacy also reports three open Lizard PR findings: existing
`c8915940aa1c966dc9ec9281d5741f71` (controls 141/50),
`ab49192d7f4876ca903bcff9061fe1cc` (incidents 113/50), and new
`70e4c4e09ad13a4bc3a72275d2ea7324` (retry helper/parser merge 128/50).
The local `permissions::file_type` 55/50 anomaly remains the fourth local
advisory. These issue-specific parser explanations do not dismiss findings or
change thresholds. Strict Rust maintainability passes. The maintainer still
must decide scanner dispositions, residual coverage variation and final M2
acceptance. The controlled scheduler scope, original-attempt retry scope,
pre-seal APFS recovery limitation and deferred exceptional native failures
remain as stated above.

## M0-B: local foundation

- Exact package/bin/licence metadata and lockfile; help/version/error CLI smoke
  tests plus a documented library seam. No filesystem-manager or SSH features.
- Reference Rust format/check/Clippy/nextest/doctest/doc/build/package tasks;
  manifest-derived exact 1.95.0 full compiler gate; strict maintainability.
  Full Linux verification also requires reference x86_64 MSVC xwin check,
  warning-denying Clippy and build; fast verification excludes xwin.
- Required Python 3.10+ Ruff ALL/strict mypy/unittest and actual Lizard
  checker, initially 1.23.0 and now pinned to 1.24.3. All 18 canonical
  assertions and distinct legacy regressions remain.
  Raw-name/XML/CSV/source-reconciliation corrections require adversarial tests.
- Complexity limits: CCN 10, function NLOC 50, parameters 8, file NLOC 500.
  Equality passes; findings are advisory and need checkpoint disposition;
  machine/schema/configuration/source failures block. No absent-tool success.
- Valid nonempty normalized production LCOV records and measured baseline.
  Set meaningful subsystem/platform floors after M1 measurements and review.
- Audit, strict deny, weekly policy, actionlint/ShellCheck, pedantic Zizmor;
  SHA-pinned actions and verified executable downloads. Renovate is the sole
  dependency updater. CI never depends on ignored private planning sources.
- Native Rust and exact MSRV CI, plus manual Python support CI; all eight
  targets retained in a manual nonpublishing release rehearsal.

Canonical packaging rejects uncommitted packaged files. Changes limited to
excluded support files can pass without a clean tracked tree; that is local
package evidence, not signed-delivery evidence. `--allow-dirty` is only interim
evidence. Hosted/native results are not implied by configuration files.

## M0-C: completed distribution contracts

### M0-C1: binary verifiers and D1 regressions

- Preserve the inherited Labeldeck ELF/PE contracts and original 20 ELF /
  seven PE cases. The ELF verifier additionally requires ELF64 and little-endian
  data. Retain fail-closed input/type/inspection/argument, MUSL-symbol and
  PE-signature/offset cases.
- Characterize both actual inline Mach-O workflow blocks, including x86_64 and
  arm64 positives, architecture/type mismatches and failed `file` inspection.
- `cargo make verify-infra` runs `release-verification-test`: ELF and Mach-O on
  Linux, Mach-O on macOS, PE on Windows. It also runs Unix `release-shellcheck`.
  Explicit host guards reject wrong-host tasks; missing required tools fail.
  `verify-fast` remains unchanged; full `verify` retains compulsory Linux xwin
  and static script checks. Native Rust CI tests application code; infrastructure
  regressions run locally or in the manual release rehearsal.
- Supplemental Linux PowerShell execution proves synthetic PE parsing only.
  The completed native rehearsal above supplies the separate macOS/Windows,
  ARM object and eight-target build proof.

### M0-C2: secure consumer installers (D2–D8)

- Retain all 58 Labeldeck Unix control-flow cases and 13 portable PowerShell
  cases, plus its native success group. Separate synthetic header/control-flow
  fixtures from real native binary successes. Use platform-native fixture hashes;
  reject checksum errors before extraction, header inspection or execution.
- Require stable tags, HTTPS remote transport, exact one-record/two-field/name
  sidecars and exactly five root-level regular archive members (including
  `THIRD_PARTY_NOTICES.md`). Reject unsafe
  names, duplicates, links and special types before extracting into owned staging.
- Validate native executable architecture with bounded reads, then require
  successful `tfm --version` execution and the complete expected version on its
  first line. Following space/tab-delimited build text and later banner lines
  are allowed; version-prefix collisions and matches only on later lines fail.
  Expected prerelease/build-metadata suffixes are compared literally without
  changing the separate stable-tag policy. Request plain output with `NO_COLOR=1`;
  PowerShell restores the caller's original setting, including absence.
  Per the revised C2 decision, execution is synchronous
  without a deadline; no extra supervisor/runtime prerequisite. Native acceptance
  must check prompt termination. No descendant-containment claim is made.
- Reject linked/reparse/non-directory ancestors and unsafe final objects;
  recheck destination identity before commit. Preserve old bytes on precommit
  failure. Pathname checks narrow races but cannot eliminate every path race.
- Windows retains PowerShell 5.1/7+, native x64/ARM64 discovery under emulation,
  exclusive destination-local staging, no-overwrite fresh move and `File.Replace`
  with an owned backup. Failed recovery retains the last good copy and reports
  its exact path. Native locking, read-only, denied paths and reparse tests must
  run on Windows before transaction semantics are accepted.
- `cargo make verify-infra` includes host-selected installer tests and Unix
  ShellCheck. The manual rehearsal uses independent Windows invocations.
  `verify-fast`, full `verify` and compulsory local Linux xwin are unchanged.
  Unix installer `--help` returns before platform detection or downloads;
  unsupported arguments fail before installation. Configuration stays in the
  environment. Candidate launch failures include conditional executable-`TMPDIR`
  guidance; the diagnostic does not identify `noexec` as the sole cause. No hosted
  xwin is added.
- C2's delivered native Windows x64 PowerShell 5.1/7+ suites passed at `df3919a`,
  including running/locked-file preflight, old bytes, cleanup-failure rollback
  and retained-backup/manual recovery. macOS Apple Silicon also has C2 native
  fixture proof. The later eight-target rehearsal completed Windows ARM64,
  native architecture-discovery, macOS Intel and real release-archive cells.

### M0-C3: eight-target nonpublishing distribution rehearsal (D9/D10)

- Source-side archive validation is mandatory before each upload, with the
  verified built executable supplied through `--binary`. Foreign aggregate
  validation omits that argument and executes no archived code.
- Validate exact package/version/target naming, a single lowercase SHA256 record
  with two spaces and exact basename, corruption, exact root regular members,
  duplicates/aliases/links/special types, Unix executable mode, machine headers,
  checkout licence/README bytes and packaged build bytes. Source-side validation
  caps archives at 256 MiB before hashing, executables at 128 MiB before reading
  payloads, and trailing tar zero padding at 64 KiB. The recorded M0 archives
  were below 220 KiB. These bounds also apply to aggregate validation; documents
  retain exact checkout-size limits. Reads are chunked; no untrusted member is
  extracted by the source-side helper.
- Native macOS hashing uses `shasum -a 256`, retaining the Linux aggregate's
  existing wire format and checksum block. Existing secure Rustup bootstrap,
  sixteen-file inventory, all verifiers/strip/smoke and two-file one-day uploads
  remain unchanged. All new tests join existing Ruff ALL/strict mypy/Lizard
  policy and `verify-infra`; `verify-fast`, full `verify` and local-only xwin
  are preserved. Python support CI remains available through manual dispatch.
- Each target has offline fresh/reinstall/corruption-preservation acceptance
  using its actual archive and sidecar, unmodified candidate checks and real
  prompt version execution. Each Linux libc is explicitly selected. Controlled
  Linux images execute both unstripped and stripped builds with a ten-second
  test deadline; GNU execution must occur inside GLIBC 2.28.
- Run 38625643530 completed all target jobs, per-target native regressions,
  real-archive installations, uploads and the aggregate. Its real-archive
  acceptance covers fresh install, reinstall and corruption preservation.
  Earlier C2 fixtures remain separate parser/control-flow evidence.
- The rehearsal publishes no release, tag or attestation. Future dispatch,
  publication and settings changes require their own authorization.

### Final-release verification still required

M0's minimal application and selected-dependency probe have separate accepted
native evidence. Neither certifies the future shipping graph or completed
file-manager behaviour. M8 must repeat eight-target locked builds, ABI/object
checks and installer acceptance for the release artifacts, review adopted
dependency licences/notices, measure the agreed budgets, and verify immutable
publication before authorized production release. Minimum-OS fields in objects
do not establish execution on those older systems. No public release exists yet.

## V1 milestones

| Milestone | Required behaviour and proof |
| --- | --- |
| M1 (merged) | Local panes, raw identity, natural sorting, selection/filters, key protocol and terminal lifecycle; Unix PTY and Windows ConPTY, resize and restored state |
| M2 (accepted and merged) | Shared operation planner/conflicts, two-job queue, staging/commit/source-removal and restricted Trash; race/fault/cancel/uncertainty/source-preservation tests |
| M3 (accepted and merged) | Embedded byte-preserving SFTP; trust/auth/config, opaque handles, short writes/acknowledged close, bounded pooling/teardown and native clients with real isolated server fixtures |
| [M4 (accepted)](#m4-accepted) | Local and SSH transfers, explicit client relay, remote file operations and supported remote Trash. Jobs distinguishes unfinished work from uncertain outcomes. |
| M5 | Navigation/history/bookmarks, optional zoxide/fzf/clipboard/shell integration; missing capabilities, exact payloads, isolation, no implicit shell configuration changes |
| M6 | Bounded incremental viewer, recursive filename search and directory comparison; huge files/lines, decoder/range boundaries, cancellation and incomplete/error results |
| M7 | Full UX/native compatibility, settings/key conflicts, colour/monochrome policy, representative terminals/multiplexers and [Windows navigation and ownership performance](../TODO.md#m7-windows-navigation-and-ownership-performance-pre-v1) before v1 |
| M8 | All v1 acceptance, eight artifacts/installers/native ABI, measured budgets, immutable publishing rehearsal and separately authorized production publication |

No future seam constitutes a passing feature test. Restricted Trash remains
required; true direct transfer is a post-v1 TODO. Resume, synchronization,
editing and other deferrals are listed in [TODO](../TODO.md).

## M2 review-fix checkpoint — 23 October 2026

Starting local, remote and draft PR #3 heads agreed at
`358324c429c778ffcfa01cbb74243bc0353497fd`. Review-fix source is
`fc084dad21b44a6601b0ac9f7a08cd248f3179fb`, followed by the final source-identity
guard in the commit containing this checkpoint. A and C pass local
regressions. B passes on Linux but remains blocked on native macOS; this
checkpoint does not grant M2 acceptance. Older checkpoints above remain dated
records, including their original coverage measurements and scanner status.

### A: private transfer directories and existing merges

The original deterministic reproducer copied a `0700` directory with a `0644`
child. At `Stage::Committed`, both new ancestors had mode `0775`; cancellation
and a failed child retained that exposure. An existing `0711` merge target also
changed to source mode `0750`. Four new tests failed before the correction.

Unix transfer creation now supplies mode `0700` to `DirBuilder` at mkdir,
before copying children. The worker checks cancellation before directory
finalisation and applies source permissions only to newly created, completed
directories. Existing merge targets keep their modes. Windows retains native
directory creation and final attributes for new targets. The recursive executor
shares this policy across Copy and Move, including Linux cross-filesystem Move.

`tests/directory_permissions.rs` checks real destination modes and bytes:

- `cancelled_recursive_copy_and_move_keep_new_ancestors_private` inspects nested
  ancestors at the committed-child callback and after cancellation.
- `cancelled_cross_filesystem_directory_move_keeps_new_ancestors_private` uses
  owned `/dev/shm` storage and proves different native device IDs on Linux.
- `failed_child_keeps_new_directories_private_and_copied_bytes_intact` uses an
  unsupported Unix socket child and verifies retained private directories.
- `completed_directories_copy_source_modes_but_merges_preserve_existing_modes`
  checks complete Copy/Move modes, bytes, source retention/removal and merges.
- `retry_treats_retained_private_directories_as_existing_merge_targets` proves
  the safe retry limitation: a retained `0700` target stays `0700` even when the
  source mode is `0750`. Current cancellation records do not retain destination
  ownership sufficient to authorize changing an existing target's permissions.
- `source_directory_replacement_cannot_broaden_copied_private_permissions`
  replaces the source at the last committed child. Its RED run exposed a
  `0777` destination and a false completed-directory result. The final guard
  validates source parent/object identity before chmod and uses frozen Unix
  mode bits, leaving copied bytes under `0700` and reporting the source change.

These Unix tests use owned fixtures, callback boundaries and native metadata;
none changes process umask or relies on sleep. Pre-existing permissive merge
parents remain permissive. Completed descendants retain their successful result;
cancelled/incomplete ancestors remain private with existing partial/unknown
classifications. The filesystem race and external-writer limits above remain.

### B: Linux owner chmod and the macOS approval gate

The native RED test exercised owned file `0000 → 0600` and directory
`0000 → 0700`; both returned `Failed` with mode `0000`. Linux now opens an
`O_PATH | O_NOFOLLOW` descriptor, validates its native identity and the parent
namespace, then chmods the held descriptor through `/proc/self/fd`. This pins
the inode without requesting content access. Missing/inaccessible procfs fails
visibly; there is no original-path fallback. Windows retains its attribute
access mask, reparse flags and descriptor-based Read-only editing. No dependency,
unsafe boundary or suppression was added.

Regression names:

- `owned_unreadable_file_and_directory_modes_can_be_restored_without_read_access`
  checks resulting modes, device/inode identity and retained file/child bytes
  without root privileges.
- `chmod_refuses_a_replaced_regular_file_and_preserves_both_objects` and existing
  `mode_changes_use_frozen_identity_and_reject_replacement_links` check frozen
  selection and unrelated bytes/modes.
- `chmod_denied_parent_search_preserves_the_selected_object` checks denied
  namespace access using an owned parent and restores fixture access.
- `attribute_descriptor_never_retargets_a_replacement_name_or_link` replaces the
  selected name after opening; the held descriptor affects only its original
  inode, and selection revalidation rejects the replacement.
- Windows `native_readonly_survives_new_destination_commit_and_can_be_edited`
  remains unchanged and passed on the actual Windows runner.

**macOS B remains unresolved.** `O_EVTONLY | O_NOFOLLOW` passes ordinary readable
attribute cases but cannot open the owned `0000` fixtures on macOS 15. The two
new unreadable/descriptor tests remain failing; their assertions were not
weakened or skipped. Apple XNU's `vn_authorize_open_existing` retains content
read authorization, and its alternative process policy requires a private
entitlement. A public `fchmodat(..., AT_SYMLINK_NOFOLLOW)` fallback could retain
parent and no-follow checks but cannot atomically reject a regular-file
replacement. The assignment requires explicit maintainer approval before that
identity-assurance deviation. That decision is pending; no fallback or private
entitlement was introduced.

### C: conflict controls during safe exit

The original RED sequence selected Wait then exit and installed a pending
conflict. Keyboard, mouse and Esc replies left the channel empty; a real queued
worker could not finish. The corrected wait branch routes visible conflict and
Jobs controls through the existing handler while blocking ordinary actions and
new retry/reconciliation attempts. Worker acknowledgement, q/Q intent, frozen
session snapshots and unknown/incident exit protections retain their guards.

Esc now cancels the visible conflict while retaining the pending exit; in Jobs
it closes Jobs first. With neither surface active, Esc or its rendered Return
button abandons the exit and discards the snapshot. Under diagnostics, ordinary
actions stay blocked and hidden conflicts receive no input; Esc abandons exit.
A separate pair of failing-first regressions demonstrated the previous
diagnostics bypass and inert Return mouse button before their correction.

`tests/exit_conflicts.rs` covers these observable paths:

- `waiting_exit_routes_conflict_choices_once_and_keeps_q_or_q_save_intent_until_ack`
  checks Skip/Replace/Keep both/default Enter/cancel, q/Q, Wait/Cancel safely,
  Press versus Repeat/Release, immediate single channel delivery and real bytes.
- `waiting_exit_mouse_conflict_hit_regions_reply_without_allowing_pane_actions`
  checks exact hit/non-hit regions and blocked pane/mutation/exit keys.
- `conflict_escape_cancels_that_job_then_a_second_escape_abandons_pending_exit`
  distinguishes conflict cancellation from discarding exit intent.
- `multiple_conflicts_keep_exit_pending_until_both_jobs_acknowledge` checks
  intended reply channels, Jobs access, blocked retry and both acknowledgements.
- `queued_worker_conflict_after_waiting_save_exit_requires_finished_acknowledgement`
  uses the actual background Queue, controller and completed destination bytes.
- `safely_cancelled_worker_ignores_a_stale_conflict_choice_and_exits_only_after_ack`
  proves real queue cancellation preserves source and old destination bytes.
- `diagnostics_cannot_bypass_pending_exit_or_steal_hidden_conflict_input` and
  `pending_exit_return_button_abandons_snapshot_without_cancelling_the_job`
  cover the two additional demonstrated boundary paths.

The direct channel assertions detect swallowed replies immediately. Ten-second
Queue receives serve only as failure guards around actual lifecycle updates;
no sleep controls the test sequence. Existing unknown/critical, destructive
confirmation, Trash, recovery/quarantine and terminal restoration tests remain.

### Local and hosted evidence

All scoped commits are GPG-signed with Signed-off-by trailers. Local unchanged
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed on clean commits `b818316`
(37.90 s), `382ea10` (37.66 s), `394dc8e` (37.23 s) and `fc084da` (36.83 s).
The final source ran **423 Linux tests, 423 passed, two intentional child-entry
skips**, plus doctests, exact MSRV, package verification, coverage, security and
mandatory xwin check/Clippy/build. The initial A commit `622a0fe` exposed a
Windows-only unused-mut error in its immediate full gate; signed follow-up
`b818316` corrected it and passed. Dirty-package checks were interim only,
followed by unchanged clean gates. Sandbox SSH/test restrictions received
elevated retries; the product failures above were not attributed to sandboxing.

Four existing local Lizard parser advisories remain (permissions 55/50, controls
141/50, incidents 113/50, retry helper 128/50); no new finding or suppression
remains. Infrastructure is unchanged, so verify-infra was not run. No release
rehearsal, minimum-OS, live UNC/SMB or additional filesystem certification is
claimed.

At source `382ea10`, [Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39991564469)
ran actual Linux **414 passed**, Windows **382 passed**, and macOS **399 passed,
two B tests failed** out of 401. Each host reports two intentional ignored entry
points: `terminal_child` and `trash_child`, exercised through their parent
terminal-restoration and native-Trash tests. The Windows Read-only regression
and Linux A/B regressions executed successfully. macOS A tests passed; its two
B failures block foreign-native completion and the combined coverage job.
[Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/39991564408),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/39991564360),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/39991564280)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/39991564298)
passed at that source. Final review-source native observation follows below.

[Codacy PR #3](https://app.codacy.com/gh/seapagan/terminal-file-manager/pull-requests/3)
Static Code Analysis succeeded at `382ea10` with zero check annotations. No new
combined coverage variation exists for that source because macOS failed and
combined coverage skipped. The maintainer has accepted the documented earlier
M2 coverage decrease without changing the configured −1.0 pp target, and marked
the three existing Codacy Lizard parser findings false positive. Those decisions
supersede the outstanding-disposition wording in older dated checkpoints, not
their historical measurements. No threshold, metrics collection, scanner
disposition or security/dependency policy was changed here.

At hosted review source `fc084da`, [Rust CI](https://github.com/seapagan/terminal-file-manager/actions/runs/39993060079)
ran Linux **423 passed**, Windows **390 passed**, and macOS **408 passed, two B
tests failed** out of 410. All eight C regressions and all applicable A
regressions executed successfully on each native host; the Linux-only
cross-filesystem case did not run on macOS/Windows. The two child-entry skips
per host retain the parent-test rationale above. Exact MSRV and source quality
passed; combined coverage skipped. [Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/39993060091),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/39993060086),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/39993060078)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/39993060146)
passed. Codacy static analysis succeeded with zero check annotations; no new
combined variation was published. The final source-identity guard has an
additional local RED/GREEN regression (**424 Linux tests passed**); native and
clean-gate evidence for that follow-up must be recorded separately.

### 23 October follow-up: approved macOS capability limit

The maintainer chose **“Keep macOS safely blocked; do not weaken identity.”**
This decision supersedes the pending-approval language in the checkpoint above.
Unreadable macOS files/directories remain unsupported for permission edits;
they fail visibly without changing mode or native identity. TFM does not use a
pathname fallback, private entitlement or weaker selected-object assurance.
The ineffective `O_EVTONLY` addition was removed; readable macOS objects keep
the existing no-follow read handle and descriptor-based chmod.

Linux's
`owned_unreadable_file_and_directory_modes_can_be_restored_without_read_access`
retains its successful `0000 → 0600` / `0000 → 0700` assertions. The separate
macOS regression
`unreadable_unix_attribute_edits_fail_closed_when_identity_cannot_be_pinned`
requires `Failed` results, unchanged native identity and mode `0000`, and
retained file/child bytes before fixture cleanup. This is the approved macOS
capability contract, not a skipped restoration claim.
`attribute_descriptor_never_retargets_a_replacement_name_or_link` keeps the
Linux unreadable-handle case and uses a readable `0400` macOS fixture to prove
that normal supported attribute edits cannot retarget a replacement. No new
ignore, lint suppression or dependency exception was added. Native results for
this approved policy follow below.

### Final approved-source native evidence — 23 October 2026

Immutable source `b7d6cecaf753b5b2d30dba9ff0e674876ebbcdb3` includes the final
source-directory identity guard and the maintainer-approved macOS capability
limit. Its unchanged clean local
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed in **36.90 s**, including
424 Linux tests, exact MSRV, package/security/coverage and mandatory Windows
xwin check, Clippy and build. The preceding source guard `85d54f1` passed its
clean full gate in **36.12 s**. These are Linux full gates, separate from the
actual native runs below.

[Rust CI 39995625473](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625473)
completed successfully, including exact MSRV, source quality and
[combined coverage](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625473/job/120561240808).

| Actual native job | Tests passed | Intentional child-entry skips | Exercised contracts |
| --- | ---: | ---: | --- |
| [Linux / ubuntu-24.04](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625473/job/120558490282) | 424 | 2 | A modes/bytes/source replacement/retry and distinct-device Move; B unreadable restoration and pinned identity; all eight C regressions |
| [macOS / macos-15](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625473/job/120558490550) | 411 | 2 | A Unix modes/source identity/retry; B approved unchanged-mode/identity rejection and readable descriptor safety; all eight C regressions |
| [Windows / windows-2025](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625473/job/120558490512) | 390 | 2 | Native Read-only editing, shared transfer/Trash safeguards and all eight C regressions |

The two skipped child entry points retain the parent-execution rationale above;
actual native Trash and terminal-restoration parents passed on all three hosts.
No new skip or unsupported-host substitution supplied these results.
[Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625561),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625551),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625514)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/39995625456)
also passed. Cache restoration emitted nonfatal `ENOENT` annotations for
generated `target/package/.../tests/target` and `tests/trybuild` paths; the
subsequent native and coverage steps passed. No cache/workflow change was made.

Codacy at this exact source reports **90.52% diff coverage (4,823/5,328)** and
**−3.305 pp variation** against the unchanged **−1.0 pp** target. The coverage
variation remains `action_required`, under the maintainer's accepted M2
decrease; this work did not adjust collection or targets. Static analysis
reported one genuinely new issue, `markdownlint_MD012`
`fea36b203143b34ffe63cf808d40b6ad`: an extra blank line added before this new
checkpoint. The final evidence change removes only that added blank line.
Earlier checkpoint text and measurements remain unchanged. Post-push analysis
must confirm resolution; no manual issue dismissal or suppression was used.
The three previously accepted Codacy Lizard false positives remain untouched.

Only documentation changes follow this tested source. The ignored append-only
ledger records signed commits, each immediate clean-gate outcome and final-head
checks. PR #3 remains draft and unmerged; M2 acceptance and merge remain the
maintainer's decision.

## M2 DeepSeek correction round — 23 October 2026

The maintainer authorized remediation of the 16-reviewer summary on draft PR #3,
starting from verified clean head `96a2f53fa16dd8a80a35acc2271f49b6a5eca5a3`.
This checkpoint appends correction evidence; earlier measurements remain intact.
The approved macOS unreadable-object chmod limitation and accepted M2 coverage
variation remain unchanged. No dependency version, QC gate or coverage target
changed.

### Correctness and native filesystem contracts

| Review item | Correction and regression evidence |
| --- | --- |
| A: modal key repeats | Real controller routing covers Jobs and conflict-only surfaces, `j`/`k`/Up/Down Repeat and Release, with and without pending exit. The RED case moved the pane cursor. Nonmodal repeats still navigate; existing conflict keyboard/mouse and Esc tests pass. Paging repeats also stay consumed. |
| B: directory finalisation | Deterministic permission-finalisation, removal, cancellation and identity-replacement cases assert child bytes/outcomes, parent state, recovery and retry/reconciliation. Proven retained sources report partial results; replaced identities remain unknown and refuse retry. Worker-side directory evidence validation precedes retry mutations. Copy cancellation retains both sources and destinations. |
| C: Linux mount aliases | Resolution exercises `reject_aliases` with same-device unrelated aliases, a textual but noncomponent prefix, physical symlinked parents, source ancestors, subtree binds and ambiguous stacks. Unrelated aliases work; relevant ambiguity still fails closed. |
| D/E: exclusive rename | Linux/macOS use native exclusive rename; Windows uses `MoveFileExW(0)`. File/directory destination races preserve independent destination bytes and identity. Normal file/directory/selected-link moves and distinct-device Rename refusal have regressions. No hard-link/unlink fallback remains. Windows also has an owned counterfactual fixture demonstrating the old overwrite. |
| Stage construction | A malformed link target reproduced an empty-stage leak. Ordinary construction failure now removes only its revalidated empty owned root; foreign content and replacement fixtures remain intact. |
| Transfer fidelity | An 8 MiB fixture reproduced dense expansion. Coalesced zero-region writes preserve large holes, interleaved pages and trailing length; tests compare complete bytes, logical size and allocated blocks. Optional SHA-256 and the existing injected-truncation regression remain effective. A 511-byte write fixture covers unaligned writes. |
| Destination atime | Copy/Move, with checksum on/off, restore pre-read source atime after verification. Whole-second native comparisons accommodate timestamp resolution; mtime and payload assertions remain exact. |
| Missing device identity | An exact-diagnostic regression distinguishes unavailable identity (`Failed`, mutation refused) from an actual device mismatch. |
| Windows Trash callback | Typed callback failures retain their original outcome. Native-only tests preserve validation/native `Failed` classification while giving ambiguous results and critical permanent-deletion acknowledgements precedence. |
| Rename presentation | Unix native-byte names display escaped text and require a deliberate replacement; the selected native operand stays separate. Native-byte rename and valid Unicode replacements have regressions. Stale M1 read-only action messages and input documentation were removed. |

The maintainer approved the narrow native rename unsafe boundaries and two
Windows sparse handle boundaries, plus the existing `windows-sys`
`Win32_System_IO` feature. No new dependency or pathname-only chmod fallback was
introduced. Native syscall/filesystem errors remain visible and fail closed;
no synthetic unsupported-primitive fallback can report success.

Sparse handling preserves the tested allocation behaviour, not identical extent
maps, compression or arbitrary filesystem capabilities. A substantially sparse
or compressed source whose destination expands to at least half its logical
size fails before commit/source removal. Windows requires the native sparse
control for a sparse source; unsupported controls fail. Source atime may change
because TFM reads content. Only destination atime restoration is promised when
the filesystem supports the metadata operations. Local sparse fixtures ran on
Linux tmpfs; actual APFS/NTFS execution remains pending below.

### Jobs accessibility and measured cost

`tests/operation_ui_stress.rs` constructs 2,500 results with 40 long path
components at 120×40 cells. It exercises PageUp/PageDown, consumes Repeat and
Release, checks a detail limit above 65,535 rows and renders the final marker.
Existing scrolling already supplies navigation; additional pagination was not
needed. The old `u16` offset did prevent access to the last result.

Optimized native fixture measurements, using the same release dependency
fingerprints and `/usr/bin/time -v`, were:

| Measurement | Before | After |
| --- | ---: | ---: |
| Geometry | 1.299 s | 26.60 ms |
| Bottom redraw | 3.235 s | 40.29 ms |
| Fixture total | 7.770 s | 108.66 ms |
| Peak resident memory | 32,356 KiB | 20,408 KiB |
| Final result accessible | No | Yes |

These are single-fixture observations, not percentile or unlimited-history
claims. Shared wrapped layouts, capped width scanning and visible-row rendering
resolve the reproduced cost without a shared-modal rewrite or history
virtualisation. Unicode/wide/combining/control/bidi cell assertions still pass.

### Test rigor and remaining recovery work

Conflict cancellation now proves exactly one operand record and no later
mutation, with both source payloads and the previous destination retained.
Linux cross-volume tests discover and verify a writable different device;
hosted Linux refuses to silently skip that assurance. Linux Trash fixtures
restore only their frozen owned receipts, unlink only their metadata and remove
only newly created, identity-checked empty store directories. Regression cases
preserve pre-existing stores, foreign contents, replaced/dangling directories
and racing restore targets. macOS native tests accept an absent optional
recovery URL and verify identity/content/link targets whenever a URL exists.
Job outcome tables compare `JobState` values directly.

Crash/panic orphan discovery remains deferred under
[Pre-v1 reliability](../TODO.md#pre-v1-reliability). Payload sync and in-memory
ownership/recovery evidence do not establish safe ownership after restart.
There is no startup sweep. The TODO requires durable ownership and quarantine,
termination-boundary/replaced-identity tests and proof that cleanup preserves
the only payload and unrelated user files. No speculative fidelity or UI TODO
substitutes for the implemented fixes above.

### Local verification checkpoint

Signed source commits `5db135d`, `ab0213b`, `0e0940d`, `6ccdd4a`, `e11a710` and
`28b2d34` each passed an immediate unchanged clean
`RUSTUP_TOOLCHAIN=1.95.0 cargo make verify`. The last gate passed in **39.20 s**,
with **452 Linux tests passed**, two intentional child-entry skips, exact MSRV,
package/security/coverage checks and mandatory Windows MSVC xwin check, Clippy
and build. Xwin is compilation/lint proof, not Windows runtime proof.
The approved dirty-package/interim-package/sign/clean-gate sequence supplied
each source commit; no partial gate is labelled a clean full pass.

Four existing Lizard advisories remain: `open_delete_retry`, `file_type`,
`cancel_then_exit_waits_for_acknowledgement_and_return_abandons_exit_intent` and
`active_workers_must_acknowledge_stop_before_incident_exit_is_available`.
No suppression or threshold changed. Infrastructure and distribution tooling
are unchanged; `verify-infra` and release rehearsal were not required or run.
Hosted native results, all five workflows and Codacy for this correction source
must be recorded after push. PR #3 remains draft and unmerged.

### Correction-source native evidence and remaining static gate

Immutable source `65d048472e2fd73c8152d4c2c25eb21374bb76f5` passed its unchanged
clean local `RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` in **46.71 s**:
452 Linux tests, two existing child-entry skips, exact MSRV, package/security/
coverage checks and mandatory xwin check, Clippy and build. The intermediate
fixture-layout commit `32fc7e8` passed its clean gate in **40.35 s**.

[Rust CI 40021352935](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352935)
passed, including exact MSRV, source quality and
[combined native coverage](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352935/job/120648939910).

| Native host | Passed | Exercised correction contracts |
| --- | ---: | --- |
| [Linux / ubuntu-24.04](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352935/job/120646421375) | 452 | Actual second-device Move/Rename refusal, directory finalisation/recovery, native exclusive rename and directory Trash, owned cleanup, raw-byte Rename, sparse allocation/bytes and atime |
| [macOS / macos-15](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352935/job/120646421486) | 432 | Directory finalisation/recovery, native exclusive file/directory/link rename, optional Trash receipt, APFS sparse Copy/Move and atime; approved unreadable-object chmod rejection remains intact |
| [Windows / windows-2025](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352935/job/120646421249) | 411 | Native no-clobber races and old-overwrite control, NTFS sparse Copy/Move/cancellation/allocation, directory recovery, typed Trash failure classification and native recycling, Unicode Rename and atime |

Each host retained the two established child-entry skips; passing parent tests
ran native Trash and terminal restoration. No new skip supplied this proof.
[Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352908),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352934),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/40021352960)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/40021353007)
also passed. Source quality retains the same four Lizard advisories. Cache
restoration still emits nonfatal `ENOENT` annotations for generated packaged
`tests/target` and `tests/trybuild` paths; subsequent jobs succeed.

The first correction push exposed a package-content failure: the new nested
`tests/common` helpers built but violated the existing root-test-only inventory.
The correction moves them to `tests/volume_fixture.rs` and
`tests/trash_fixture.rs`, following the existing fixture layout, and removes the
added manifest include. The unchanged package analyser/enforcer passes locally
and in the linked workflow. No package policy or workflow changed.

Initial APFS tests also exposed a fixture assumption: the operating system
allocated all **8,388,608 bytes** of the 8 MiB source before TFM ran, and all
**1,048,576 bytes** of the small short-write output. Mount diagnostics confirmed
APFS. The final Copy/Move fixture uses native seek/write to create **64 MiB** and
requires source allocation below one quarter of logical size before execution.
It then requires destination allocation below the same bound, SHA-256, complete
bytes and correct source retention/removal. The 511-byte short-write test
compares allocation against an independent native write/seek/length fixture on
the same filesystem and still checks every byte and trailing length. Both
tests ran and passed on macOS. These results establish preservation of proven
sparse sources; they do not promise sparse storage for small files that APFS
itself allocates densely. No broad APFS fidelity deferral or platform skip was
introduced.

[Codacy PR #3](https://app.codacy.com/gh/seapagan/terminal-file-manager/pull-requests/3)
at this exact source reports **91.18% diff coverage (5,409/5,932)** and
**−3.156 pp variation** against the unchanged **−1.0 pp** target. The variation
remains under the maintainer's accepted M2 decrease. Combined collection and
configured thresholds remain unchanged.

**The static-analysis gate remains blocked by three new generic unsafe-use
alerts** (`rust.lang.security.unsafe-usage.unsafe-usage`): Linux rename,
Windows rename and Windows sparse control. They point to the native boundaries
whose function-scoped unsafe allowances the maintainer approved. The audit
checks live borrowed handles, initialized/sized buffers, lossless native paths,
synchronous lifetimes and exclusive/no-fallback flags. Separate approval for
five call-site scanner comments remains pending; no scanner suppression or
remote finding disposition has been applied. This checkpoint does not declare
Codacy green or waive the static gate. Crash recovery remains the explicit
[pre-v1 reliability TODO](../TODO.md#pre-v1-reliability). PR #3 stays draft and
unmerged pending the maintainer's decision.

### Final sparse-allocation refusal correction

Source `51fe5f6ceac86188b4e172291950c9386bbea1a1` also refuses full destination
materialisation when the source uses more than half its logical size. The
earlier substantial-expansion check alone accepted a 75%-allocated source
becoming fully dense. A native dense-target regression reproduced that `Ok`
result before the correction, then required `Unsupported`, unchanged target
bytes and continued acceptance of an ordinary dense source. The guard runs
before stage commit and source removal; it adds no native API or dependency.

Its immediate unchanged clean `RUSTUP_TOOLCHAIN=1.95.0 cargo make verify` passed
in **46.74 s**, including **453 Linux tests**, two established child-entry skips
and mandatory xwin check, Clippy and build. The evidence-only `19bed4f` preceding
it passed its clean gate in **45.28 s**. Earlier checkpoint bytes remain intact.

[Rust CI 40023012170](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012170)
passed with actual native
[Linux 453](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012170/job/120652082331),
[macOS 433](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012170/job/120652081889)
and [Windows 412](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012170/job/120652082357)
tests passed, two established child-entry skips each. The new refusal regression
ran on all three hosts. Exact MSRV, source quality and
[combined coverage](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012170/job/120653747493)
passed. [Policy](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012103),
[Source Package](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012173),
[GitHub Actions Security](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012136)
and [Advisory Quality](https://github.com/seapagan/terminal-file-manager/actions/runs/40023012327)
also passed.

Codacy at this exact source reports **91.28% diff coverage (5,432/5,951)** and
**−3.110 pp variation** under the existing accepted M2 decrease. The same three
generic unsafe-use alerts still block static analysis. Approval for the five
audited call-site scanner comments remains pending; no suppression or remote
disposition has changed. Only this append-only evidence follows the tested
runtime source. Final pushed-head checks belong in the ignored ledger and
maintainer handoff; PR #3 remains draft and unmerged.

## M2 Claude review corrections — 24 October 2026

The maintainer authorised the nine reviewed items on the existing M2 branch.
All five narrow native-call scanner comments and their function-scoped unsafe
allowances are approved; the tenth review finding is not a defect. Earlier
acceptance evidence remains historical, including its pending-approval wording.

Preview replacement and safe-exit entry cancel the superseded preview. Late
results cannot authorise its replacement. Retry eligibility uses the same
validation as action submission and caches the result when the job finishes.
Execution refreshes retry identities for both direct and Queue callers; preview
preparation refreshes before counting. Jobs rendering reuses the layout used
for hitboxes and retains only visible rows. A release-mode 2,500-result fixture
with 40-component paths measured bottom redraw at 40.61 ms before and 13.77 ms
after; its final row remains reachable beyond 65,535 wrapped rows. With a
2,000-entry preview, 100 former clone-based retry queries took 37.76 ms;
10,000 cached queries took 3.32 microseconds. These are local measurements.

Allocation checks permit up to 64 KiB of incidental growth for block rounding
and inline-data differences. Larger full materialisation, and expansion from
below half the logical size to at least half, still fail before commit. The
75%-allocated materialisation regression uses a 1 MiB logical file so its
256 KiB expansion exceeds that explicit allowance. Ordinary 1-byte through
1 MiB-plus-one Copy/Move fixtures verify length, every byte and checksum;
existing native sparse-hole, trailing-zero, cancellation and retention tests
remain. These checks do not promise identical extent maps or universal
compression preservation. At this M2 checkpoint, TFM refused NTFS-compressed
sources during preflight.

The final allocation correction replaces the half-size and full-size thresholds
with a direct growth limit for sources allocated below their logical length:
destination allocation may exceed source allocation by at most 64 KiB.
Dense sources retain their existing bypass for native preallocation differences.
This also refuses intermediate expansion, including 600 KiB
to 900 KiB for a 1 MiB file. Deterministic regressions cover unchanged and reduced
allocation, the exact 64 KiB boundary, one byte beyond it, full expansion and
counts near `u64::MAX`. The [current transfer policy](../README.md#work-with-files)
allows NTFS-compressed files to be copied or moved as logical bytes.

The first signed state/UI commit passed unchanged clean Rust 1.95.0 full local
verification, including mandatory xwin check, Clippy and build: 458 Linux tests
passed, with the two established owned-child entry skips. Final-head native
and hosted proof will be recorded in the ignored ledger and maintainer handoff.
PR #3 remains draft and unmerged.

Directory claims now inventory native descendant identities without following
links or crossing known mount boundaries. Complete disjoint inventories allow
two independent directory jobs; shared objects, ancestry, private staging and
Trash namespaces still conflict. Incomplete or changed inventories retain broad
claims, including through quarantine. This is process-local coordination with
fresh validation, not isolation from arbitrary external writers. Windows
non-ASCII namespace comparisons still serialize where native case equivalence
cannot be established by the existing path policy.

Rename permits a destination that resolves to the selected entry only after
proving the same native parent and object, an exact selected directory-entry
name and no separately enumerated target name. Native exclusive/no-replace
rename remains mandatory. Success also requires the requested filename spelling
and object identity. Native fixtures cover Unicode case changes, files and
nonempty directories, hard-link refusal and source replacement. Windows/macOS
fixtures require an actually case-insensitive test volume; Linux exercises its
sensitive volume. No extra FFI or unsafe allowance was added. The Apple native
exclusive-rename path explicitly supports the same-entry case-only operation.

Exclusive rename maps ENOSYS, ENOTSUP and EOPNOTSUPP as unsupported mechanisms.
EINVAL retains its native error and errno because invalid ancestry and paths
can produce it. An actual descendant-rename regression reproduced the earlier
misclassification. No error enables an overwrite or copy/delete fallback.

Linux Trash now shares its immutable approval with the native adapter. Each
root receives a complete, cancellable, no-follow membership and metadata check
immediately before native submission. This replaces the separate whole-job
recapture and the per-root construction of another Preview map; direct
`LinuxTrash::put` callers retain a full fresh recursive guard. Distinct approved
roots can finish independently when another root changes. Native mount-table
evidence starts before preparation and covers the final walk and rename.

A deterministic native fixture reproduced successful recycling of a nested file
changed after confirmation validation. The corrected path refuses late writes,
replacement objects, new descendants and substituted directory symlinks, and
acknowledges cancellation without recycling. It preserves original/replacement
bytes and identities, the outside sentinel and existing Trash contents; owned
reservation metadata is cleaned up. Destructive claim acquisition reuses only
the immutable approved identities; execution still validates current scope.
Future destination names also claim their native parent identity, protecting
opaque bind/junction aliases, and private staging requires native identity.

For 5,000 owned files, the measured capture/approval/final-scope validation
subtotal was 203.41 ms before. The revised confirmation-plus-final-validation
subtotal was 134.90 ms; the removed scan measured 69.21 ms in the revised
fixture. These figures exclude coordinator acquisition, native recycling and
fixture creation; the final filesystem walk remains mandatory. No watcher,
shared modal framework, dependency or additional security exception was added.

## PM3-03: Create empty file

CreateFile regressions cover zero-byte regular files, Unicode input, file/directory
and symlink collisions, permission errors, invalid names and cancellation.
Buffer/input tests exercise the shared Create Directory form, semantic colours,
monochrome focus, small terminals, clickable controls and configurable shortcuts.
Native terminal tests exercise Shift+F7 and Alt+N through PTY/ConPTY.
Refresh tests protect the originating pane, newer cursor/selection/navigation
changes, failed refresh recovery, completion during an older scan and hidden-file
visibility. Jobs retry tests switch the active pane before registering the retry
and protect both panes' cursors. Footer regressions retain the original 80-column
Info and 100-column Mark contracts. Windows-only tests cover reserved names,
legitimate device-like names, stream syntax and rendered error feedback, including
`a:b`. Unix permission tests protect denial without mutation and restoration on
panic; root execution skips the denial case. Pattern navigation tests preserve
the preview cache. See the accepted/merged checkpoint above for final native
platform results; Linux cross-builds do not establish Windows runtime proof.

## PM3-04: Help document and jump picker

Focused tests cover the seven sections, every effective action, wrapped anchors,
stable fuzzy ranking, configured keys, empty/no-result queries, keyboard/mouse
jumps, inner-first Esc and pane/operation isolation. TestBackend checks cover
1/12/20/40/80/120-column bounds, resize clamping, title/result hit regions,
landing highlights and colour/monochrome styles. The native PTY/ConPTY scenario
opens Help, searches Trash, jumps and closes both layers without changing its
owned sentinel. Each Esc waits for the restored document or pane before the
next key. A native Windows event probe checks ConPTY interpretation of the
original raw Esc/Esc/q batch; controller tests retain independent Esc presses,
Alt+q isolation and ignored release events. Platform execution results belong
to the delivery checkpoint;
xwin alone does not establish Windows runtime behaviour.

Context Help regressions cover F1 and exact title-button cells/hit regions,
Unicode titles, optional controls, 1/20/40/80/120-column layouts, short terminals,
colour depths and monochrome. Parent restoration tests retain pattern text,
mode, case, focus and scroll; operation fields/action geometry; conflict choice
and Apply to all; Jobs evidence/scroll; and metadata scroll. Help blocks paste,
Enter, shortcuts and clicks from reaching parent operations. Configured metadata
keys appear in contextual text; exact Ctrl+c retains safe-exit routing. Native
terminal input covers F1, literal question marks and resumed pattern editing.

Configured-binding rendering also covers metadata count/cancel hints, the Close
control, startup Jobs hints and failure-detail routes. The regression reassigns
c, Esc, F9 and Alt+j and checks the actual F11/F6/F1 labels in TestBackend cells.
Default labels and existing narrow-terminal safety tests remain in force.

Readability regressions inspect TestBackend cells in colour and monochrome:
Help headings use a distinct light cyan or bold underline in monochrome,
retain that style through scrolling and landing-highlight expiry, and keep
Header/Key/Value styles unchanged. Create File/Directory parent labels
and paths retain their hierarchy, and search/preview/job/conflict explanations
remain readable. Existing disabled-action and narrow-terminal hit tests retain
their safety assertions, including the complete 80-column Alt+Enter Info control.

Help polish regressions cover compact section rows, command-detail click targets,
query/result separation, narrow result geometry and Unicode query cursor bounds.
Context prose tests check word boundaries, wide/combining graphemes, configured
Unicode/backtick shortcuts, semantic key styles and case-sensitive safety text.
Parent focus/state restoration and the 80-column Info contract retain their
existing behavioural tests. Help descriptions avoid internal milestone labels.

Shared close-control regressions check exact `[?]─[×]` cells, Unicode titles,
colour/monochrome and narrow bounds. Clicks follow Esc for operation preview
cleanup, creation cancellation, conflict cancellation, Jobs, metadata and safe
exit. Context and picker close retain their parent and its state. Adjacent and
non-left clicks cannot submit or dismiss a form; the Help Jump control has a
separate hit region.

Unified Help-key regressions check the `? / F1` shortcut column, main Help
synonyms, contextual topics, parent focus restoration and literal question marks
in pattern, operation and incident text fields. Repeated/released or modified
function keys cannot open another layer. A native PTY/ConPTY scenario opens the
main document with F1 and contextual Help with ? from a non-editor control.

Help ordering regressions place Refresh in Navigation and unavailable Viewer/Editor
last in Views & Metadata. They cover practical order across all seven sections,
configured bindings (including otherwise unbound view controls), deterministic
search ties, and rendered jumps to moved actions at 20/40/80/120 columns without
dispatching those actions. Metadata checks reject duplicate rows and verify lookup
fields/priority. An exhaustive match generated from the same rows rejects missing
Actions at compile time.

View Options, View Profiles and Save Profile use the shared measured shell.
Focused regressions inspect semantic `[?]─[×]` cells without underlines at all
colour levels, row hit regions, padding, wrapped Unicode names and narrow resize
bounds. Both Help keys preserve selection, settings and parent geometry; Save
Profile keeps literal `?`, and F1 opens its Help. Help blocks parent edits and
clicks. Closing Help, name editing and the profile list dismisses one layer per
click or Esc without saving. Existing profile application, replacement and
persistence tests remain in force. Native PTY/ConPTY coverage exercises both menu
Help topics, literal profile-name input, F1, restored parents and safe exit.
