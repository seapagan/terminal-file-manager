# SSH/SFTP fixtures

See [SSH/SFTP interoperability](../../../CONTRIBUTING.md#sshsftp-interoperability)
for prerequisites, commands and when to run the matrix.

The [shared contract](../../ssh/interoperability.rs) covers RSA keys, encrypted
keys, agent and password authentication, credential and host-key rejection,
directory listings, raw filenames, metadata, symlinks, errors and disconnection.
The terminal driver enters and leaves a remote directory in the TFM pane.
AsyncSSH omits optional metadata on one entry to test its absence.

The Debian row also starts a second OpenSSH listener. It requires a public
key followed by a PAM keyboard-interactive response. The Linux client tests
both a private key and the fixture agent against this listener.

The CSV lists the server name, pinned base image and any required architecture.
Both launchers rebuild the distribution and AsyncSSH images from pinned bases
without cached install layers. SFTPGo uses its pinned upstream image.
Distribution builds refresh their package indexes and install the current
OpenSSH package from those repositories. Each row logs the installed daemon
version. The Linux client keeps its Cargo caches.

## Manual TOTP fixture

With Zsh installed on Linux, macOS or WSL2, start Docker's Linux engine and
run this from the checkout. The launcher opens a Zsh shell with its own home,
known-hosts file and agent, and publishes a port on IPv4 loopback. Use Up and
Down to recall commands, edit them before pressing Enter, and use Tab to
complete paths. History is available until you exit the fixture shell.

```sh
tests/fixtures/ssh/manual.sh
```

The prompt shows the fixture port and your current directory. Startup prints
the three endpoints and the disposable password, key passphrase and TOTP
enrolment seed. Run `help` to see them again.

| Command | Use |
| --- | --- |
| `sftp-key` | OpenSSH private key login as `ordinary` |
| `sftp-encrypted` | OpenSSH encrypted private key login as `ordinary` |
| `sftp-agent` | OpenSSH fixture agent login as `ordinary` |
| `sftp-password` | OpenSSH password login as `ordinary` |
| `sftp-challenge` | OpenSSH keyboard-interactive login as `challenge` |
| `sftp-mfa-key` | OpenSSH private key plus TOTP as `mfa` |
| `sftp-mfa-agent` | OpenSSH fixture agent plus TOTP as `mfa` |
| `totp` | Print the current code |
| `tfm` | Launch TFM |
| `tfm-plain` | Launch TFM with a plain default private key in a temporary home and the agent disconnected |
| `tfm-encrypted` | Launch TFM with an encrypted default private key in a temporary home and the agent disconnected |

Use the SFTP commands to check the fixture first. Run `ls` to see the
account’s marker file and `bye` to return to the fixture shell. For MFA,
run `totp` before connecting, or enrol the Base32 seed as a SHA-1, six-digit,
30-second entry in your authenticator. Wait for the next code before starting
another MFA login.

In TFM, press Alt+s, enter a literal endpoint from `help` and choose
Automatic. With `tfm-encrypted`, enter the displayed passphrase in the masked
prompt. Use the `mfa` endpoint to test a key followed by TOTP. Open the same
endpoint in the other pane to check that TFM reuses the live session. For an
explicit private-key test, use the key path shown by `help`.

Exit TFM, then type `exit` to remove the container, temporary agent and
disposable files. Remove the fixture entry from your authenticator if you
enrolled one.
