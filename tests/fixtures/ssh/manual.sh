#!/bin/sh
set -eu

fixtures=$(CDPATH='' cd "$(dirname "$0")" && pwd)
exec "$fixtures/run.sh" manual "$@"
