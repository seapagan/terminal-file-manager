#!/bin/sh
set -eu

# Build the directory on the container filesystem, including the non-UTF-8 name.
suite=$1/suite
mkdir -p "$suite/child" "$suite/empty"
chmod 755 "$1" "$suite" "$suite/child" "$suite/empty"
if [ "${3:-container}" = container ]; then
    mkdir -p "$suite/denied" "$suite/staging/transfers/partial-tree"
    chmod 755 "$suite/staging" "$suite/staging/transfers" "$suite/staging/transfers/partial-tree"
    touch "$suite/staging/transfers/transfer-ready"
    ln -s missing-transfer-target "$suite/staging/transfers/transfer-link"
    printf 'copy fixture\n' > "$suite/staging/transfers/copy-source"
    printf 'keep remote contents\n' > "$suite/staging/transfers/partial-tree/conflict"
    chmod 644 "$suite/staging/transfers/transfer-ready" "$suite/staging/transfers/copy-source" \
        "$suite/staging/transfers/partial-tree/conflict"
    chmod 000 "$suite/denied"
fi
touch "$suite/child/child-marker"
printf 'fixture\n' > "$suite/plain-file"
chmod 640 "$suite/plain-file"
TZ=UTC0 touch -t 202311142213.20 "$suite/plain-file"
touch "$suite/missing-metadata"
if [ "${2:-raw}" = raw ]; then
    touch "$suite/$(printf 'byte-\377')"
else
    touch "$suite/byte-界"
fi
ln -s child "$suite/linked-dir"
ln -s plain-file "$suite/linked-file"
ln -s missing "$suite/broken-link"
