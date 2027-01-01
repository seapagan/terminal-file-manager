#!/bin/sh
set -eu

home=/home/tfm
suite=$home/suite/staging
volume=/dev/shm/tfm-same-host/trash-volume
denied=/dev/tfm-trash-denied
uid=$(id -u tfm)

mkdir -m 755 "$suite/trash-home" "$volume" "$denied"
ln -s ../missing-trash-target "$suite/trash-home/home-link %"
ln -s ../missing-trash-target "$volume/volume-link %"
printf 'restricted entry\n' > "$suite/trash-home/restricted-entry"
printf 'outside sentinel\n' > "$suite/trash-sentinel"
printf 'cross-volume entry\n' > "$denied/cross-volume-entry"

store=/dev/shm/.Trash-$uid
mkdir -m 700 "$store" "$store/files" "$store/info"
chown -R tfm "$store" "$suite/trash-home" "$volume" "$denied"
test "$(stat -c %d "$home")" != "$(stat -c %d "$volume")"
test "$(stat -c %d "$home")" != "$(stat -c %d "$denied")"
command -v runuser >/dev/null
if runuser -u tfm -- test -w /dev || [ -e "/dev/.Trash-$uid" ] ||
    [ -L "/dev/.Trash-$uid" ] || [ -e /dev/.Trash ] || [ -L /dev/.Trash ]; then
    echo 'Debian Trash fixture needs an unqualified /dev mount root' >&2
    exit 1
fi

/usr/sbin/sshd -D -e -f /dev/null -p 2026 -h /tmp/tfm-host \
    -o 'AuthenticationMethods publickey' -o 'PasswordAuthentication no' \
    -o 'AllowUsers tfm' -o 'DisableForwarding yes' -o 'PermitTTY no' -o 'PermitUserRC no' \
    -o 'MaxSessions 1' -o 'SetEnv TZ=UTC' -o 'Subsystem sftp internal-sftp' &
