#!/bin/sh
set -eu
umask 077

fixtures=$(CDPATH='' cd "$(dirname "$0")" && pwd)
if ! command -v docker >/dev/null || ! docker buildx version >/dev/null ||
    [ "$(docker info --format '{{.OSType}}')" != linux ]; then
    echo 'Start Docker with BuildKit and a Linux container engine.' >&2
    exit 2
fi
for command in ssh-agent ssh-add ssh-keyscan; do
    command -v "$command" >/dev/null || { echo "Required command: $command" >&2; exit 2; }
done
if [ "$#" -eq 0 ] && ! command -v zsh >/dev/null; then
    echo 'Zsh is required for the interactive fixture shell.' >&2
    exit 2
fi
root=$(mktemp -d "${TMPDIR:-/tmp}/tfm-mfa.XXXXXX")
TFM_MFA_CONTAINER=tfm-mfa-${root##*.}
container=
cleanup() {
    status=$?
    trap - 0
    if [ -n "$container" ]; then docker rm -fv "$container" >/dev/null || status=1; fi
    rm -rf "$root"
    exit "$status"
}
trap cleanup 0
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

base=$(awk -F, '$1 == "debian" { print $2 }' "$fixtures/images.csv")
docker build --load --pull --iidfile "$root/image" --build-arg "BASE=$base" \
    --build-arg SERVER=debian --build-arg MANUAL=1 "$fixtures"
container=$(docker run -d --init --name "$TFM_MFA_CONTAINER" -p 127.0.0.1::2022 \
    --entrypoint /bin/sh "$(cat "$root/image")" /usr/local/lib/tfm-ssh/manual-server.sh)
address=$(docker port "$container" 2022/tcp)
TFM_MFA_PORT=${address##*:}
attempt=0
until ssh-keyscan -T 1 -t ed25519 -p "$TFM_MFA_PORT" 127.0.0.1 >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge 20 ]; then docker logs "$container" >&2; exit 1; fi
    sleep 1
done

mkdir -p "$root/.ssh"
for file in client client.pub password enroll encrypted passphrase; do
    docker exec "$container" cat "/run/tfm-mfa/$file" > "$root/$file"
done
printf '[127.0.0.1]:%s %s\n' "$TFM_MFA_PORT" \
    "$(docker exec "$container" cat /run/tfm-mfa/host.pub)" > "$root/.ssh/known_hosts"

{
    for account in ordinary challenge mfa; do
        printf 'Host %s\n  User %s\n' "$account" "$account"
    done
    printf 'Host *\n  HostName 127.0.0.1\n  Port %s\n' "$TFM_MFA_PORT"
    printf '  IdentityFile "%s/client.pub"\n  IdentitiesOnly yes\n' "$root"
    printf '  UserKnownHostsFile "%s/.ssh/known_hosts"\n' "$root"
    printf '  GlobalKnownHostsFile /dev/null\n  StrictHostKeyChecking yes\n'
} > "$root/ssh_config"

CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_HOME RUSTUP_HOME
HOME=$root
XDG_CONFIG_HOME=$root/config
XDG_DATA_HOME=$root/data
XDG_CACHE_HOME=$root/cache
TFM_MFA_DIR=$root
export HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME TFM_MFA_DIR TFM_MFA_PORT TFM_MFA_CONTAINER
unset SSH_AUTH_SOCK SSH_AGENT_PID SSH_ASKPASS SSH_ASKPASS_REQUIRE
printf 'MFA fixture ready on 127.0.0.1:%s. Exit this shell to remove it.\n' "$TFM_MFA_PORT"
if [ "$#" -eq 0 ]; then
    export ZDOTDIR="$root"
    export TFM_MFA_MANIFEST="${fixtures%/tests/fixtures/ssh}/Cargo.toml"
    cp "$fixtures/manual.zsh" "$ZDOTDIR/.zshrc"
    set -- zsh -d -i
fi
ssh-agent -a "$root/agent" sh -c "ssh-add \"\$1\" && shift && \"\$@\"" sh "$root/client" "$@"
