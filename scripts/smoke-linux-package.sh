#!/usr/bin/env bash
# Run inside the disposable runtime container, not against a desktop server.
set -euo pipefail
mode=legacy
if [[ ${1:-} == --native ]]; then
    mode=native
    shift
fi
if [[ $# != 4 && ( $mode == native || $# != 3 ) ]]; then
    echo 'usage: smoke-linux-package.sh ARCHIVE VERSION COMMIT [TARGET]' >&2
    echo '   or: smoke-linux-package.sh --native ARCHIVE VERSION COMMIT TARGET' >&2
    exit 2
fi
archive=$(realpath -e -- "$1")
version=$2
commit=$3
target=${4-x86_64-unknown-linux-gnu}
case $target in
    x86_64-unknown-linux-gnu) arch=x86_64; guest=amd64; machine='Advanced Micro Devices X86-64' ;;
    aarch64-unknown-linux-gnu) arch=aarch64; guest=arm64; machine=AArch64 ;;
    *) printf 'Unsupported runtime target: %s\n' "$target" >&2; exit 2 ;;
esac
client=()
vulkan=()
rex=${SMOKE_REX_BIN:-}
revision=${SMOKE_API_REVISION:-${REX_OX_API_REVISION:-}}
if [[ $mode == native ]]; then
    foreign=$(dpkg --print-foreign-architectures)
    if [[ $(uname -m) != "$arch" || $(dpkg --print-architecture) != "$guest" || -n $foreign ]]; then
        printf 'Native smoke requires an %s guest with dpkg architecture %s and no foreign architectures.\n' "$arch" "$guest" >&2
        exit 2
    fi
    if [[ $rex != /fixture/rex || ! -f $rex || ! -x $rex || -L $rex ]]; then
        echo 'Mount the approved executable Rex fixture at /fixture/rex. Use test-linux-package-runtime.sh.' >&2
        exit 2
    fi
    revision=${revision:-31}
    driver=/usr/share/vulkan/icd.d/lvp_icd.$arch.json
    if [[ ! -r $driver ]]; then
        driver=/usr/share/vulkan/icd.d/lvp_icd.json
    fi
    [[ -r $driver ]] || { echo 'Missing native Mesa lavapipe ICD.' >&2; exit 2; }
    vulkan=("VK_ICD_FILENAMES=$driver")
    printf 'Native executor: linux/%s (%s), lavapipe: %s\n' "$guest" "$arch" "$driver"
else
    [[ $(uname -m) == x86_64 ]] || { echo 'The legacy runtime container must be x86_64.' >&2; exit 2; }
    # The legacy fixture stays native even when the packaged clients run through QEMU.
    : "${rex:?use test-linux-package-runtime.sh to provide a disposable server fixture}"
    if [[ $guest == arm64 ]]; then
        client=(qemu-aarch64 -L /)
        qemu=$(qemu-aarch64 --version)
        printf 'QEMU executor: %s\n' "${qemu%%$'\n'*}"
    else
        echo 'Legacy executor: linux/amd64 (direct)'
    fi
fi
if [[ -n $revision && ! $revision =~ ^(2[0-9]|3[0-9])$ ]]; then
    echo 'SMOKE_API_REVISION must be between 20 and 39.' >&2
    exit 2
fi
here=$(dirname -- "$(realpath -e -- "$0")")
relay="$here/../tools/lab/relay.py"
pixels="$here/smoke-linux-pixels.py"
[[ -r $pixels ]] || { printf 'Missing X11 pixel checker: %s\n' "$pixels" >&2; exit 2; }
if [[ -n $revision && ! -f $relay ]]; then
    echo 'A negotiated revision check requires the lab relay. Use test-linux-package-runtime.sh.' >&2
    exit 2
fi
root=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-package.XXXXXX")
pids=()
# shellcheck disable=SC2329  # Invoked by the EXIT trap.
cleanup() {
    local status=$? n i log
    for ((n = ${#pids[@]} - 1; n >= 0; n--)); do
        kill "${pids[n]}" 2>/dev/null || true
    done
    # Bound shutdown so a stuck process cannot hide the smoke result.
    for ((i = 0; i < 50; i++)); do
        [[ -n $(jobs -pr; jobs -ps) ]] || break
        sleep 0.1
    done
    while IFS= read -r n; do
        if kill -KILL "$n" 2>/dev/null; then
            printf 'Smoke process %s did not stop after SIGTERM.\n' "$n" >&2
            if ((status == 0)); then status=1; fi
        fi
    done < <(jobs -pr; jobs -ps)
    wait 2>/dev/null || true
    if ((status != 0)); then
        for log in server xvfb gui tui-relay gui-relay; do
            if [[ -f $root/$log.log ]]; then
                printf '\n--- %s ---\n' "$log" >&2
                tail -60 "$root/$log.log" >&2 || true
            fi
        done
    fi
    if ! rm -rf -- "$root"; then
        printf 'Could not remove smoke scratch directory: %s\n' "$root" >&2
        if ((status == 0)); then status=1; fi
    fi
    if ((status == 0)); then echo 'Smoke processes stopped and scratch was removed.'; fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

name="rex-ox-$version-linux-$arch"
[[ ${archive##*/} == "$name.tar.gz" ]] || { printf 'Expected an archive named %s.tar.gz, got %s\n' "$name" "${archive##*/}" >&2; exit 1; }
tar -xzf "$archive" -C "$root"
pkg="$root/$name"
if [[ $mode == native ]]; then
    # Reject foreign payloads before host binfmt handlers could run them.
    for binary in "$rex" "$pkg/bin/rex-gui" "$pkg/bin/rex-tui"; do
        if ! LC_ALL=C readelf -h -- "$binary" | awk -F ': *' -v machine="$machine" '
            /^ +Class:/   { elf64 = ($2 == "ELF64") }
            /^ +Data:/    { little_endian = ($2 ~ /little endian$/) }
            /^ +Type:/    { executable = ($2 ~ /^(DYN|EXEC) /) }
            /^ +Machine:/ { native = ($2 == machine); headers++ }
            END { exit !(headers == 1 && elf64 && little_endian && executable && native) }
        '; then
            printf 'Expected a little-endian %s ELF64 executable: %s\n' "$machine" "$binary" >&2
            exit 1
        fi
    done
fi
app=io.github.zzwong.RexOx
# Neither the desktop session nor the caller's Rex settings should reach the test.
lab=(env -i PATH=/usr/bin:/bin HOME="$root/home" SHELL=/bin/sh TERM=xterm-256color TMPDIR="$root"
    XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data" XDG_STATE_HOME="$root/state"
    XDG_CACHE_HOME="$root/cache" XDG_RUNTIME_DIR="$root/run" REX_RUNTIME_DIR="$root/rex-run")
clients_env=("${lab[@]}")
if [[ -n ${REX_OX_API_REVISION:-} ]]; then clients_env+=("REX_OX_API_REVISION=$REX_OX_API_REVISION"); fi
mkdir -p "$root/home" "$root/config/rex-gui" "$root/data" "$root/state" "$root/cache"
install -d -m700 "$root/run" "$root/rex-run"
for app_bin in rex-gui rex-tui; do
    actual=$("${clients_env[@]}" timeout -k 5s 30s "${client[@]}" "$pkg/bin/$app_bin" --version)
    expected="$app_bin $version ($commit)"
    [[ $actual == "$expected" ]] || { printf 'Expected %s, got %s\n' "$expected" "$actual" >&2; exit 1; }
    printf '%s\n' "$actual"
done
desktop_entry="$pkg/share/applications/$app.desktop"
desktop-file-validate "$desktop_entry"
grep -Fxq "StartupWMClass=$app" "$desktop_entry"
grep -Fxq "Icon=$app" "$desktop_entry"
for size in 16 24 32 48 64 128 256 512; do
    icon="$pkg/share/icons/hicolor/${size}x${size}/apps/$app.png"
    [[ -f $icon && -s $icon ]] || { printf 'Missing, empty or non-file icon: %s\n' "$icon" >&2; exit 1; }
done
test ! -e "$pkg/share/icons/hicolor/scalable/apps/$app.svg"
readme_dir="$pkg/share/doc/rex-ox"
if grep -Eq 'docs/images/|<img src="https?:|package: omit' "$readme_dir/README.md"; then
    echo 'Packaged README references remote or repository-only media' >&2
    exit 1
fi
logo="../../icons/hicolor/256x256/apps/$app.png"
if ! grep -Fq "src=\"$logo\"" "$readme_dir/README.md" || [[ ! -f $readme_dir/$logo ]]; then
    printf 'Packaged README logo does not resolve: %s\n' "$logo" >&2
    exit 1
fi
test -s "$pkg/share/licenses/rex-ox/LICENSE"
test -s "$readme_dir/CHANGELOG.md"
notices="$readme_dir/THIRD-PARTY-NOTICES.txt"
for line in 'rex-ox third-party notices' "Target: $target" \
    'Assets and vendored code' 'Native code and toolchain runtime' \
    'Rust dependency licence texts and notices' 'Rust standard library and runtime' \
    'uucode: licenses/LICENSE_Bjoern_Hoehrmann' \
    'Copyright (c) 2008-2009 Bjoern Hoehrmann <bjoern@hoehrmann.de>' \
    'uucode: licenses/LICENSE_unicode' 'Copyright © 1991-2025 Unicode, Inc.' \
    'option-ext 0.2.0: MPL-2.0' 'aws-lc-rs 1.19.0 (LICENSE)' \
    'aws-lc-sys 0.47.0 (aws-lc/LICENSE)' 'aws-lc-sys 0.47.0 (aws-lc/third_party/fiat/LICENSE)' \
    'aws-lc-sys 0.47.0 (upstream aws-lc-sys-0.47.0-jitterentropy.txt)'; do
    grep -Fxq "$line" "$notices" || { printf 'Missing packaged notice line: %s\n' "$line" >&2; exit 1; }
done
# Every relative link in the packaged README must resolve inside the package.
while IFS= read -r target; do
    [[ -e $readme_dir/${target%%#*} ]] || { printf 'Packaged README link does not resolve: %s\n' "$target" >&2; exit 1; }
done < <(grep -o '](\([^)h#][^)]*\))' "$readme_dir/README.md" | sed 's/^](\(.*\))$/\1/')

wait_for_socket() {
    local path=$1 pid=$2 i
    for ((i = 0; i < 100; i++)); do
        [[ ! -S $path ]] || return 0
        kill -0 "$pid" || return 1
        sleep 0.1
    done
    printf 'Timed out waiting for %s\n' "$path" >&2
    return 1
}

# client.list does not report the negotiated revision. Audit WELCOME frames on
# separate relay endpoints so a CLI or the other client can't satisfy the check.
start_relay() {
    local role=$1 relay_socket="$root/$1.sock"
    client_endpoint=$endpoint
    [[ -n $revision ]] || return 0
    local control="$root/$role-relay.json"
    printf '{}\n' > "$control"
    "${lab[@]}" python3 -I "$relay" "$relay_socket" "$socket" "$control" --audit-resume >"$root/$role-relay.log" 2>&1 &
    local pid=$!
    pids+=("$pid")
    wait_for_socket "$relay_socket" "$pid"
    client_endpoint="unix://$relay_socket"
}

check_revision() {
    local role=$1
    [[ -n $revision ]] || return 0
    if ! awk -v expected="r$revision" '
        $2 == "conn" && $4 == "control" && $5 == "down" && $6 == "welcome" {
            print "  control WELCOME " $7
            found = 1
            if ($7 != expected) wrong = 1
        }
        END { exit (!found || wrong) }
    ' "$root/$role-relay.log"; then
        printf 'Expected packaged rex-%s to negotiate API r%s.\n' "$role" "$revision" >&2
        return 1
    fi
    printf 'Packaged rex-%s negotiated API r%s.\n' "$role" "$revision"
}

printf '{"onboarded":true}\n' > "$root/config/rex-gui/settings.json"
printf '%s\n' '-- Disposable server config' > "$root/init.lua"
socket="$root/rex-run/server.sock"
endpoint="unix://$socket"
"${lab[@]}" "$rex" server run --listen "$endpoint" --state-dir "$root/server-state" \
    --restore=false --config "$root/init.lua" >"$root/server.log" 2>&1 &
server_pid=$!
pids+=("$server_pid")
wait_for_socket "$socket" "$server_pid"

start_relay tui
"${clients_env[@]}" timeout -k 5s 60s "${client[@]}" "$pkg/bin/rex-tui" -S "$client_endpoint" probe
check_revision tui

rex_cli=("${lab[@]}" "$rex" -S "$endpoint" --autostart=false --timeout=2s)
# Spaces with truecolor backgrounds avoid font- or theme-dependent glyphs.
colors=('37;211;157' '233;93;39' '171;61;219')
# shellcheck disable=SC2016  # The fixture expands its own positional parameters.
session=$("${rex_cli[@]}" new --json release-smoke -- /bin/sh -c '
    set -eu
    draw() {
        printf "\033[3;5H"
        for rgb do printf "\033[48;2;%sm      " "$rgb"; done
        printf "\033[0m"
    }
    stty -echo
    printf "\033[?25l"
    draw "$@"
    IFS= read -r trigger
    [ "$trigger" = rex-smoke-render ]
    draw "$3" "$2" "$1"
    IFS= read -r unused
' rex-smoke "${colors[@]}" | jq -er '.session_id')
"${lab[@]}" Xvfb -screen 0 1280x800x24 -nolisten tcp -displayfd 3 3>"$root/display" >"$root/xvfb.log" 2>&1 &
xvfb_pid=$!
pids+=("$xvfb_pid")
for ((i = 0; i < 100; i++)); do
    [[ ! -s $root/display ]] || break
    kill -0 "$xvfb_pid"
    sleep 0.1
done
[[ -s $root/display ]]
display=("DISPLAY=:$(< "$root/display")" XDG_SESSION_TYPE=x11)
start_relay gui
"${clients_env[@]}" "${display[@]}" "${vulkan[@]}" REX_GUI_MOTION=off \
    "${client[@]}" "$pkg/bin/rex-gui" -S "$client_endpoint" release-smoke >"$root/gui.log" 2>&1 &
gui_pid=$!
pids+=("$gui_pid")

gui_alive() {
    if ! kill -0 "$gui_pid" 2>/dev/null; then
        printf 'Packaged rex-gui exited while waiting for %s.\n' "$1" >&2
        return 1
    fi
}

app_class=${app//./\\.}
deadline=$((SECONDS + 60))
stage='the X11 window'
attached=false
while ((SECONDS < deadline)); do
    gui_alive "$stage"
    if window=$("${lab[@]}" "${display[@]}" xdotool search --limit 1 --onlyvisible --class "^$app_class$" 2>/dev/null); then
        stage='attachment to the disposable session'
        if "${rex_cli[@]}" api call client.list '{}' |
           jq -e --arg id "$session" 'any(.clients[]; .info.name == "rex-gui" and (.session_ids // [] | index($id) != null))' >/dev/null; then
            attached=true
            break
        fi
    fi
    sleep 0.25
done
if ! $attached; then
    printf 'Timed out waiting for %s (60s window/attach deadline).\n' "$stage" >&2
    exit 1
fi
check_revision gui
echo 'Packaged rex-gui mapped a window and attached to the disposable session.'
"${lab[@]}" "${display[@]}" xdotool windowfocus "$window"

# QEMU may paint chrome long before terminal cells. Anchor both samples to
# the shell's pattern and spend a single budget on baseline and marker.
graphics_deadline=$((SECONDS + 120))
frame_signature() {
    local remaining=$((graphics_deadline - SECONDS))
    ((remaining > 0)) || return 1
    ((remaining <= 5)) || remaining=5
    "${lab[@]}" "${display[@]}" timeout "$remaining" xwd -silent -id "$window" |
        "${lab[@]}" python3 -I -B "$pixels" "$@"
}

graphics_timeout() {
    printf 'Timed out waiting for %s (120s graphics deadline).\n' "$1" >&2
    exit 1
}

stage='a stable terminal baseline pattern'
previous=
baseline=
while ((SECONDS < graphics_deadline)); do
    gui_alive "$stage"
    if signature=$(frame_signature "${colors[@]}"); then
        if [[ $signature == "$previous" ]]; then
            baseline=$signature
            break
        fi
        previous=$signature
    else
        previous=
    fi
    sleep 1
done
[[ -n $baseline ]] || graphics_timeout "$stage"
echo 'Packaged rex-gui rendered a stable terminal baseline on X11.'

stage='the post-attach terminal marker pattern'
((SECONDS < graphics_deadline)) || graphics_timeout "$stage"
# The fixture consumes this once, without echo, reversing the same cells.
# A late startup frame cannot match the opposite color order at that geometry.
"${rex_cli[@]}" send -s release-smoke $'rex-smoke-render\r' || {
    echo 'Could not trigger the disposable shell marker.' >&2
    exit 1
}
while ((SECONDS < graphics_deadline)); do
    gui_alive "$stage"
    if signature=$(frame_signature "${colors[2]}" "${colors[1]}" "${colors[0]}") &&
       [[ $signature == "$baseline" ]] && ((SECONDS < graphics_deadline)); then
        echo 'Packaged rex-gui rendered the post-attach terminal marker on X11.'
        exit 0
    fi
    sleep 1
done
graphics_timeout "$stage"
