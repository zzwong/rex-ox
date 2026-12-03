#!/bin/sh
# Run from either the staged kit or the checkout (with explicit --gui/--rex).
set -eu
umask 077
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
if [ -f "$here/SHA256SUMS" ] && ! (cd "$here" && sha256sum --status -c SHA256SUMS); then
    echo 'The staged kit failed verification. Ask for it to be staged again.' >&2
    exit 1
fi
exec python3 -I -B "$here/run.py" "$@"
