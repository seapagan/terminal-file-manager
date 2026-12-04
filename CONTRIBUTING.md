# Contributing

Keep changes focused, preserve the current CLI and platform contracts, and add
behavioural regression tests for functionality or bug fixes. Prefer tests of
observable behaviour over tests of implementation details. Document new public
APIs, and avoid speculative infrastructure or dependencies without a concrete
need.

## Source and package

The [repository](https://github.com/seapagan/terminal-file-manager) contains
application source, tests, installer and release tooling, and CI configuration.
The Cargo package includes Rust sources, application/native tests, README,
both licences and required Cargo metadata. Local planning material and development support
utilities are excluded. Inspect the package with:

```sh
cargo make package-list
```

`cargo make package` validates the package. Both package commands require clean
packaged sources. Any previous manual `--allow-dirty` evidence is interim only;
it cannot replace the strict postcommit gate.

## Rust version and dependencies

The minimum supported Rust version (MSRV) is declared in `Cargo.toml` as
`rust-version = "1.95.0"`. TFM uses Rust edition 2024 and a version 4 lockfile.
The manifest is the authority for the supported floor; developer tooling may
need a newer compiler. There is no repository toolchain override: local commands
use your Rustup default (or an explicitly selected toolchain). Install the
components used by local verification for that toolchain:

```sh
rustup component add rustfmt clippy llvm-tools-preview
```

CI selects its compiler and components explicitly. Install the exact MSRV
toolchain for compatibility checks:

```sh
rustup toolchain install 1.95.0 --profile minimal --component clippy,rustfmt
```

Before adding or upgrading dependencies, check upstream release notes, licence
and security policy, compiler requirements and target compatibility. Keep
`Cargo.lock` reproducible and run `cargo make msrv`. Changing the declared MSRV
requires explicit approval. SSH/SFTP integration must additionally validate the
actual adopted dependency graph and its supported native targets; historical
feasibility results do not certify a future shipping build.

## Current CLI

The Cargo package is `terminal-file-manager`; the executable is `tfm`.
`tfm` browses the shell cwd; `tfm DIRECTORY [OTHER_DIRECTORY]` accepts up to two
native paths. `-2` / `--two-panes`, two paths or `two_panes = true` request dual
startup. One explicit path initializes both panes. Browsing requires a terminal
on stdin/stdout. `--` accepts leading-hyphen paths. Explicit-path failures never
substitute another path.
`tfm --help` / `-h` and `tfm --version` / `-V` print output and return 0;
unsupported arguments and startup failures report stderr and return 2.
M1 browsing is read-only; Enter never launches files. See README for bindings
and lazy preferences. `Q` saves current local locations, relative-path base and
layout; ordinary quit never replaces that session. `--restore-session` or `restore_session = true`
opts into restoration; explicit paths override the configured default.
`--save-session` validates and records startup locations, relative-path base and
layout without a TUI.
Tests use owned fixtures and isolated HOME/config values.

Native PTY tests use portable-pty on Unix and ConPTY on Windows. Their ignored
`terminal_child` entry point is deliberately invoked by the parent restoration
test; it is not an untested feature skip. Windows-only metadata tests must run
on Windows; Linux xwin supplies compile/lint/build evidence only. Rendering and
input tests use cached state/TestBackend, independently of a real terminal.

## Local verification

Install [stable Rust](https://www.rust-lang.org/tools/install) with `rustfmt`,
Clippy and `llvm-tools-preview`, plus
`cargo-make`, `cargo-nextest`, `cargo-llvm-cov`, `cargo-audit`, `cargo-deny`,
`actionlint`, `ShellCheck` and `zizmor`. Full verification also uses Python
3.10+, Ruff, mypy and Lizard 1.24.3 for static support-code checks and source
complexity analysis. Install and verify required tools before running the
corresponding tasks; missing prerequisites must not be treated as passing.
Native Git integration tests also require a Git executable on PATH.

On Windows, Linux and macOS, [uv-managed Python](https://docs.astral.sh/uv/guides/install-python/)
is an alternative when your system interpreter is missing or unsuitable. To
expose unversioned `python` and `python3` executables on PATH:

```sh
uv python install --default
uv python update-shell
```

Open a new terminal after updating PATH and check `python --version` (Windows)
or `python3 --version` (Unix). These commands expose a base interpreter;
project virtual environments remain separate. You do not need a repository
`.venv` to run the support scripts. Install the listed QC tools on PATH too.

On Linux, macOS and Windows, `cargo make verify-infra` requires PowerShell 7
(`pwsh`) on PATH and PSScriptAnalyzer 1.25.0. Install the module from a
PowerShell 7 session:

```powershell
Install-Module -Name PSScriptAnalyzer -RequiredVersion 1.25.0 -Scope CurrentUser
```

| Command | Purpose |
| --- | --- |
| `cargo make verify-fast` | Smaller development subset: native Rust formatting, checks, strict Clippy, tests, doctests, docs and builds; no packaging/MSRV |
| `cargo make verify` | Full host-applicable precommit development gate: Rust, coverage, complexity/maintainability, static support-code checks, dependency and workflow security, and required cross-checks including Linux xwin; no packaging/MSRV |
| `cargo make verify-postcommit` | Full exact-MSRV checks including packaging, then strict current-toolchain packaging, on clean committed sources before push |
| `cargo make package` | Strict current-toolchain package build and verification |
| `cargo make package-list` | Optional strict package inventory diagnostic; does not compile or verify the crate |
| `cargo make verify-infra` | Tooling checks and tests, including PSScriptAnalyzer for the PowerShell SSH launchers, Python and installer checks, and CI/release harness tests |
| `cargo make ssh-fixture-psscriptanalyzer` | Lint the PowerShell SSH launchers |
| `cargo make test` | Native Rust tests through Nextest |
| `cargo make doctest` | Independent Rust documentation tests |
| `cargo make coverage` | Instrumented Rust test coverage and LCOV |
| `cargo make coverage-html` | HTML coverage report (`cargo make test-html` is an alias) |
| `cargo make msrv` | Full check against the exact declared Rust version |
| `cargo make audit` / `cargo make deny` | Dependency advisory and licence/source/ban policy |
| `cargo make complexity` | Source complexity report, including maintained tests |

`cargo make verify` selects `verify-linux`, `verify-macos` or `verify-windows`
for the host; `cargo make quality` follows the same routing. It does **not** run
tooling self-tests. Run `verify-infra` when support scripts, installer/verifier
code, or CI harnesses change, and when explicitly checking that infrastructure.
Its preflight reports missing requirements before testing and distinguishes
foreign-host suites as *not applicable*. All retained individual Make tasks
remain available for focused work.

Use these three invocations at the appropriate stage:

```sh
# Development, before every commit (dirty source allowed):
cargo make verify

# After committing, once the intended tracked tree and index are clean, before push:
cargo make verify-postcommit

# Optional package inventory diagnostic, when needed:
cargo make package-list
```

`verify-postcommit` runs the full `msrv` task, including exact-MSRV packaging,
and the separate `package` task with the active development compiler. Keep both
compiler/package checks. It first checks Git for a committed HEAD and refuses
staged, unstaged tracked or nonignored untracked changes before either task.
Git inspection errors stop the gate; ignored local files may remain.
The individual `msrv`, `msrv-version`, `package` and
`package-list` commands remain available and strict. No aggregate requires
`package-list`. CI continues to enforce its separate exact-MSRV and Source
Package jobs, including the hosted package inventory policy.

### Native Windows setup

Enable [Windows Developer Mode](https://learn.microsoft.com/en-us/windows/advanced-settings/developer-mode)
for symbolic-link test fixtures. Without the required privilege, Windows can
return error 1314 (`ERROR_PRIVILEGE_NOT_HELD`). An elevated terminal is an
alternative; ordinary development does not require elevation.

`verify-infra` exercises PowerShell 7 and Windows PowerShell 5.1. Both hosts must
permit local scripts under your execution policy. The legacy checks start with
the default Windows PowerShell module search path.

### Linux Windows cross-verification

**Full Linux `cargo make verify` always includes `cargo make verify-xwin`.**
This requires `cargo-xwin` 0.23.1, `clang-cl`, `lld-link`, `llvm-lib`, and the
active Rust toolchain's `x86_64-pc-windows-msvc` target:

```sh
rustup target add x86_64-pc-windows-msvc
```

The task performs locked check, warning-denying Clippy and build validation for
Windows MSVC. It does not execute Windows binaries or replace native Windows
CI. Cross-builds also provide no native macOS execution proof. On non-Linux
hosts, run the appropriate native full gate and report that
Linux `xwin` verification has not been performed.

### Warnings and completion

A successful exit code does not mean a warning-free result. Inspect and report
non-fatal findings from `cargo audit`, `cargo deny`, complexity analysis and
other verification tools; investigate worthwhile findings rather than quietly
ignoring them. Do not weaken gates or introduce suppressions simply to obtain
green results. Run the full applicable `cargo make verify` gate before committing,
and rerun it if relevant source, tests or configuration changes afterward.
After the final relevant commit, require a clean tracked tree and index and run
`cargo make verify-postcommit` before pushing. Rerun it after further commits.
Neither `verify` alone nor `verify-fast` alone certifies readiness to push.
Stop when a meaningful check fails; incomplete or interrupted checks are not
passes. Inspect complexity and Codacy findings alongside other advisory output.

## Testing and coverage

Use isolated, deterministic tests with disposable paths and configuration.
Test filesystem behaviour on appropriate native operating systems, including
platform-specific file metadata, permissions and links. Never run destructive
tests against real user data or credentials. Keep Rust unit, integration and
doctest coverage aligned with the behaviour actually implemented.

Rust CI tests on **Linux, macOS and Windows**. Each native job exports LCOV and
LLVM JSON from the same test profiles. The aggregation job validates both formats
and merges source-function groups and branch locations into `coverage.lcov`.
It retains the `coverage-linux`, `coverage-macos`, `coverage-windows` and
`coverage-combined` artifacts for 14 days. The combined artifact includes
`coverage-summary.json` with the native LLVM summaries and combined LCOV counts.
It also uploads coverage to
Codacy when `CODACY_PROJECT_TOKEN` is available in an eligible context. Coverage
collection and artifact validation do not depend on that token. No percentage
threshold is currently enforced; set a measured, justified threshold once
there is representative application code. `cargo make coverage` writes
`target/llvm-cov/coverage.lcov` and `target/llvm-cov/coverage.json`;
`cargo make coverage-html` writes HTML to `target/llvm-cov/html`.

LLVM groups instantiations by the first region in a function's main-view file.
The merger reproduces that rule and checks native function summaries and every
instantiation's LCOV name, line and execution count against JSON. Branch IDs are
local to an export; the merger checks LLVM's native enumeration before combining
branches by function location, branch range, definition files and expansion call
sites, including intermediate definition files. It checks complete expansion
records and counters against the owning functions before merging. It supports
LLVM's unified and separate branch-instantiation exports. It rejects conflicting
checksums, incomplete reports, unsupported LCOV fields and ambiguous identities.
LLVM JSON 3.1.0 is the supported schema. MC/DC and folded branch exports whose
records cannot reproduce native summaries fail explicitly.

Native LLVM line and branch summaries describe function groups; their counts can
differ from detailed records when functions overlap or macros expand. The merger
preserves these native summaries in its JSON diagnostics, checks line records
against LLVM segments, and calculates combined LCOV summaries from the emitted
unique records. Generic instantiations and build-specific Rust symbols therefore
do not inflate the combined function denominator.

Infrastructure regressions are retained locally under `verify-infra` rather
than executed in every routine CI run. The Python support matrix is available
as a manually dispatched workflow. Developer-facing quality, MSRV, policy,
workflow security and package checks remain ordinary CI responsibilities.

## SSH/SFTP interoperability

### Container server matrix

Use Docker with a Linux container engine and BuildKit (`docker buildx`).
The Linux client image supplies Rust, OpenSSH and all build and test tools.
On Linux, macOS or WSL2, run from the checkout with the system shell. On WSL2
with Docker Desktop, enable integration for your distribution first.

```sh
tests/fixtures/ssh/run.sh smoke
tests/fixtures/ssh/run.sh full
tests/fixtures/ssh/run.sh debian
```

On Windows, use a Linux-container engine and run from the checkout in a
Windows PowerShell terminal.

```powershell
.\tests\fixtures\ssh\run.ps1 smoke
.\tests\fixtures\ssh\run.ps1 full
.\tests\fixtures\ssh\run.ps1 debian
```

Smoke is the default. It runs Debian OpenSSH, AsyncSSH and SFTPGo. Full adds
Ubuntu, Fedora, AlmaLinux, Arch, Alpine and openSUSE. Use a server name from
[images.csv](tests/fixtures/ssh/images.csv) to run one row. The Arch image
requires AMD64 emulation when the Docker engine runs on ARM64.
[Docker multi-platform builds](https://docs.docker.com/build/building/multi-platform/)

The runner builds one Linux TFM client, reuses BuildKit's Cargo caches and
runs the same tests against each server. The browsing test opens an SSH
connection through the normal TFM dialogue and navigates the remote pane. It
also checks first-use confirmation, hashed host entries and changed-key refusal.
Containers create the credentials, agent and remote files. The runner uses an
internal Docker network, publishes no ports and removes its containers, network
and fixture volume on exit. The run log records server versions, image IDs and
timings.

Run the applicable matrix on the candidate revision before committing.

| Tier | When to run it |
| --- | --- |
| Smoke | Shared browser, rendering or navigation changes that affect remote panes. |
| Full | Changes to SSH/SFTP production code, dependencies, authentication, host trust, connection lifecycle or fixtures. Also run full at SSH/SFTP stage completion and for final release verification. |
| None | Unrelated local functionality. |

If both tiers apply, the full run covers smoke. If Docker is unavailable,
explicitly report which matrix verification remains outstanding.

For interactive SSH and TOTP, run `tests/fixtures/ssh/run.sh manual` or
`.\tests\fixtures\ssh\run.ps1 manual`. The fixture supplies Zsh, OpenSSH,
TOTP tools and TFM inside Docker. Pass the path to a native TFM executable
as the next argument to test it against the same disposable server.
[Manual fixture quick start and phone enrolment](tests/fixtures/ssh/README.md#manual-ssh-and-totp-fixture)

### Native client and server

Run the shared contract with a native TFM build and a native OpenSSH server on
loopback. From the checkout on Linux, macOS or Windows, run:

```sh
pwsh -NoProfile -File tests/fixtures/ssh/run-native.ps1
```

Use PowerShell 7.2 or newer and a native Rust toolchain. On Linux and macOS, run
as a regular user with `sshd` at `/usr/sbin/sshd` and `ssh-keygen`, `ssh-agent`
and `ssh-add` on `PATH`. On Windows, install the Windows OpenSSH Server
feature and run from an elevated console under a local account. The launcher
uses a temporary scheduled task for the daemon and leaves the installed
service alone.

The native run uses disposable keys for the current account and a separate
agent on Unix. The Docker matrix covers password authentication. The Windows
run leaves the shared agent pipe alone. Linux checks a non-UTF-8 filename.
macOS and Windows check the exact bytes of a Unicode filename.

The native run checks listings and navigation on one loopback port. On a
second port, OpenSSH denies `opendir` so the suite can check that TFM reports
`Permission denied`. The Docker matrix tests filesystem permissions.

### GitHub Actions

The **SSH interoperability** workflow runs smoke on pull requests that change
SSH/SFTP, shared remote-pane code, dependencies or fixtures. Smoke runs three
container servers and native jobs on Ubuntu 24.04 x64, macOS 15 ARM64 and
Windows Server 2025 x64. A new PR revision cancels its earlier smoke run.

Use **Run workflow** to choose a ref, `smoke` or `full`, and a target. Use
`both`, `container`, `native`, `server:debian` or `runner:macos-15`. For a
single server, use a name from `images.csv`. For a single native job, use its
GitHub runner label. Full runs all nine container servers and adds Ubuntu
26.04 x64, Ubuntu 24.04 ARM64, macOS 15 Intel, Windows Server 2022 x64 and
Windows 11 ARM64 to the native matrix. The Windows pane test checks the
restored console buffer through the Windows console API.

The weekly full run starts Mondays at 04:23 UTC on `main`. The schedule and
**Run workflow** button require the workflow on `main`. Once GitHub registers
the workflow, you can use the CLI to run full on a candidate branch:

```sh
gh workflow run ssh-interoperability.yml --ref feat/m3-ssh-sftp -f tier=full -f target=both
```

Run interoperability separately from `cargo make verify`. Ordinary CI runs
the fast SSH regressions.

## Release and installer checks

Release archives are named `terminal-file-manager-vX.Y.Z-<target>.tar.gz` on
Unix and `.zip` on Windows, each with an exact-name `.sha256` sidecar. Each
archive contains five root-level regular files: `tfm` (or `tfm.exe`),
`LICENSE-MIT`, `LICENSE-APACHE`, `THIRD_PARTY_NOTICES.md` and `README.md`.

The nonpublishing eight-target release rehearsal is **manual-only**. It checks
binary architecture and ABI requirements, checksums, archive contents and
native installer acceptance before any public release is considered. Linux GNU
builds target a maximum GLIBC requirement of 2.28; MUSL builds are checked for
static linkage. The [acceptance record](docs/acceptance.md) links the completed
M0 native rehearsal. Repeat distribution acceptance for the final shipping graph
and release artifacts; historical scaffold or dependency-probe runs do not
certify a finished release.

The Unix and Windows installers validate downloaded archive hashes, executable
architecture and exact `tfm --version` before replacement. They use staging and
preservation/recovery safeguards; do not weaken them when changing installers.
Unix candidate execution can fail when the temporary filesystem restricts
execution, for example with `noexec`. In that case, set `TMPDIR` to a writable
directory on an executable filesystem and retry. Other launch failures need
their own diagnosis. The installers reject linked destination ancestors; use
an explicit physical installation path when that restriction applies.

For focused offline acceptance using an existing release archive:

```sh
sh tests/installers/unix.sh --real-archive ARCHIVE TARGET VERSION BINARY
pwsh -NoProfile -File tests/installers/windows.ps1 -RealArchive ARCHIVE -Target TARGET -Version VERSION -Binary BINARY
```

Use only disposable destinations. The matching native host and necessary tools
are required. Installer tests must not download public releases by default.
These checks belong to infrastructure verification or release certification,
not every ordinary Rust CI run.

## Windows Trash confirmation checks

The ignored `manual_windows_trash_` library tests use owned native fixtures.
Announce each test and obtain the maintainer's readiness before running it.
Run one at a time with `cargo nextest run --lib --all-features --locked
--run-ignored only --no-capture -E 'test(TEST_NAME)'`. Ordinary recycling should
need no Shell response. The refusal test requires **No**; the approval test
requires **Yes** in the permanent-deletion warning. Never automate these answers.

For the warning tests, set `TFM_WINDOWS_TRASH_TEST_BYTES` above the existing
volume's Recycle Bin limit, up to 64 GiB. They create a sparse file and an owned
hard-link recovery anchor; do not change Windows settings or fill the bin.
The approval test expects successful irreversible deletion with no recycle
receipt. TFM trusts Windows to enforce the permanent-deletion warning; its
callback does not independently prove consent. Unverified completion remains critical.

The executable ConPTY approval test runs on hosted Windows or with
`TFM_WINDOWS_TRASH_NATIVE=owned-fixtures`. It leaves one owned recoverable fixture
in the native bin. The library receipt test separately restores its exact native
receipt and verifies the original object and payload.

## Changes, commits and reviews

Keep commits coherent and use imperative Conventional Commit subjects.
Inspect both staged and unstaged diffs before committing. Follow the repository
and global agent instructions for approvals, GPG signing, sign-off and delivery.
Do not commit local agent instructions or private plans. `CHANGELOG.md` is
maintainer-owned: do not edit, reformat or regenerate it.

Update README, CLI help and other public documentation when behaviour changes.
When reporting completion, distinguish actual local checks from hosted results,
list any outstanding warnings or untested platforms, and never describe an
unexecuted test as passed.
