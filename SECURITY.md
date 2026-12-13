# Security Policy

## Supported versions

TFM is in development and has no public releases. Report vulnerabilities in the
current `main` branch. Once releases begin, the maintainer will support the
latest release line.

## Security and your files

TFM browses and manages local files on Linux, macOS and Windows. It can copy,
move, rename, create and delete files, and change supported file attributes.
It uses your account's permissions; avoid running it as root or administrator.

Review the selected files and destination before starting an operation. Permanent
deletion cannot be undone. TFM does not fall back to permanent deletion when
Trash fails. Keep backups of important files: an error or cancellation can leave
part of an operation complete. Check Jobs for the result and any recovery details.

Enter navigates into directories. It does not open or execute files.

## SSH configuration on Unix

TFM checks the owner of each SSH configuration file it opens, including
included files. User configuration must belong to your account or root.
System configuration must belong to root. TFM rejects world-writable
configuration and permits group write access under the operating system's
access controls.

Grant group write access only to accounts you trust to configure your SSH
connections. Group members with write access can change destinations, jump
hosts, identity selection and which known-hosts files TFM consults. Remove group
write access if you want the owner alone to edit the file. This policy applies
to configuration files. Private-key checks, credential handling and host-key
verification have separate safeguards.

## Reporting a vulnerability

[Report a vulnerability privately on GitHub](https://github.com/seapagan/terminal-file-manager/security/advisories/new).
Do not open a public issue for security problems.

Include your operating system, the TFM version or commit, steps to reproduce the
problem and its potential impact. Use disposable test files for examples. Do not
include passwords, private keys or personal files.
