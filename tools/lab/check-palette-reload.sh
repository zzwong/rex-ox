#!/usr/bin/env bash
# Usage: bash tools/lab/check-palette-reload.sh BIN REX [--api-revision 20]
# Optional REX_LAB_EVIDENCE saves the lab screenshots outside the scratch directory.
set -euo pipefail
export TMPDIR=${TMPDIR:-/var/tmp}
if (( $# < 2 )); then
    echo 'Usage: check-palette-reload.sh BIN REX [--api-revision N]' >&2
    exit 2
fi
bin=$1 rex=$2
shift 2
name=palette-reload-$$
lab() { python3 -I -B "$(dirname "$0")/lab.py" "$name" "$@"; }
root=$(lab path)
mkdir -p "$(dirname "$root")"
mkdir -m 700 "$root"
cleanup() {
    local status=$?
    lab down && lab check && rm -rf "$root" || exit 1
    exit "$status"
}
trap cleanup EXIT

bind() { printf 'rex.bind("alt+f%s", "client.tab.new")\n' "$1" > "$root/init.lua"; }
open_palette() { lab input ctrl+shift+p sleep:0.25 'text:new tab' sleep:0.8; }
reopen_palette() { lab input esc sleep:0.2 esc sleep:0.25; open_palette; }
snap() {
    local shot
    shot=$(lab shot "$1")
    if [[ -n ${REX_LAB_EVIDENCE:-} ]]; then
        mkdir -p "$REX_LAB_EVIDENCE"
        cp "$shot" "$REX_LAB_EVIDENCE/"
    fi
}
image_command=convert
if command -v magick >/dev/null; then image_command=magick; fi
region() { "$image_command" "$root/shots/$1.png" -crop "$2" +repage -depth 8 rgba:- | sha256sum; }
# The default Xvfb viewport is 1280x800. Mask the caret and the part of the
# selected row that holds the shortcut so query and selection are checked separately.
hint() { region "$1" 80x23+732+149; }
query() { region "$1" 48x18+501+86; }
selection() { region "$1" 140x23+473+149; }
check() {
    local message=$1
    shift
    if ! test "$@"; then
        echo "FAIL: $message" >&2
        exit 1
    fi
}

bind 8
lab server start --rex "$rex"
lab session s1
lab x11 start
lab gui start --bin "$bin" --session s1 --settings '{"color_scheme":"dark"}' "$@"
open_palette
snap before
bind 9
lab rex config reload
sleep 1.2
snap still-open
reopen_palette
snap reopened
check 'the still-open New Tab hint did not change' "$(hint before)" != "$(hint still-open)"
check 'the hint changed again on reopen' "$(hint still-open)" = "$(hint reopened)"
check 'the query changed on reload' "$(query before)" = "$(query still-open)"
check 'the selected row changed on reload' "$(selection before)" = "$(selection still-open)"
echo 'PASS: the open New Tab row updated, with the query and selection intact'

printf '\n' > "$root/init.lua"
lab rex config reload
sleep 1.2
snap cleared
reopen_palette
snap cleared-reopened
check 'clearing the override did not change the open hint' "$(hint cleared)" != "$(hint still-open)"
check 'the cleared hint disagrees with the effective hint on reopen' "$(hint cleared)" = "$(hint cleared-reopened)"
echo 'PASS: clearing the override restored the effective hint without reopening'

# Go to Directory is the second row for "new tab". Type in its field, but do not pick a directory.
lab input down sleep:0.15 enter sleep:0.6 ctrl+a 'text:fixture-query' sleep:0.75
snap step-before
bind 8
lab rex config reload
sleep 1.2
snap step-after
step_query() { region "$1" 144x18+517+86; }
check 'the second step did not open' "$(step_query step-before)" != "$(step_query cleared-reopened)"
check 'reload dismissed the second step or changed its text' "$(step_query step-before)" = "$(step_query step-after)"
lab input esc sleep:0.35 up sleep:0.45
snap back
check 'going Back did not restore the parent query' "$(query back)" = "$(query before)"
check 'the cached New Tab row did not get the restored override' "$(hint back)" = "$(hint before)"
echo 'PASS: the second step kept its text; Back showed the updated cached New Tab row'
