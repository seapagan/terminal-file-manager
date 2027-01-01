#!/bin/sh
set -eu

oracle=/usr/local/lib/tfm-ssh/trash-oracle.py
case "$1" in
    identity) exec /usr/bin/python3 "$oracle" identity "$2" ;;
    restore) ;;
    *) exit 2 ;;
esac

case "$2" in
    home) store=/home/tfm/.local/share/Trash ;;
    volume) store="/dev/shm/.Trash-$(id -u)" ;;
    *) exit 2 ;;
esac

before=$(/usr/bin/python3 "$oracle" before-restore "$2")
output=$(
    cd "$store"
    printf '0\n' | /usr/bin/env -i HOME=/home/tfm XDG_DATA_HOME=/home/tfm/.local/share \
        PATH=/usr/bin:/bin TZ=UTC /usr/bin/timeout 15 /usr/bin/trash-restore --trash-dir . /
)
after=$(printf '%s\n' "$output" | /usr/bin/python3 "$oracle" after-restore "$2")
test "$before" = "$after"
printf '%s\n' "$after"
