#!/bin/sh
# Report direct runtime libraries after checking the release linking policy.
set -eu
export LC_ALL=C
binary=$1
dynamic=$(readelf -d -- "$binary")
if printf '%s\n' "$dynamic" | grep -Eq '\((RPATH|RUNPATH)\)|\(NEEDED\).*\[[^]]*/'; then
    printf 'package-linux: %s refers to build-machine library paths\n' "$binary" >&2
    exit 1
fi
if printf '%s\n' "$dynamic" | grep -Eq '\(NEEDED\).*\[lib(crypto|ssl|aws[_-]lc)([._-][^]]*)?\]'; then
    printf 'package-linux: %s links to a shared TLS library; use bundled static AWS-LC\n' "$binary" >&2
    exit 1
fi
printf '%s\n' "$dynamic" | grep '(NEEDED)'
