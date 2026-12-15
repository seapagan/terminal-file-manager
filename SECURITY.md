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
System configuration must belong to root. TFM rejects group-writable and
world-writable SSH configuration by default.

Set `ssh.allow_group_writable_config = true` in TFM's `config.toml` to allow
group write access to user SSH configuration and its includes. Keep that TFM
configuration under your control. TFM reads the setting before it reads
OpenSSH configuration. Ownership checks and world-writable rejection apply
with the opt-in. System configuration and its includes always reject group
writes.

Enable the setting only if you trust all group writers. They can change
destinations, jump hosts, identity selection and which known-hosts files TFM
consults. TFM relies on your trust decision because enumerating group members
can miss accounts from directory services. Host-key verification still
applies using the selected trust files.

## Reporting a vulnerability

[Report a vulnerability privately on GitHub](https://github.com/seapagan/terminal-file-manager/security/advisories/new).
Do not open a public issue for security problems.

Include your operating system, the TFM version or commit, steps to reproduce the
problem and its potential impact. Use disposable test files for examples. Do not
include passwords, private keys or personal files.
