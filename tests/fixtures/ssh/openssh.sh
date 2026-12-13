#!/bin/sh
set -eu

mkdir -p /run/sshd
useradd --create-home --shell /bin/sh tfm
printf 'tfm:%s\n' "$(cat /fixture/password)" | chpasswd
sh /fixture/layout.sh /home/tfm raw container "${1:-}"
if [ "${1:-}" = relay ]; then
    printf 'independent relay sentinel\n' > /home/tfm/suite/staging/transfers/relay-source
fi
if [ "${1:-}" = debian ]; then
    printf 'relay payload\000\377\r\n' > /home/tfm/suite/staging/transfers/relay-source
    same_host=/home/tfm/suite/staging/transfers/same-host
    mkdir -p "$same_host/in" "$same_host/out"
    printf 'native copy\000\377\r\n' > "$same_host/in/native-copy"
    printf 'native move\000\376\r\n' > "$same_host/in/native-move"
    printf 'collision sentinel\n' > "$same_host/out/native-copy"
    printf 'client stream\000\375\r\n' > "$same_host/in/stream-copy"
    printf 'cross-device source\n' > "$same_host/in/cross-move"
    cross_device=/dev/shm/tfm-same-host
    mkdir -m 755 "$cross_device"
    chown tfm "$cross_device"
    # Prove the writable destination is on a separate filesystem.
    source_device=$(stat -c %d "$same_host/in")
    destination_device=$(stat -c %d "$cross_device")
    if [ "$source_device" = "$destination_device" ]; then
        echo 'Debian cross-device fixture needs a separate /dev/shm filesystem' >&2
        exit 1
    fi
fi
mkdir -m 700 /home/tfm/.ssh
cp /fixture/authorized_keys /home/tfm/.ssh/authorized_keys
chmod 600 /home/tfm/.ssh/authorized_keys
chown -R tfm /home/tfm/.ssh /home/tfm/suite/staging
chgrp tfm /home/tfm/suite/plain-file
cp /fixture/host /tmp/tfm-host
chmod 600 /tmp/tfm-host
sshd -V
# Debian's PAM stack supplies a second factor for the MFA and jump contracts.
if [ "${1:-}" = debian ]; then
    cp /fixture/jump-mfa /fixture/jump-entry /tmp/
    chmod 600 /tmp/jump-mfa /tmp/jump-entry
    /usr/sbin/sshd -D -e -f /dev/null -p 2023 -h /tmp/jump-mfa \
        -o 'UsePAM yes' -o 'KbdInteractiveAuthentication yes' -o 'PasswordAuthentication no' \
        -o 'AuthenticationMethods publickey,keyboard-interactive:pam' \
        -o 'AllowUsers tfm' -o 'AllowAgentForwarding no' -o 'AllowTcpForwarding local' \
        -o 'PermitOpen 127.0.0.1:2022' -o 'ForceCommand internal-sftp -R' \
        -o 'Subsystem sftp internal-sftp' &
    /usr/sbin/sshd -D -e -f /dev/null -p 2024 -h /tmp/jump-entry \
        -o 'AuthenticationMethods password' -o 'PasswordAuthentication yes' \
        -o 'AllowUsers tfm' -o 'AllowAgentForwarding no' -o 'AllowTcpForwarding local' \
        -o 'PermitOpen 127.0.0.1:2023' -o 'ForceCommand internal-sftp -R' &
    sh /usr/local/lib/tfm-ssh/openssh-trash.sh
    /usr/sbin/sshd -D -e -f /dev/null -p 2025 -h /tmp/tfm-host \
        -o 'AllowUsers tfm' -o 'DisableForwarding yes' -o 'MaxSessions 1' \
        -o 'ForceCommand internal-sftp -p open,close,read,write,lstat,fstat,setstat,fsetstat,opendir,readdir,remove,mkdir,rmdir,realpath,stat,rename,readlink,symlink' \
        -o 'Subsystem sftp internal-sftp' &
fi
# Use the distribution configuration and its crypto policy.
exec /usr/sbin/sshd -D -e -p 2022 -h /tmp/tfm-host \
    -o 'PasswordAuthentication yes' \
    -o 'AllowUsers tfm' -o 'DisableForwarding yes' -o 'ForceCommand internal-sftp' \
    -o 'Subsystem sftp internal-sftp'
