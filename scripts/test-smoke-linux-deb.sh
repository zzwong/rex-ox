#!/usr/bin/env bash
# Run in the pinned Ubuntu qualification guest, with its apt pool and Rex fixture.
set -euo pipefail
export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
[[ $EUID == 0 && ${container:-} == podman && -f /run/.containerenv && $(ls /sys/class/net) == lo ]] ||
    fail 'Use a fresh Podman guest with --network=none.'
[[ $# == 1 && $1 == /fixtures/* && -x $1 ]] || fail 'Supply the dedicated Rex fixture under /fixtures.'
[[ ! -e /usr/bin/rex-gui && ! -e /usr/bin/rex-tui && ! -e /usr/bin/rex && ! -e /usr/local/bin/rex ]] ||
    fail 'Start without Rex or the clients installed.'
if [[ ! -s /pool/Packages ]] || ! awk '$5 == "/pool" && $6 ~ /^ro(,|$)/ {found=1} END {exit !found}' /proc/self/mountinfo; then
    fail 'Use a read-only apt pool.'
fi
here=$(dirname -- "$(realpath -e -- "$0")")
# shellcheck source=scripts/deb-smoke-policy.sh
source "$here/deb-smoke-policy.sh"
work=$(mktemp -d /var/tmp/rex-deb-test.XXXXXX)
pid=''
cleanup() {
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    rm -rf -- "$work"
}
trap cleanup EXIT
chmod 755 "$work"
export HOME="$work/home"
mkdir "$HOME" "$work/stage"

rejects() {
    local wanted=$1 output status=0
    shift
    output=$("$@" 2>&1) || status=$?
    [[ $status == 1 && $output == *"$wanted"* ]] || fail "Expected '$wanted', got $status: $output"
    printf 'PASS: rejected with %s\n' "$wanted"
}

verify_dpkg_policy ubuntu "$work"
override=/etc/dpkg/dpkg.cfg.d/zz-rex-test
printf 'path-include=/usr/share/doc/rex-ox/README.md\n' > "$override"
rejects 'dpkg configuration differs from the pinned image' verify_dpkg_policy ubuntu "$work"
rm "$override"
verify_dpkg_policy ubuntu "$work"

pkg="$work/pkg"
mkdir -p "$pkg"/{DEBIAN,usr/bin,usr/share/doc/rex-ox,usr/share/licenses/rex-ox}
cp /usr/bin/sleep "$pkg/usr/bin/rex-gui"
printf '#!/bin/sh\nexit 127\n' > "$pkg/usr/bin/rex-tui"
chmod +x "$pkg/usr/bin/rex-tui"
for doc in README.md CHANGELOG.md THIRD-PARTY-NOTICES.txt copyright; do
    printf 'Test fixture\n' > "$pkg/usr/share/doc/rex-ox/$doc"
done
cp "$pkg/usr/share/doc/rex-ox/copyright" "$work/stage/"
printf 'Test license\n' > "$pkg/usr/share/licenses/rex-ox/LICENSE"
printf 'Package: rex-ox\nVersion: 0.0.0-1\nArchitecture: amd64\nMaintainer: QA <qa@localhost>\nDepends: libc6\nDescription: inert qualification test fixture\n' > "$pkg/DEBIAN/control"
(cd "$pkg"; find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
dpkg-deb --root-owner-group --build "$pkg" "$work/fixture.deb"
package_paths "$work/fixture.deb" "$work/stage"
removal_paths "$work/stage" > "$work/remove-paths"
dpkg -i "$work/fixture.deb"
verify_integrity "$work/stage" "$work/verify" ubuntu "$work"
license=/usr/share/licenses/rex-ox/LICENSE
rm "$license"
rejects 'Package verification found unexpected changes' verify_integrity "$work/stage" "$work/verify" ubuntu "$work"
cp "$pkg/$license" "$license"

install -d -m 700 -o nobody -g nogroup "$work/early"
(cd "$work/early"; rejects 'The installed TUI did not draw rex-before$' \
    runuser -u nobody -- env -i PATH=/usr/bin:/bin bash "$here/deb-smoke-tui.sh" "$1")

cp /var/lib/dpkg/status "$work/app-status"
dpkg-query -W -f='${binary:Package}\t${Version}\t${Status}\n' > "$work/inventory"
snapshot_app_libraries "$work/inventory" > "$work/app-libraries.tsv"
printf 'deb [trusted=yes] file:/pool ./\n' > "$work/pool.list"
apt=(apt-get -o "Dir::Etc::sourcelist=$work/pool.list" -o Dir::Etc::sourceparts=-)
"${apt[@]}" update
"${apt[@]}" install -y --no-install-recommends python3-apt libxtst6

audit=(python3 -I -B "$here/deb-smoke-closure.py" "$work/app-status" "$work/app-libraries.tsv" "$work/maps" "$work")
snapshot_maps() {
    env -i PATH=/usr/bin:/bin LD_PRELOAD="$1" /usr/bin/rex-gui 30 &
    pid=$!
    sleep .2
    cmp -s /usr/bin/rex-gui "/proc/$pid/exe" || fail 'The fixture GUI did not start.'
    cp "/proc/$pid/maps" "$work/maps"
    kill "$pid"
    wait "$pid" || :
    pid=''
}
snapshot_maps ''
"${audit[@]}"
snapshot_maps liblzma.so.5
rejects 'outside the declared app dependency closure: /usr/lib/x86_64-linux-gnu/liblzma.so.' "${audit[@]}"
! grep -Fq '/libXau.so.' "$work/app-libraries.tsv" || fail 'The smoke-only fixture library was already installed.'
snapshot_maps libXau.so.6
rejects 'outside the declared app dependency closure: /usr/lib/x86_64-linux-gnu/libXau.so.' "${audit[@]}"

printf 'Left by a process\n' > /usr/share/doc/rex-ox/extra
printf 'Left by a process\n' > /usr/share/doc/rex-ox/README.md
dpkg --remove rex-ox
# Dpkg may itself remove a filtered filename listed in the database. Simulate a residual file.
printf 'Residual filtered doc\n' > /usr/share/doc/rex-ox/README.md
rejects 'The package left /usr/share/doc/rex-ox/README.md behind' require_absent < "$work/remove-paths"
rm /usr/share/doc/rex-ox/README.md
rejects 'The package left /usr/share/doc/rex-ox behind' require_absent < "$work/remove-paths"
rm /usr/share/doc/rex-ox/extra
rmdir /usr/share/doc/rex-ox
dpkg --purge rex-ox
require_absent < "$work/remove-paths"
[[ -d /usr/share/doc ]] || fail 'A shared directory was removed.'
printf '%s\n' 'PASS: all Debian smoke regression checks.'
