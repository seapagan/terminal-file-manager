#!/bin/sh
set -eu

fixtures=$(CDPATH='' cd "$(dirname "$0")" && pwd)
selection=${1:-smoke}
native=
query=
totp_mode=keep
if [ "$#" -gt 0 ]; then shift; fi
if [ "$selection" = manual ] && [ "$#" -eq 1 ]; then
    case "$1" in
        info|totp-qr) query=$1; shift ;;
    esac
fi
if [ "$selection" = manual ] && [ "${1:-}" = --regenerate-totp ]; then
    totp_mode=regenerate
    shift
fi
if [ "$selection" = manual ] && [ "$#" -eq 1 ]; then
    case "$1" in
        /*) native=$1 ;;
        *) native=$PWD/$1 ;;
    esac
    if [ ! -f "$native" ] || [ ! -x "$native" ]; then
        echo "Native TFM executable not found: $native" >&2
        exit 2
    fi
elif [ "$#" -gt 0 ]; then
    echo "Usage: $0 [smoke|full|debian-trash|SERVER|manual [info|totp-qr|[--regenerate-totp] [TFM]]]" >&2
    exit 2
fi
cd "$fixtures/../../.."
if [ "$selection" != manual ]; then
    rows=$(awk -F, -v selection="$selection" 'NR > 1 && (selection == $1 || selection == "full" || (selection == "debian-trash" && $1 == "debian") ||
        (selection == "smoke" && $1 ~ /^(debian|asyncssh|sftpgo-2.8)$/)) { print }' "$fixtures/images.csv")
    if [ -z "$rows" ]; then
        echo "Unknown SSH fixture: $selection (see images.csv)" >&2
        exit 2
    fi
fi

if ! command -v docker >/dev/null; then
    echo "The SSH fixtures require Docker." >&2
    exit 2
fi
manual_label=org.tfm.fixture.ssh=manual
if [ -n "$query" ]; then
    names=$(docker ps --filter "label=$manual_label" --format '{{.Names}}')
    if [ -z "$names" ]; then
        echo "No manual SSH fixture is running." >&2
        exit 1
    fi
    for name in $names; do
        address=$(docker port "$name" 2022/tcp)
        if [ "$query" = info ]; then
            docker exec "$name" bash /opt/tfm-ssh/client.sh manual-info "${address##*:}"
        else
            printf 'TFM fixture on host port %s\n' "${address##*:}"
            docker exec "$name" bash /opt/tfm-ssh/client.sh totp-qr
        fi
    done
    exit
fi
if ! docker buildx version >/dev/null; then
    echo "The SSH fixtures require Docker with BuildKit (buildx)." >&2
    exit 2
fi
if [ "$(docker info --format '{{.OSType}}')" != linux ]; then
    echo "Start Docker with a Linux container engine before running the SSH fixtures." >&2
    exit 2
fi

# Native mode also stores a disposable client profile in this temporary directory.
state=$(mktemp -d "${TMPDIR:-/tmp}/tfm-ssh-interop.XXXXXX")
prefix=tfm-ssh-interop-${state##*.}
client=$prefix-client
server=$prefix-server
relay=$prefix-relay
network=
volume=
remove_container() {
    id=$(docker container ls -aq --filter "name=^/$1$") || return 1
    if [ -n "$id" ]; then docker rm -fv "$id" >/dev/null; fi
}
finish() {
    status=$?
    trap - 0
    remove_container "$server" || status=1
    remove_container "$relay" || status=1
    remove_container "$client" || status=1
    if [ -n "$network" ]; then docker network rm "$network" >/dev/null || status=1; fi
    if [ -n "$volume" ]; then docker volume rm "$volume" >/dev/null || status=1; fi
    rm -rf "$state"
    exit "$status"
}
trap finish 0
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

run_manual() {
    network=$(docker network create "$prefix")
    docker run -d --init --name "$server" --network "$network" -p 127.0.0.1::2022 \
        --label "$manual_label" \
        --mount type=volume,src=tfm-ssh-manual-totp,dst=/var/lib/tfm-ssh-totp,volume-nocopy \
        "$client_image" bash /opt/tfm-ssh/client.sh manual-server "$totp_mode" >/dev/null
    address=$(docker port "$server" 2022/tcp)
    port=${address##*:}
    if [ -z "$native" ]; then
        docker exec -it "$server" bash /opt/tfm-ssh/client.sh manual-shell "$port"
        return
    fi
    docker exec "$server" bash /opt/tfm-ssh/client.sh native-profile "$port"
    profile=$state/native
    mkdir -m 700 "$profile"
    docker cp "$server:/tmp/tfm-ssh/native/." "$profile"
    printf '\nOpenSSH aliases in TFM: ordinary, tools, challenge, mfa, jump-single, jump-multi\n'
    printf 'Private keys: %s/client and %s/encrypted\n' "$profile" "$profile"
    printf 'Run the fixture info subcommand in another terminal for a fresh code.\n'
    (
        cd "$profile"
        unset SSH_AUTH_SOCK SSH_AGENT_PID
        env HOME="$profile" XDG_CONFIG_HOME="$profile/config" \
            XDG_DATA_HOME="$profile/data" XDG_CACHE_HOME="$profile/cache" "$native"
    )
}

target=matrix
if [ "$selection" = manual ]; then target=manual; fi
docker build --load --pull --target "$target" --iidfile "$state/client" -f "$fixtures/Dockerfile.client" .
client_image=$(cat "$state/client")
if [ "$selection" = manual ]; then
    run_manual
    exit
fi
network=$(docker network create --internal "$prefix")
volume=$(docker volume create "$prefix")
docker run -d --init --name "$client" --network "$network" \
    --mount "type=volume,src=$volume,dst=/fixture" "$client_image" sleep infinity >/dev/null
docker exec "$client" rustc --version
docker exec "$client" timeout -k 5s 60s bash /opt/tfm-ssh/client.sh prepare

start_server() {
    image=$2
    case "$1" in
        sftpgo*) set -- /bin/sh /fixture/sftpgo.sh ;;
        asyncssh) set -- /bin/sh -c 'sh /fixture/layout.sh /home/tfm && exec python /usr/local/lib/tfm-ssh/asyncssh_server.py' ;;
        *) set -- /bin/sh /usr/local/lib/tfm-ssh/openssh.sh "$1" ;;
    esac
    if [ "${name#sftpgo}" = "$name" ]; then
        docker build --load --pull --no-cache ${platform:+--platform="$platform"} --iidfile "$state/server" \
            --build-arg "BASE=$image" --build-arg "SERVER=$name" "$fixtures" || return 1
        image=$(cat "$state/server") || return 1
        rm "$state/server" || return 1
    fi
    entrypoint=$1
    shift
    docker run -d --init --name "$server" ${platform:+--platform="$platform"} \
        --network "$network" --network-alias server \
        --mount "type=volume,src=$volume,dst=/fixture,readonly" \
        --entrypoint "$entrypoint" "$image" "$@" >/dev/null || return 1
    if [ "$name" = debian ] && [ "$selection" != debian-trash ]; then
        docker run -d --init --name "$relay" --network "$network" --network-alias relay \
            --mount "type=volume,src=$volume,dst=/fixture,readonly" \
            --entrypoint "$entrypoint" "$image" /usr/local/lib/tfm-ssh/openssh.sh relay >/dev/null || return 1
    fi
    docker inspect --format 'Container image {{.Image}}' "$server"
}

if [ "$selection" = debian-trash ]; then
    name=debian
    IFS=, read -r name base platform <<EOF_ROW
$rows
EOF_ROW
    start_server "$name" "$base"
    docker exec "$client" bash /opt/tfm-ssh/client.sh run-trash
    exit
fi

failed=
while IFS=, read -r name base platform; do
    echo "=== $name ==="
    echo "Base image $base"
    started=$(date +%s)
    if start_server "$name" "$base" && docker exec "$client" bash /opt/tfm-ssh/client.sh run "$name"; then
        echo "PASS $name ($(($(date +%s) - started))s)"
    else
        failed="$failed $name"
        echo "FAIL $name ($(($(date +%s) - started))s)" >&2
        docker logs --tail 40 "$server" 2>&1 | docker exec -i "$client" bash /opt/tfm-ssh/client.sh redact >&2 || true
    fi
    docker logs "$server" 2>&1 | awk '/^(OpenSSH_|SFTPGo |INFO:__main__:AsyncSSH )/ { sub(/^INFO:__main__:/, ""); print }'
    remove_container "$server"
done <<EOF_ROWS
$rows
EOF_ROWS
if [ -n "$failed" ]; then
    echo "Failed fixtures:$failed" >&2
    exit 1
fi
