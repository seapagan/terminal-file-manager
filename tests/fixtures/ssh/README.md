# SSH/SFTP fixtures

See [SSH/SFTP interoperability](../../../CONTRIBUTING.md#sshsftp-interoperability)
for prerequisites, commands and when to run the matrix.

The [shared contract](../../ssh/interoperability.rs) covers RSA keys, encrypted
keys, agent and password authentication, credential and host-key rejection,
directory listings, raw filenames, metadata, symlinks, errors and disconnection.
The terminal driver enters and leaves a remote directory in the TFM pane.
AsyncSSH omits optional metadata on one entry to test its absence.
The suite checks link targets, canonical paths and ranged reads. Docker rows
also exercise exclusive staging, acknowledged writes and file close, and
publication when the server advertises the required extension. The native
launcher uses a read-only OpenSSH endpoint by default.

The Debian row adds independent OpenSSH listeners for a password gateway
and a public-key-plus-PAM gateway. The Linux client tests direct MFA using
a key file and the fixture agent, then reaches the SFTP server through
one and two jumps.

[images.csv](images.csv) lists the server tags and any required architecture.
The runners pull the current images for those tags and rebuild each
distribution server with its current repository packages. The Linux client
reuses BuildKit Cargo caches and builds with `Cargo.lock`.

The Docker runner creates credentials, the agent and remote files inside
containers. It publishes no ports and cleans up its private network, containers
and fixture volume. The log records server versions, image IDs and timings.
The full matrix covers ten server fixtures. Its checks include transfers,
publication, standalone mutations, Remote Trash, relays, MFA and ProxyJump.
The launcher fails if a test filter matches fewer scenarios than expected
and reports fixture-specific assertion availability.

## Native OpenSSH fixture

On Linux and macOS, run as a regular user with `sshd` at `/usr/sbin/sshd` and
`ssh-keygen`, `ssh-agent` and `ssh-add` on PATH. On Windows, install OpenSSH
Server and use an elevated console under a local account. The launcher uses a
temporary scheduled task for its daemon and leaves the installed service and
shared agent pipe alone. It uses disposable keys for the current account and a
separate agent on Unix.

The native run uses a second loopback listener with `internal-sftp -P opendir`
to verify permission-denied handling. It runs six scenarios and verifies that
the private daemon rejects password authentication while it is disabled.
Linux checks a non-UTF-8 filename.
macOS and Windows check the exact bytes of a Unicode filename. The Windows
pane test uses the console API to verify restoration.

Use `-Writable` with the key-only native launcher to add publication and
replacement checks. The fixture stages a 16 MiB file, verifies its SHA-256
checksum and publishes it. It then downloads the file and compares every
byte with the original. The writable fixture also logs case lookup, case-only
rename, read-handle attributes and guarded chmod. On Windows it records alternate
pathname lookups. On macOS it checks the ACL of a published native download.
The restricted listener stays read-only. The hosted
`tier=full`, `target=native` dispatch enables these checks on the native matrix.

On Linux, use `-IsolatedPassword` to run the same six scenarios, including a
successful password login and rejection of a wrong password by the same daemon.
You need OpenSSH with shadow-password support, `bwrap`, OpenSSL, and permission
to create unprivileged user and network namespaces.

```sh
pwsh -NoProfile -File tests/fixtures/ssh/run-native.ps1 -IsolatedPassword
```

The launcher runs the stock system `sshd` and TFM on private loopback with a
temporary account database, random password, and separate agent. The Docker
matrix also tests password authentication with disposable accounts.

For macOS and Windows password coverage, manually dispatch **SSH
interoperability** with `target=native-password`. The smoke tier runs macOS 15
ARM64 and Windows Server 2025. The full tier adds macOS 15 Intel, Windows
Server 2022 and Windows 11 ARM64. This target opts in to a temporary
unprivileged account in each disposable GitHub-hosted runner's local account
store. The launcher requires a GitHub-hosted manual dispatch before it creates
an account. Each job runs the six authentication and read scenarios with a
fresh password and requires OpenSSH to record both the successful login and
the incorrect-password rejection for that account. The full tier also runs
the targeted writable characterisation as the disposable account. It logs
SFTP ancestor lookups and performs independent file operations before the TFM
probes. The writable staging and stream regressions run under the ordinary
runner account with `tier=full`, `target=native`. Windows reads the OpenSSH
Operational event log for the fixture account and checks that teardown removes
its profile, account, scheduled task, listeners and temporary directory.

Windows password jobs use the official Win32 OpenSSH
[10.4.0.0p1-Preview](https://github.com/PowerShell/Win32-OpenSSH/releases/tag/10.4.0.0p1-Preview)
ZIP for the runner's architecture. The fixture verifies the pinned SHA256
before extracting and launching OpenSSH from its private directory.
The preview includes [the upstream profile release fix](https://github.com/PowerShell/openssh-portable/pull/872).
In [hosted run 47632711774](https://github.com/seapagan/terminal-file-manager/actions/runs/47632711774),
inbox OpenSSH 8.1 and 9.5 passed all six password scenarios on each Windows
runner and logged accepted and rejected password attempts. Those versions
left the user's profile loaded after the session ended.
Standard Windows key-only jobs continue to use inbox OpenSSH.

On macOS, the password fixture probes the private daemon with stock OpenSSH
SFTP before running TFM. If PAM denies the key-authenticated account and a
local SSH service group excludes it, the fixture adds only that account to
the group and repeats the probe. Cleanup removes the added membership and
the disposable account and home.

## Manual SSH and TOTP fixture

### 1. Start the fixture

Use a Docker Linux-container engine with BuildKit (`docker buildx`). Run
the command for your host from the repository root. On Windows, use a
PowerShell terminal. Docker supplies Zsh, OpenSSH, an isolated agent, the
TOTP tools and the Linux TFM build.

Run `docker info --format '{{.OSType}}'` and expect `linux`. Run
`docker buildx version` and expect a version number.
Exit other manual fixtures before starting so `info` reports only this run.

| Host | Start the fixture |
| --- | --- |
| POSIX shell | `tests/fixtures/ssh/manual.sh` |
| Windows (PowerShell) | `.\tests\fixtures\ssh\run.ps1 manual` |

Wait for the coloured **TFM fixture** prompt. Run `help`. The summary
lists **Password**, **Key passphrase**, **TOTP seed** and **Current TOTP**.
Use `tfm-test` for both the manual fixture password and the private-key
passphrase. Inside Docker, use port `2022`. For native TFM, use the
**Native loopback port** or the provided OpenSSH aliases. The launcher
preloads the disposable server's host key for both clients.

To check the shell, press Up to recall `help`, then Down to clear the
line. Type `totp-q`, press Tab to complete `totp-qr`, then press Enter.
Expect the enrolment QR. Run `totp` and expect a six-digit code.

### 2. Enrol a phone authenticator

1. Run `totp-qr` in the fixture shell, or use the matching host command
   below while TFM is open. Enlarge the terminal if the code wraps or
   scrolls out of view. In your authenticator, add an account by scanning
   the QR code. Expect an entry for **TFM fixture** and the account `mfa`.

   | Host | Show the enrolment QR for the running fixture |
   | --- | --- |
   | POSIX shell | `tests/fixtures/ssh/manual.sh totp-qr` |
   | Windows (PowerShell) | `.\tests\fixtures\ssh\run.ps1 manual totp-qr` |

2. For manual entry, run `help` and copy the **TOTP seed**. Add a setup
   key named **TFM fixture**. Select time-based (TOTP), SHA-1, six digits
   and 30 seconds if your app asks.
3. Enable automatic date and time on the phone. Run `totp` near the
   start of a 30-second window and compare the code
   with the phone. They should match. Use a fresh code at each new MFA
   prompt. After the server accepts a code, wait for the phone and
   `totp` to show the next code before starting another MFA login in
   the same fixture run.

### TFM Launch Commands

`tfm`, `tfm-plain` and `tfm-encrypted` all launch the same production
executable, `/opt/tfm-ssh/tfm`. Each gives TFM an isolated SSH environment.
Use `tfm` for the general walkthrough. Use the other two specifically to
test **Automatic** discovery of standard private-key files without an agent.

| Command | Agent and default key | Expected with Automatic |
| --- | --- | --- |
| `tfm` | The isolated agent holds an unencrypted RSA key from `/tmp/tfm-ssh/client`. There are no default keys in `/tmp/tfm-ssh/local/.ssh`. | `ordinary` connects through the agent without a prompt. `challenge` prompts for `tfm-test`. `mfa` uses the agent and asks for a TOTP code. |
| `tfm-plain` | Agent disabled. An unencrypted RSA key lives at `/tmp/tfm-ssh/client-home/.ssh/id_rsa`. | `ordinary@127.0.0.1:2022` connects by discovering the default key, without a prompt. |
| `tfm-encrypted` | Agent disabled. An encrypted Ed25519 key lives at `/tmp/tfm-ssh/encrypted-home/.ssh/id_ed25519`. | `ordinary@127.0.0.1:2022` prompts for **Key passphrase**. Enter `tfm-test` to unlock the discovered default key. |

### SSH Host Aliases

With `tfm` or a native build, press Alt+s and enter the alias in **SSH host**.

| Alias | Authentication |
| --- | --- |
| `ordinary` | Key or password. Automatic uses the fixture agent inside Docker. |
| `tools` | Key or password. Exec with zoxide and trash-put. |
| `challenge` | Standalone keyboard-interactive password. |
| `mfa` | Key or agent followed by a fresh TOTP. |
| `jump-single` | Password at `jump-entry`, then key at the destination. |
| `jump-multi` | Password at `jump-entry`, key and TOTP at `jump-mfa`, then key at the destination. |
| `jump-entry` | First gateway. Password authentication. |
| `jump-mfa` | Second gateway. Key or agent followed by a TOTP. Docker loopback only. It forwards SSH and has no SFTP. |

### Fixture Utilities

Use `totp` in Zsh for the current code, `totp-qr` for the enrolment QR
code, `help` to redisplay the summary and `exit` to clean up the fixture.
From another terminal, use `tests/fixtures/ssh/manual.sh info` or
`.\tests\fixtures\ssh\run.ps1 manual info` for the same summary and current TOTP.
Replace `info` with `totp-qr` to show the QR code.

### 3. Check TFM authentication modes

Use a fresh TFM process for each row so every login establishes its own
transport. From Zsh, type `tfm` and press Enter. In the active local pane,
press Alt+s, type the endpoint into **SSH host**, then press Tab to focus
**Authentication**. The row starts on **Automatic**. Apply the keys in the
table. After the SSH pane shows its marker and the **SSH · … · Alt+s
Manage** footer, press `q` to return to Zsh.

| Endpoint | Keys from **Authentication** | Expected result |
| --- | --- | --- |
| `ordinary@127.0.0.1:2022` | Enter on **Automatic**. | `ordinary-marker` without a credential prompt. |
| `ordinary@127.0.0.1:2022` | Right three times to **SSH agent**, then Enter. | `ordinary-marker` using the fixture agent. |
| `ordinary@127.0.0.1:2022` | Right once to **Private key**, Tab, type `/tmp/tfm-ssh/client`, then Enter. | `ordinary-marker` without a passphrase. |
| `ordinary@127.0.0.1:2022` | Right once to **Private key**, Tab, type `/tmp/tfm-ssh/encrypted`, Tab, type `tfm-test`, then Enter. | `ordinary-marker` after unlocking the key. |
| `ordinary@127.0.0.1:2022` | Left once to **Password**, Tab, type `tfm-test`, then Enter. | `ordinary-marker` after password authentication. |
| `challenge@127.0.0.1:2022` | Right twice to **Keyboard-interactive**, then Enter. | At **SSH authentication challenge**, enter `tfm-test` in **Answer** and press Enter. Expect `challenge-marker`. |
| `challenge@127.0.0.1:2022` | Enter on **Automatic**. | TFM selects keyboard-interactive. Enter `tfm-test` at the challenge and press Enter. Expect `challenge-marker`. |

Next, exercise discovery of standard private keys without an agent.

1. Run `tfm-plain`. Press Alt+s, type `ordinary@127.0.0.1:2022` and
   press Enter with **Automatic** selected. Expect `ordinary-marker`
   without a prompt. Press `q`.
2. Run `tfm-encrypted` and repeat. At **SSH authentication challenge**,
   enter `tfm-test`, then press Enter. Expect
   `ordinary-marker`. Press `q`.

### 4. Check TFM MFA, external info and session reuse

Open a second host terminal at the repository root. Use it for these
read-only commands while TFM occupies the first terminal.

| Host | Read the running fixture |
| --- | --- |
| POSIX shell | `tests/fixtures/ssh/manual.sh info` |
| Windows (PowerShell) | `.\tests\fixtures\ssh\run.ps1 manual info` |

1. Use a fresh code. In Zsh, run
   `tfm`. Press Alt+s, type `mfa@127.0.0.1:2022`, press
   Tab, Right once to **Private key**, Tab, type `/tmp/tfm-ssh/client`
   and press Enter. Leave the **SSH authentication challenge** open at
   the one-time password prompt.
2. Run `info` using the command for your host in the second terminal.
   Expect the same endpoints, credentials, command list and current TOTP as
   `help`. Return to TFM, enter a fresh
   **Current TOTP** from that terminal and press Enter. Expect
   `mfa-marker`.
3. Run `info` again from the second terminal. The same fixture should
   respond while the SSH pane stays open. Return to TFM. If you see only
   one pane, press Alt+p to open the second. Press Tab if needed to
   focus the local pane, then press Alt+s. Type
   `mfa@127.0.0.1:2022` and press Enter on **Automatic**. Expect
   `mfa-marker` in both panes without a second MFA prompt.
4. In the active SSH pane, press Alt+s. Press Shift+Tab once from
   **Cancel** to **Disconnect**, then Enter. That pane should
   return to its local directory. The other pane should still show
   `mfa-marker`. Press Tab to focus it and press Backspace. Expect
   the path to change from `/home/mfa` to `/home`. Press `q` to return
   to Zsh.
5. Wait for a new code. Run `tfm`. Press Alt+s, type
   `mfa@127.0.0.1:2022`, press Tab, Right three times to **SSH agent**,
   and press Enter. At the one-time password prompt, enter the new
   code and press Enter. Expect `mfa-marker`. Press `q`.
6. Wait for another new code. Run `tfm`, press Alt+s, type
   `mfa@127.0.0.1:2022` and press Enter on **Automatic**. TFM uses the
   fixture agent and prompts for a code on the new transport. Enter
   it and press Enter. Expect `mfa-marker`, then press `q`.

If Automatic fails before the code prompt, record the error and the
preceding authentication steps. Use the
[OpenSSH fixture checks](#8-openssh-fixture-validation) to check the server
independently.

### Check remote capabilities

1. Run `tfm`, press Alt+s, enter `tools` and press Enter with **Automatic**
   selected. The pane should show `tools-marker`. Press Alt+s again.
   Expect SFTP v3, advertised extensions, **zoxide: available** and
   **Trash: candidate found, unverified**. Detected tools and advertised
   extensions do not establish permission to change files.
2. Press Esc. Press Backspace to open `/home` and `r` to refresh.
   If you see only one pane, press Alt+p to open the second. Use Tab to
   switch panes. Both panes should remain responsive.
3. Focus the SSH pane and press Alt+s. Press Shift+Tab and Enter to
   disconnect. Open Alt+s again and connect to `ordinary`. Press Alt+s
   after `ordinary-marker` appears. Expect the SFTP details and
   **Remote exec: unavailable**. This account forces SFTP. Close the
   dialogue and browse its directories, then press `q`.

### Check ProxyJump

1. Start `tfm` from the fixture shell. Press Alt+s, enter `jump-single` in
   **SSH host**, leave **Authentication** on **Automatic** and press Enter.
   Verify the password prompt identifies the `gateway` jump host. Enter
   `tfm-test`. The SSH pane should show `ordinary-marker` from the destination.
2. Press Alt+s, choose **Disconnect**, then connect to `jump-multi` with
   **Automatic**. Enter `tfm-test` for the first jump. At the `mfa` jump host's
   one-time password prompt, enter a fresh six-digit code from your phone or
   the host-side `info` command. The destination should again show
   `ordinary-marker`. The middle hop uses the fixture agent followed by TOTP.
3. If only one pane is visible, press Alt+p. Press Tab if needed to focus the
   local pane, then connect it to `jump-multi` with **Automatic**. It should
   open without another password or TOTP. In the active pane, press Alt+s,
   Shift+Tab and Enter to disconnect. Press Tab to focus the other pane,
   then `r` to refresh it. Its remote listing should still work. Press `q`.
4. Start TFM again and connect to `jump-multi`. Press Esc when the second
   jump requests a code. The pane should stay local. Connect again to confirm
   the new transport asks for fresh credentials.

The same aliases work with the native launchers in step 6. Native testing uses
the exported private key for public-key authentication. The gateway is
published on the printed loopback port. The second jump and destination for
these routes are reachable inside the fixture through SSH forwarding.

### 5. Check seed persistence and regeneration

1. At the Zsh prompt, run `help` and keep the current **TOTP seed**
   available for comparison. Type
   `exit` to stop the fixture. Run `info` from the other terminal.
   Expect `No manual SSH fixture is running.` and exit status 1. Check
   it immediately with `echo $?` on POSIX or `$LASTEXITCODE` in PowerShell.
2. Start the fixture again with the command in [Start the fixture](#1-start-the-fixture).
   The startup summary should show the same seed and `tfm-test` for the
   password and passphrase. Each new run generates fresh SSH keys. Run
   `tfm`, press Alt+s, type `mfa@127.0.0.1:2022` and press
   Enter on **Automatic**. Enter the current code from the existing phone
   entry and press Enter. Expect `mfa-marker`. Press `q`, then type `exit`.
3. Start it with seed regeneration.

   | Host | Replace the saved seed and start |
   | --- | --- |
   | POSIX shell | `tests/fixtures/ssh/manual.sh --regenerate-totp` |
   | Windows (PowerShell) | `.\tests\fixtures\ssh\run.ps1 manual --regenerate-totp` |

4. Expect a new **TOTP seed**. Run `totp-qr` to show the new enrolment
   QR. Rename the existing phone entry if your app supports it, then scan
   the QR into a second entry.
   You can also use manual enrolment with the new seed and name it
   **TFM fixture new**. Run `totp` and check that the new entry matches.
   To check rejection, wait for a window in which the old and new phone
   entries show different codes. Run `tfm`, press Alt+s, type
   `mfa@127.0.0.1:2022` and press Enter on **Automatic**. Enter the old
   entry's code at the challenge and press Enter. Expect a rejected
   login and a local pane. If the dialogue stays open, press Esc.
5. Press Alt+s, enter `mfa@127.0.0.1:2022` and press Enter on
   **Automatic**. Enter a fresh code from the new phone entry and press
   Enter. Expect `mfa-marker`. Press `q`, delete the old phone entry, then
   type `exit` to stop the fixture.

### 6. Use a native TFM build

From the repository root, run `cargo build --locked` with your native Rust
toolchain, or use an existing native build of this checkout. Use a Docker
engine that publishes loopback ports to the same host. Pass the executable
path to the launcher.

| Host | Start native TFM against the fixture |
| --- | --- |
| POSIX shell | `tests/fixtures/ssh/manual.sh ./target/debug/tfm` |
| Windows (PowerShell) | `.\tests\fixtures\ssh\run.ps1 manual .\target\debug\tfm.exe` |

The launcher creates a temporary profile with the disposable keys, host keys
and all fixture aliases. It prints the native key paths and disables the
host agent for those aliases.

1. In native TFM, press Alt+s, type `ordinary` and press Enter on
   **Automatic**. Expect `ordinary-marker` using the configured private
   key.
2. Press Alt+s in the SSH pane. Press Tab once from **Cancel** to
   **Other host**, then Enter. Type `mfa` and press Enter
   on **Automatic**. At the
   one-time password prompt, run `info` in the other terminal and use
   **Current TOTP**, or use the new phone entry. Press Enter and expect
   `mfa-marker`.
3. Press Alt+s, Tab and Enter again, then connect to `jump-multi` on
   **Automatic**. Enter `tfm-test` for the first gateway and a fresh TOTP at
   the next prompt. Expect `ordinary-marker`.
4. Press `q`. The launcher removes the temporary native profile and
   stops the server. Run `info` again and expect status 1.

### 7. Clean up

Exit TFM with `q`. If you started it from the fixture's Zsh shell, also
type `exit`. This removes the container, network and disposable
credentials. The Docker volume `tfm-ssh-manual-totp` retains the seed
across launches on the same Docker engine. The automated matrix uses
its own disposable state.

To discard the seed, exit the fixture and run
`docker volume rm tfm-ssh-manual-totp` from the host, then delete the phone
entry. The next manual launch creates a new seed.

### 8. OpenSSH Fixture Validation

Use these stock OpenSSH helpers to verify the disposable server and its
authentication independently of TFM. Run them for fixture validation or
troubleshooting. Use steps 3 and 4 for routine TFM acceptance testing.

Start a fixture with the command in [Start the fixture](#1-start-the-fixture).
Run these commands in order at its Zsh prompt. For each row,
wait for `sftp>`, type `ls` and press Enter. Check the marker listed in
the last column, then type `bye` and press Enter to return to Zsh.

| Command | Answer at the prompt | Expected marker |
| --- | --- | --- |
| `sftp-key` | No prompt | `ordinary-marker` |
| `sftp-encrypted` | `tfm-test` at the key passphrase prompt | `ordinary-marker` |
| `sftp-agent` | No prompt | `ordinary-marker` |
| `sftp-password` | `tfm-test` at the password prompt | `ordinary-marker` |
| `sftp-challenge` | `tfm-test` at the server's keyboard-interactive prompt | `challenge-marker` |
| `sftp-mfa-key` | A fresh six-digit code at the one-time password prompt | `mfa-marker` |
| `sftp-mfa-agent` | The next six-digit code after the previous login | `mfa-marker` |
| `sftp-jump-single` | `tfm-test` at the gateway password prompt | `ordinary-marker` |
| `sftp-jump-multi` | `tfm-test`, then a fresh six-digit code at the second jump | `ordinary-marker` |

These commands use the fixture's key files and agent. To generate an MFA
answer without the phone, run `totp` from Zsh just before starting the
helper. The `challenge` account uses Debian's standard SSH
keyboard-interactive password prompt. The `mfa` account uses a separate
OATH PAM service for its code.

Type `exit` at the Zsh prompt when you finish. Follow [Clean up](#7-clean-up)
if you want to discard the seed as well.
