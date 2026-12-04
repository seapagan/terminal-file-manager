#!/bin/sh
set -eu
umask 077

fixture=/run/tfm-mfa
mkdir -p "$fixture" /run/sshd
ssh-keygen -q -t ed25519 -N '' -f "$fixture/host"
ssh-keygen -q -t ed25519 -N '' -f "$fixture/client"
od -An -N16 -tx1 /dev/urandom | tr -d ' \n' > "$fixture/password"
od -An -N16 -tx1 /dev/urandom | tr -d ' \n' > "$fixture/passphrase"
ssh-keygen -q -t ed25519 -N "$(cat "$fixture/passphrase")" -f "$fixture/encrypted"
for account in ordinary challenge mfa; do
    useradd --create-home --shell /bin/sh "$account"
    printf '%s:%s\n' "$account" "$(cat "$fixture/password")" | chpasswd
    mkdir -m 700 "/home/$account/.ssh"
    cat "$fixture/client.pub" "$fixture/encrypted.pub" > "/home/$account/.ssh/authorized_keys"
    touch "/home/$account/$account-marker"
    chown -R "$account" "/home/$account"
done

head -c 20 /dev/urandom > "$fixture/seed"
base32 "$fixture/seed" > "$fixture/enroll"
printf 'HOTP/T30/6 mfa - %s\n' "$(od -An -v -tx1 "$fixture/seed" | tr -d ' \n')" > "$fixture/users.oath"
rm "$fixture/seed"
cat > /etc/pam.d/sshd <<'PAM'
auth [success=1 default=ignore] pam_succeed_if.so user != mfa
auth [success=done default=die] pam_oath.so usersfile=/run/tfm-mfa/users.oath window=1 digits=6
auth required pam_unix.so
account required pam_unix.so
session required pam_unix.so
PAM
cat > "$fixture/sshd_config" <<'SSH'
Port 2022
HostKey /run/tfm-mfa/host
UsePAM yes
PubkeyAuthentication yes
PasswordAuthentication yes
KbdInteractiveAuthentication yes
AllowUsers ordinary challenge mfa
DisableForwarding yes
ForceCommand internal-sftp -R
Subsystem sftp internal-sftp
Match User ordinary
    KbdInteractiveAuthentication no
Match User challenge
    AuthenticationMethods keyboard-interactive:pam
Match User mfa
    AuthenticationMethods publickey,keyboard-interactive:pam
SSH
exec /usr/sbin/sshd -D -e -f "$fixture/sshd_config"
