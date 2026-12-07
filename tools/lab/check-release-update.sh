#!/usr/bin/env bash
# Exercise a generated signed installer with three locally signed fixture tags.
set -euo pipefail
umask 077
if (( $# < 8 || $# > 9 )); then
    echo 'Usage: check-release-update.sh REX INSTALLER FIXTURE_CURL A B BAD EVIDENCE x11|wayland [API_REVISION]' >&2
    exit 2
fi
rex=$1 installer=$2 fake_curl=$3 old=$4 new=$5 bad=$6 evidence=$7 display=$8
revision=()
if [[ -n ${9:-} ]]; then
    revision=(--api-revision "$9")
    printf 'Requested client API revision: %s\n' "$9"
fi
[[ $rex = /* && $installer = /* && $fake_curl = /* && $evidence = /* && -f $installer && -x $fake_curl ]]
[[ $display = x11 || $display = wayland ]]
export TMPDIR=${TMPDIR:?Set TMPDIR to a private directory outside /tmp.}
kit=$(realpath "$(dirname "$0")")
python3 -I -B - "$kit" "$rex" <<'PY'
from pathlib import Path
import sys
sys.path.insert(0, sys.argv[1])
from core import is_installed_rex
path = Path(sys.argv[2])
if not path.is_file() or is_installed_rex(path):
    sys.exit('Supply a dedicated local lab server, not the installed server.')
PY

if [[ $display = wayland ]]; then
    # Serialize this harness's headless GNOME checks for the entire lab lifetime.
    exec 9>"$TMPDIR/.release-update-gnome.lock"
    flock -n 9
fi

name="d6-$$"
lab() { python3 -I -B "$kit/lab.py" "$name" "$@"; }
root=$(lab path)
mkdir -p "$(dirname "$root")" "$evidence"
mkdir -m 700 "$root"
export FLATPAK_USER_DIR="$root/flatpak"
cleanup() {
    local status=$?
    trap - EXIT
    if lab down && lab check; then
        # The installed release directories are read-only until the lab is down.
        find -P "$root" -type d -exec chmod u+w {} + && rm -rf -- "$root" || status=1
    else
        status=1
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

lab server start --rex "$rex"
lab session release-update -- /usr/bin/env 'PS1=lab$ ' /bin/sh -i
if [[ $display = x11 ]]; then
    lab x11 start
else
    # Count open handles just before GNOME starts, without changing any process.
    instances=$( { for proc in /proc/[0-9]*; do ls -l "$proc/fd" 2>/dev/null || :; done; } | awk '/inotify/{n++} END {print n+0}')
    # Leave room for GNOME and the clients to open their own handles.
    if (( instances >= 55 )); then
        echo "Headless GNOME not started: $instances inotify handles are open. Try again below 55 to leave room under 80." >&2
        exit 1
    fi
    echo "Inotify before headless GNOME: $instances"
    lab gnome start
fi
install_home="$root/install-home"
bin="$install_home/client bin"
mkdir -p "$install_home" "$root/fixture-tools" "$install_home/runtime"
ln -s "$fake_curl" "$root/fixture-tools/curl"
install_cli() {
    env -i PATH="$root/fixture-tools:/usr/bin:/bin" HOME="$install_home" TMPDIR="$TMPDIR" \
        XDG_CONFIG_HOME="$install_home/config" XDG_CACHE_HOME="$install_home/cache" \
        XDG_DATA_HOME="$install_home/data" XDG_STATE_HOME="$install_home/state" \
        XDG_RUNTIME_DIR="$install_home/runtime" FLATPAK_USER_DIR="$install_home/flatpak" \
        REX_OX_BIN="$bin" /bin/sh "$installer" "$@"
}
installed_client() {
    env -i PATH=/usr/bin:/bin HOME="$root/home" XDG_CONFIG_HOME="$root/config" \
        XDG_DATA_HOME="$root/data" XDG_STATE_HOME="$root/state" XDG_CACHE_HOME="$root/cache" \
        XDG_RUNTIME_DIR="$root/run" FLATPAK_USER_DIR="$FLATPAK_USER_DIR" REX_RUNTIME_DIR="$root/rex-run" "$@"
}

# The lab resolves --bin before it spawns a client. This wrapper execs the
# public entrypoint at launch, so the actual open still passes through it.
for client in rex-gui rex-tui; do
    printf '#!/bin/sh\nexec "%s/%s" "$@"\n' "$bin" "$client" > "$root/$client"
    chmod 700 "$root/$client"
done
launch_gui() { lab gui start --bin "$root/rex-gui" --session release-update --legacy-title "${revision[@]}"; }
server_pid() { python3 -c 'import json,sys; print(json.load(sys.stdin)["procs"][sys.argv[1]]["pid"])' "$1" < "$root/lab.json"; }
start_tick() { python3 -c 'import sys; print(open(f"/proc/{sys.argv[1]}/stat").read().rsplit(")", 1)[1].split()[19])' "$1"; }
session_id() {
    lab rex session list --json | python3 -c 'import json,sys; print(next(s["session_id"] for s in json.load(sys.stdin)["sessions"] if s["label"] == "release-update"))'
}
mark_input() { lab input "text:printf 'release-%s-%s\\n' $1 \"\$\$\"" enter; }
get_marker() {
    local label=$1 line
    for _ in {1..25}; do
        line=$(lab rex capture -s release-update --trim | grep -E "^release-$label-[0-9]+$" | tail -1) || :
        if [[ -n $line ]]; then printf '%s\n' "$line"; return; fi
        sleep .2
    done
    echo "Did not see the computed $label marker in the existing session." >&2
    return 1
}
snap() { cp -- "$(lab shot "$1")" "$evidence/$1.png"; }
versions() {
    for client in rex-gui rex-tui; do
        installed_client "$bin/$client" --version | grep -F "$client ${1#v} ("
        sha256sum -- "$bin/$client"
    done
}

install_cli --update "$old"
versions "$old"
launch_gui
mark_input before
before=$(get_marker before)
spid=$(server_pid server)
sid=$(session_id)
shell_pid=${before##*-}
server_tick=$(start_tick "$spid")
shell_tick=$(start_tick "$shell_pid")
printf 'Before update: server=%s start=%s session=%s shell=%s start=%s marker=%s\n' \
    "$spid" "$server_tick" "$sid" "$shell_pid" "$shell_tick" "$before"
snap before

gui_pid=$(server_pid gui)
gui_file=$(readlink "/proc/$gui_pid/exe")
install_cli --update "$new"
versions "$new"
[[ $(server_pid gui) = "$gui_pid" && $(readlink "/proc/$gui_pid/exe") = "$gui_file" ]]
mark_input attached
[[ $(get_marker attached) = "release-attached-$shell_pid" ]]
lab gui stop
launch_gui
[[ $(readlink "/proc/$(server_pid gui)/exe") = "$(realpath "$bin/rex-gui")" ]]
if [[ $display = x11 && ${REX_UPDATE_RECORD:-0} = 1 ]]; then
    lab record after --seconds 4 --input sleep:0.5 "text:printf 'release-%s-%s\\n' after \"\$\$\"" enter
    cp -- "$root/recordings/after.mp4" "$evidence/after.mp4"
else
    mark_input after
fi
[[ $(get_marker after) = "release-after-$shell_pid" ]]
snap after
lab gui stop
lab tui --bin "$root/rex-tui" --session release-update --out verify-tui "${revision[@]}" \
    'wait:lab$' 'text:printf "release-%s-%s\n" tui "$$"\r' "wait:release-tui-$shell_pid" 'wait:lab$' detach
[[ $(get_marker tui) = "release-tui-$shell_pid" ]]
cp -- "$root/verify-tui.txt" "$evidence/tui.txt"
install_cli --confirm

install_cli --update "$bad"
versions "$bad"
for client in rex-gui rex-tui; do
    status=0
    installed_client timeout 10 "$bin/$client" -S "unix://$root/rex-run/server.sock" release-update || status=$?
    [[ $status = 19 ]]
    printf 'The new %s did not open (fixture exit %s).\n' "$client" "$status"
done
rm -- "$root/fixture-tools/curl"
printf '#!/bin/sh\n: > "%s"\nexit 99\n' "$root/rollback-used-curl" > "$root/fixture-tools/curl"
chmod 700 "$root/fixture-tools/curl"
install_cli --rollback
[[ ! -e $root/rollback-used-curl ]]
versions "$new"
launch_gui
mark_input rollback
[[ $(get_marker rollback) = "release-rollback-$shell_pid" ]]
[[ $(server_pid server) = "$spid" && $(session_id) = "$sid" ]]
[[ $(start_tick "$spid") = "$server_tick" && $(start_tick "$shell_pid") = "$shell_tick" ]]
printf 'After rollback: server=%s start=%s session=%s shell=%s start=%s marker=release-rollback-%s\n' \
    "$spid" "$server_tick" "$sid" "$shell_pid" "$shell_tick" "$shell_pid"
snap rollback
install_cli --status
printf 'PASS: update, relaunch, interactive TUI and offline rollback kept the same server, session and shell.\n'
