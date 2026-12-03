#!/bin/sh
set -eu
export TMPDIR=${TMPDIR:-/var/tmp}
exec python3 -I -B "$(dirname "$0")/test-package-deb.py" "$@"
