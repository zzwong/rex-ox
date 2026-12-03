#!/usr/bin/env bash
# The base images already have script(1). Keep Python, Xvfb and their dependencies out of this check.
set -euo pipefail
rex=$1
out=$PWD
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
[[ $rex == /fixtures/* && -x $rex ]] || fail 'Supply a dedicated server under /fixtures.'
export HOME="$out/home" XDG_CONFIG_HOME="$out/config" XDG_DATA_HOME="$out/data" XDG_STATE_HOME="$out/state"
export XDG_CACHE_HOME="$out/cache" XDG_RUNTIME_DIR="$out/run" REX_RUNTIME_DIR="$out/rex" TERM=xterm-256color
export FLATPAK_USER_DIR="$XDG_DATA_HOME/flatpak"
mkdir -m 700 -- "$HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" \
    "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR" "$REX_RUNTIME_DIR"
: > config.lua
server=''
pty=''
cleanup() {
    local pid
    for pid in "$pty" "$server"; do
        if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    done
}
trap cleanup EXIT
trap 'exit 143' TERM
trap 'exit 130' INT

endpoint="unix://$REX_RUNTIME_DIR/server.sock"
timeout -k 2s 65s "$rex" server run --listen "$endpoint" --state-dir "$out/server-state" \
    --restore=false --config "$out/config.lua" > server.log 2>&1 &
server=$!
for ((i=0; i<150; ++i)); do
    [[ ! -S $REX_RUNTIME_DIR/server.sock ]] || break
    sleep .1
done
[[ -S $REX_RUNTIME_DIR/server.sock ]] || fail 'The private server did not open its socket.'
rex_cli() { "$rex" -S "$endpoint" --autostart=false --timeout=5s "$@"; }
rex_cli new installed-tui -c "$HOME" -- /bin/sh -c 'PS1="rex-before$ " exec /bin/sh -i'

mkfifo input
exec 3<>input
# No PTY echo: only output drawn by rex-tui can satisfy the checks below.
# shellcheck disable=SC2016
timeout -k 2s 45s script --quiet --flush --return --echo=never -c \
    'stty cols 120 rows 40; exec /usr/bin/rex-tui -S "unix://$REX_RUNTIME_DIR/server.sock" installed-tui' \
    transcript.raw <&3 3>&- > /dev/null &
pty=$!
wait_for() {
    local text=$1
    for ((tries=0; tries<100; ++tries)); do
        if grep -aFq -- "$text" transcript.raw 2>/dev/null; then return; fi
        sleep .1
    done
    fail "The installed TUI did not draw $text."
}
wait_for 'rex-before$'
a=$((RANDOM + 10000)); b=$((RANDOM + 10000)); nonce=$((a * 100000 + b))
# Evaluate the arithmetic in the remote shell, not in the test driver.
# shellcheck disable=SC2016
printf 'printf '\''EARLY-%%d\\n'\'' "$((%d*100000+%d))"; PS1=$(printf '\''EARLY-NEXT-%%d$ '\'' "$((%d*100000+%d))")\r' \
    "$a" "$b" "$a" "$b" >&3
wait_for "EARLY-$nonce"
wait_for "EARLY-NEXT-$nonce\$"
rex_cli capture -s installed-tui --trim > capture.txt
awk -v result="EARLY-$nonce" -v prompt="EARLY-NEXT-$nonce\$" \
    '$0 == prompt && previous == result {found=1} {previous=$0} END {exit !found}' capture.txt ||
    fail 'The private shell did not return the computed result and a fresh prompt.'
printf '\035' >&3
sleep .3
printf 'd' >&3
wait "$pty" || fail 'The installed TUI did not detach cleanly.'
pty=''
printf '%s\n' 'PASS: The installed TUI drew a computed result and a new prompt before smoke tools were installed.'
