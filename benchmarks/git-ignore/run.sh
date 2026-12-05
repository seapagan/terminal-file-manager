#!/usr/bin/env bash
set -euo pipefail

bench=$(cd -- "$(dirname -- "$0")" && pwd)
repo=$(cd -- "$bench/../.." && pwd)
fixtures=$repo/tests/fixtures/ssh
revision=
if [[ $# == 2 && $1 == --revision ]]; then
    revision=$(git -C "$repo" rev-parse --verify "$2^{commit}")
elif [[ $# != 0 ]]; then
    printf 'Usage: %s [--revision REV]\n' "$0" >&2
    exit 2
fi
for tool in cargo docker git python3 rustc ssh-keygen /usr/bin/time; do
    command -v "$tool" >/dev/null || { printf 'Missing %s\n' "$tool" >&2; exit 1; }
done
docker info >/dev/null

output=${TFM_BENCH_OUTPUT:-$bench/.runs}
mkdir -p "$output"
work=$(mktemp -d "$output/run.XXXXXXXX")
fixture=$work/fixture
container=
cleanup() {
    local status=$?
    if [[ -n $container ]]; then
        docker stop "$container" >/dev/null || status=1
    fi
    rm -f -- "$fixture/host" "$fixture/password" "$fixture/client" || status=1
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
printf 'Benchmark output: %s\n' "$work"
git -C "$repo" status --porcelain=v1 >"$work/worktree-status"
git -C "$repo" rev-parse "${revision:-HEAD}" >"$work/revision"
{
    printf 'Source: %s\n' "${revision:+Git archive }${revision:-working tree}"
    printf 'Matcher repetitions: 7; listing repetitions: 5; SFTP modes: cold and warm\n'
    uname -sm
    rustc -vV
    docker version --format 'Docker Server {{.Server.Version}}'
} >"$work/environment"

mkdir -p "$work/source"
if [[ -n $revision ]]; then
    git -C "$repo" archive "$revision" Cargo.toml Cargo.lock src | tar -x -C "$work/source"
else
    cp -- "$repo/Cargo.toml" "$repo/Cargo.lock" "$work/source/"
    cp -R -- "$repo/src" "$work/source/"
fi
cp -- "$bench/driver.rs" "$work/source/src/ignore_benchmark.rs"
printf '\n#[doc(hidden)]\npub mod ignore_benchmark;\n' >>"$work/source/src/lib.rs"
mkdir -p "$work/source/src/bin"
printf 'fn main() { terminal_file_manager::ignore_benchmark::run(); }\n' \
    >"$work/source/src/bin/ignore-bench.rs"
# Expose the matcher only inside the copied source so the driver can time it.
sed 's/pub(super) fn matched/pub(crate) fn matched/' \
    "$work/source/src/fs/rules/patterns.rs" >"$work/patterns.rs"
mv "$work/patterns.rs" "$work/source/src/fs/rules/patterns.rs"
export CARGO_TARGET_DIR="$repo/target"
cargo build --manifest-path "$work/source/Cargo.toml" --release --locked --bin ignore-bench
binary=$CARGO_TARGET_DIR/release/ignore-bench

bash "$bench/generate.sh" "$work/datasets" >"$work/cases.csv"
mkdir -m 700 "$fixture"
(
    umask 077
    ssh-keygen -q -t ed25519 -N '' -f "$fixture/host"
    ssh-keygen -q -t ed25519 -N '' -f "$fixture/client"
    mv "$fixture/client.pub" "$fixture/authorized_keys"
    rm -- "$fixture/client"
    od -An -N24 -tx1 /dev/urandom | tr -d ' \n' >"$fixture/password"
)
cp -- "$fixtures/layout.sh" "$fixture/ssh-layout.sh"
cat >"$fixture/layout.sh" <<'LAYOUT'
#!/bin/sh
set -eu
sh /fixture/ssh-layout.sh "$1"
mkdir -p "$1/.config/git"
cp /bench/256-16-1/global-ignore "$1/.config/git/ignore"
LAYOUT

base=$(awk -F, '$1 == "debian" {print $2}' "$fixtures/images.csv")
image=$(docker build --quiet --build-arg "BASE=$base" --build-arg SERVER=debian "$fixtures")
printf 'Server base: %s\nServer image: %s\n' "$base" "$image" >>"$work/environment"
container=$(docker run --detach --rm --publish 127.0.0.1::2022 \
    --mount "type=bind,src=$fixture,dst=/fixture,readonly" \
    --mount "type=bind,src=$work/datasets,dst=/bench,readonly" \
    "$image" /bin/sh /usr/local/lib/tfm-ssh/openssh.sh)
port=$(docker port "$container" 2022 | awk -F: '{print $NF}')
for ((attempt = 0; attempt < 100; attempt++)); do
    docker logs "$container" >"$work/server.log" 2>&1
    if grep -q 'Server listening' "$work/server.log"; then
        break
    fi
    sleep 0.1
done
grep -q 'Server listening' "$work/server.log"
docker exec "$container" /usr/sbin/sshd -V >>"$work/environment" 2>&1

measure() {
    /usr/bin/time -f 'peak_kib,%M' "$binary" "$@" 2>&1 | sed "s/^/$count,$rules,$depth,/"
}
while IFS=, read -r count rules depth leaf; do
    root=$work/datasets/${leaf%%/*}
    for ((rep = 0; rep < 7; rep++)); do
        measure match "$root" "$work/datasets/$leaf"
    done
    measure native "$root" "$work/datasets/$leaf"
    measure sftp "/bench/$leaf" "$port" "$fixture"
done <"$work/cases.csv" | tee "$work/results.csv"
python3 "$repo/scripts/git_ignore_benchmark_summary.py" "$work/cases.csv" "$work/results.csv" >"$work/medians.csv"
