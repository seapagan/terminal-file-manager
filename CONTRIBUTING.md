# Contributing

Keep changes focused. Preserve the CLI and platform contracts, and add
regression tests for observable behaviour. Document new public APIs and update
the README and Help when user-facing behaviour changes.

## Build from a checkout

The Cargo package is `terminal-file-manager` and the executable is `tfm`.
Clone using the [source installation steps](README.md#install-from-source).
With `cargo-make` on PATH, build and run from the checkout:

```sh
cargo make build
cargo run --locked -- -2 . ..
cargo make release-build
```

The manifest sets the exact minimum supported Rust version (MSRV) to
`1.95.0`. TFM uses Rust edition 2024 and a version 4 lockfile. Local commands
use your Rustup default unless you select another toolchain. CI selects its
toolchain in the workflow. Developer tools can require a newer compiler.

Keep builds locked. Before changing dependencies, check upstream release
notes, security and licence policy, exact MSRV and all supported targets. Run
`cargo make msrv`. A change to the declared MSRV requires approval.
Use native interoperability and ABI evidence for the adopted SSH graph.

## Verification

Install [stable Rust](https://www.rust-lang.org/tools/install), Git and the
following development tools on PATH:

- Rust components `rustfmt`, `clippy` and `llvm-tools-preview`.
- `cargo-make`, `cargo-nextest`, `cargo-llvm-cov`, `cargo-audit` and `cargo-deny`.
- Python 3.10 or newer, Ruff, mypy and Lizard **1.24.3**.
- actionlint, ShellCheck and Zizmor.

```sh
rustup component add rustfmt clippy llvm-tools-preview
rustup toolchain install 1.95.0 --profile minimal --component clippy,rustfmt
```

For Python, you can use [uv](https://docs.astral.sh/uv/guides/install-python/).
Run `uv python install --default` and `uv python update-shell`, then reopen
your terminal. Check `python --version` on Windows or `python3 --version` on
Unix. The support scripts can use a base interpreter without a project venv.

| Command | When to run it |
| --- | --- |
| `cargo make verify-fast` | Iterate on native Rust formatting, lint, tests, docs and builds. |
| `cargo make verify` | Before every commit. Runs native Rust, coverage, maintainability, support-code and dependency/workflow policy checks, plus required host checks. |
| `cargo make verify-postcommit` | Before push, on a clean committed tree. Runs the full exact-MSRV gate including packaging, then strict packaging with the development toolchain. |
| `cargo make verify-infra` | When changing support scripts or tests, installers, verifiers or CI harnesses. |
| `cargo make test` / `cargo make doctest` | Run native Rust tests via Nextest or independent Rust documentation tests. |
| `cargo make coverage` / `cargo make coverage-html` | Write LCOV and JSON or HTML under `target/llvm-cov/`. `test-html` is an alias for `coverage-html`. |
| `cargo make msrv` | Run the exact manifest MSRV gate. |
| `cargo make package` / `cargo make package-list` | Build and verify the source package or inspect its inventory. |
| `cargo make audit` / `cargo make deny` | Check advisories or dependency licence, source and ban policy. |
| `cargo make complexity` | Inspect the Lizard findings, including maintained tests. |

`verify` selects the full gate for Linux, macOS or Windows. It excludes the
MSRV, packaging and tooling self-tests. Run the separate interoperability
suite when its [policy](#sshsftp-interoperability) applies.

The source package contains Rust sources, application tests, README, licences,
third-party notices and Cargo metadata. It excludes development tools and
private material. The strict postcommit gate checks for a clean index and
worktree, including nonignored untracked files. Repeat it after further commits.
A package built with `--allow-dirty` gives interim evidence only.

Inspect non-fatal audit, dependency, complexity and Codacy findings even when
commands exit zero. Resolve gate failures before delivery and rerun after
changing relevant source, tests or configuration. Keep thresholds and reviewed
suppressions intact unless the maintainer approves a policy change.
Report missing prerequisites as blockers and incomplete or interrupted
verification as outstanding. Record a pass only after the required checks finish.

### Native Windows

Enable [Windows Developer Mode](https://learn.microsoft.com/en-us/windows/advanced-settings/developer-mode)
for symlink fixtures. An elevated console also supplies the required privilege
if Windows reports error 1314 (`ERROR_PRIVILEGE_NOT_HELD`).

### Linux Windows cross-verification

Full Linux `cargo make verify` requires `verify-xwin`. Install `cargo-xwin`
**0.23.1**, `clang-cl`, `lld-link` and `llvm-lib`, then add the target to the
active Rust toolchain:

```sh
rustup target add x86_64-pc-windows-msvc
```

The task checks, lints and builds locked Windows MSVC targets. Use native
Windows tests for runtime evidence. On other hosts, run the native full gate
and record that Linux xwin remains outstanding if it has yet to run.

### Infrastructure and PowerShell

On Linux, macOS and Windows, `cargo make verify-infra` requires PowerShell 7
(`pwsh`) on PATH and PSScriptAnalyzer **1.25.0**. Install the module in PowerShell 7:

```powershell
Install-Module -Name PSScriptAnalyzer -RequiredVersion 1.25.0 -Scope CurrentUser
```

Run `cargo make ssh-fixture-psscriptanalyzer` to lint the launcher scripts
on their own. On Windows, both PowerShell 7 and Windows PowerShell 5.1 must
permit local scripts through execution policy. The legacy checks reconstruct
the default Windows PowerShell module search path. `verify-infra` reports
missing prerequisites and distinguishes foreign-host checks as inapplicable.
The Python support matrix can also run through a manual GitHub Actions dispatch.

## Testing and coverage

Use disposable paths and isolated HOME and config values. Test filesystem
metadata, permissions and links on their native platforms. Never use real user
data or credentials in destructive tests.

Native terminal tests use portable-pty on Unix and ConPTY on Windows. The
parent restoration test invokes the ignored `terminal_child` entry point
as a subprocess. Most rendering and input tests use cached state and
Ratatui's TestBackend.

Native Rust CI on Linux, macOS and Windows publishes LCOV and LLVM JSON. The
combined job validates and merges them, then uploads to Codacy when the
workflow has an eligible `CODACY_PROJECT_TOKEN`. Missing credentials skip the
upload. Collection and artifact validation still run. The local coverage tasks
report measurements without a minimum percentage gate. Codacy applies its
existing hosted coverage policy. The three native artifacts, the combined LCOV
and its `coverage-summary.json` are retained for 14 days. See
[coverage aggregation](docs/architecture.md#coverage-aggregation) for the merge
contract.

## SSH/SFTP interoperability

Run the applicable matrix before committing. Run it separately from
`cargo make verify`.

| Tier | When to run it |
| --- | --- |
| Smoke | Shared browser, rendering or navigation changes that affect remote panes. |
| Full | Changes to SSH/SFTP production code, dependencies, authentication, host trust, connection lifecycle or fixtures. Also run full at SSH/SFTP stage completion and for final release verification. |
| None | Unrelated local functionality. |

Full covers smoke when both apply. If Docker is unavailable, report the
outstanding verification.

### Container server matrix

Use Docker with a Linux container engine and BuildKit (`docker buildx`).
On Linux, macOS or WSL2, run the system shell launcher from the checkout.
On WSL2 with Docker Desktop, enable integration for your distribution.

```sh
tests/fixtures/ssh/run.sh smoke
tests/fixtures/ssh/run.sh full
tests/fixtures/ssh/run.sh debian
```

On native Windows, use a Windows PowerShell terminal with the Docker Linux
container engine:

```powershell
.\tests\fixtures\ssh\run.ps1 smoke
.\tests\fixtures\ssh\run.ps1 full
.\tests\fixtures\ssh\run.ps1 debian
```

Smoke is the default and covers Debian OpenSSH, AsyncSSH and SFTPGo 2.8.
Use `full` for every server in [images.csv](tests/fixtures/ssh/images.csv),
or pass a server name to run just that row. Debian includes a two-server
relay, MFA and ProxyJump. Use `debian-trash` for the Debian Trash checks alone.
Arch requires AMD64 emulation on ARM64 Docker engines. See the
[fixture guide](tests/fixtures/ssh/README.md) for isolation, native fixture
prerequisites and the interactive SSH/TOTP walkthrough.

### Native client and server

With PowerShell 7.2 or newer, a native Rust toolchain and OpenSSH, run the
shared tests against a native loopback server. Check the
[host prerequisites](tests/fixtures/ssh/README.md#native-openssh-fixture) first.

```sh
pwsh -NoProfile -File tests/fixtures/ssh/run-native.ps1
```

On Linux, add `-IsolatedPassword` to that command for a disposable
password-enabled OpenSSH account. It requires the additional host
prerequisites in the fixture guide. The hosted `native-password` workflow
target covers disposable macOS and Windows accounts without changing a
contributor's local SSH service or credentials.

### Hosted matrix

GitHub Actions runs smoke for pull requests touching SSH/SFTP, shared
remote-pane code, dependencies or fixtures. A new revision cancels the
previous smoke run. Smoke uses the three container servers plus Ubuntu 24.04
x64, macOS 15 ARM64 and Windows Server 2025 x64. Full adds the remaining
container servers and Ubuntu 26.04 x64, Ubuntu 24.04 ARM64, macOS 15 Intel,
Windows Server 2022 x64 and Windows 11 ARM64.

Choose `smoke` or `full` and a target of `both`, `container`, `native`,
`server:<name>` or `runner:<label>` in **Run workflow**. The manual control
and Monday 04:23 UTC schedule require the workflow on `main`. For example:

```sh
gh workflow run ssh-interoperability.yml --ref BRANCH -f tier=full -f target=both
```

## Release and installer checks

The manual [release rehearsal](.github/workflows/release-rehearsal.yml) builds
all eight targets without publishing. It verifies ELF, Mach-O and PE
architecture, GNU glibc requirements at most 2.28, static MUSL linkage,
archive contents, SHA256 and native offline installation. Repeat this for the
final shipping graph and artifacts. See [acceptance](docs/acceptance.md) for
evidence tied to specific source commits.

Archives use `terminal-file-manager-vX.Y.Z-<target>.tar.gz` on Unix and
`.zip` on Windows, plus a matching `.sha256` sidecar. Each contains five
root-level files: `tfm` (or `tfm.exe`), `LICENSE-MIT`, `LICENSE-APACHE`,
`THIRD_PARTY_NOTICES.md` and `README.md`.

Use disposable destinations and a matching native host for offline tests:

```sh
sh tests/installers/unix.sh --real-archive ARCHIVE TARGET VERSION BINARY
pwsh -NoProfile -File tests/installers/windows.ps1 -RealArchive ARCHIVE -Target TARGET -Version VERSION -Binary BINARY
```

Preserve the installers' checksum, executable architecture, exact version,
staging and recovery checks. They reject linked destination ancestors. Specify
a physical installation path. If a Unix temporary filesystem uses `noexec`,
set `TMPDIR` to a writable location on an executable filesystem. Installer tests
must use offline fixtures by default.

## Windows Trash confirmation checks

The ignored `manual_windows_trash_` library tests use owned native fixtures.
Announce each test and obtain the maintainer's readiness before running it.
Run one at a time:

```sh
cargo nextest run --lib --all-features --locked --run-ignored only --no-capture -E 'test(TEST_NAME)'
```

Ordinary recycling should need no Shell response. Choose **No** for the
permanent-deletion refusal test and **Yes** for the approval test. Never automate
these answers. For these warning tests, set `TFM_WINDOWS_TRASH_TEST_BYTES` above
the volume's Recycle Bin limit, up to 64 GiB. The tests use a sparse file and
an owned hard-link recovery anchor. Leave Windows settings and bin contents
alone. The approval test requires irreversible deletion without a recycle
receipt. TFM relies on Windows to enforce the warning, and unverified
completion remains critical.

The ConPTY approval test runs on hosted Windows or with
`TFM_WINDOWS_TRASH_NATIVE=owned-fixtures`. It leaves one owned fixture in the
bin. The library receipt test restores its exact receipt and verifies the
original object and payload.

## Commits and review

Use focused Conventional Commits. Inspect staged and unstaged diffs before
committing. Follow repository approval, GPG-signing, sign-off and delivery
rules. Keep private plans and agent instructions out of Git. The maintainer
owns `CHANGELOG.md`.

Report the commands that ran, their host, failures and outstanding platform
checks. Keep clean-tree, cross-build, native and hosted evidence distinct.
