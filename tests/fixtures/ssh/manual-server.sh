#!/bin/sh
set -eu
umask 077

fixture=$1
seed=$2
stored=/var/lib/tfm-ssh-totp/seed

prepare_totp_seed() (
    pending=$(mktemp "${stored}.XXXXXX")
    trap 'rm -f "$pending"' 0
    head -c 20 /dev/urandom > "$pending"
    if [ "$1" = regenerate ]; then
        mv -f "$pending" "$stored"
    else
        # Another fixture may have created the initial seed.
        ln "$pending" "$stored" 2>/dev/null || test -f "$stored"
    fi
)

if [ "$3" = regenerate ] || [ ! -f "$stored" ]; then
    prepare_totp_seed "$3"
fi
cp "$stored" "$fixture/seed"
if [ "$(wc -c < "$fixture/seed")" -ne 20 ]; then
    echo 'Invalid manual fixture TOTP seed. Restart with --regenerate-totp.' >&2
    exit 1
fi
base32 "$fixture/seed" > "$fixture/enroll"
printf 'HOTP/T30/6 mfa - %s\n' "$(od -An -v -tx1 "$fixture/seed" | tr -d ' \n')" > "$fixture/users.oath"
rm "$fixture/seed"

mkdir -p /run/sshd
for account in ordinary challenge mfa gateway tools; do
    useradd --create-home --shell /bin/sh "$account"
    printf '%s:%s\n' "$account" "$(cat "$seed/password")" | chpasswd
    mkdir -m 700 "/home/$account/.ssh"
    cp "$seed/authorized_keys" "/home/$account/.ssh/authorized_keys"
    touch "/home/$account/$account-marker"
    chown -R "$account" "/home/$account"
done

# Keep password and standalone keyboard-interactive on Debian's SSH PAM stack.
cat > /etc/pam.d/tfm-mfa <<PAM
auth required pam_oath.so usersfile=$fixture/users.oath window=1 digits=6
account required pam_unix.so
session required pam_unix.so
PAM
cat > "$fixture/sshd_config" <<SSH
Port 2022
HostKey $seed/host
UsePAM yes
PubkeyAuthentication yes
PasswordAuthentication yes
KbdInteractiveAuthentication yes
AllowUsers ordinary challenge mfa gateway tools
AllowTcpForwarding no
AllowAgentForwarding no
X11Forwarding no
Subsystem sftp internal-sftp -R
Match User *,!tools
    ForceCommand internal-sftp -R
Match User gateway
    AuthenticationMethods password
    AllowTcpForwarding local
    PermitOpen 127.0.0.1:2023 127.0.0.1:2024
Match User ordinary
    KbdInteractiveAuthentication no
Match User challenge
    AuthenticationMethods keyboard-interactive:pam
Match User mfa
    PAMServiceName tfm-mfa
    AuthenticationMethods publickey,keyboard-interactive:pam
SSH

/usr/sbin/sshd -D -e -f /dev/null -p 2023 -h "$seed/jump-mfa" \
    -o ListenAddress=127.0.0.1 -o 'UsePAM yes' -o PAMServiceName=tfm-mfa \
    -o 'AuthenticationMethods publickey,keyboard-interactive:pam' -o 'KbdInteractiveAuthentication yes' \
    -o 'AllowUsers mfa' -o 'AllowTcpForwarding local' -o 'PermitOpen 127.0.0.1:2024' \
    -o 'AllowAgentForwarding no' -o 'ForceCommand internal-sftp -R' &
/usr/sbin/sshd -D -e -f /dev/null -p 2024 -h "$seed/jump-target" \
    -o ListenAddress=127.0.0.1 -o 'AuthenticationMethods publickey' \
    -o 'AllowUsers ordinary' -o 'DisableForwarding yes' \
    -o 'ForceCommand internal-sftp -R' -o 'Subsystem sftp internal-sftp' &
exec /usr/sbin/sshd -D -e -f "$fixture/sshd_config"
