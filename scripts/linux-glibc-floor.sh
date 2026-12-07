#!/bin/sh
# Read the measured floor from a Noble package build log.
set -eu
[ "$#" = 1 ] || { echo 'Usage: linux-glibc-floor.sh BUILD_LOG' >&2; exit 2; }
floor=$(awk '/^requires: glibc [0-9]+\.[0-9]+(\.[0-9]+)? or newer$/ {floor=$3; count++}
             END {if (count == 1) print floor}' "$1")
if [ -z "$floor" ] || ! dpkg --compare-versions "$floor" le 2.39; then
    printf 'Expected a measured glibc floor at or below 2.39; got %s.\n' "${floor:-no measurement}" >&2
    exit 1
fi
printf '%s\n' "$floor"
