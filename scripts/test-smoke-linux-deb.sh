#!/usr/bin/env bash
# Run in the pinned Ubuntu qualification guest, with its apt pool and Rex fixture.
set -euo pipefail
export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
[[ $EUID == 0 && ${container:-} == podman && -f /run/.containerenv && $(ls /sys/class/net) == lo ]] ||
    fail 'Use a fresh Podman guest with --network=none.'
# shellcheck disable=SC1091
. /etc/os-release
arch=$(uname -m) deb_arch=$(dpkg --print-architecture)
case "$ID:$VERSION_ID:$deb_arch:$arch" in
    ubuntu:24.04:amd64:x86_64|ubuntu:24.04:arm64:aarch64) ;;
    *) fail 'Use the pinned Ubuntu 24.04 amd64 or arm64 guest.' ;;
esac
[[ $# == 1 ]] || fail 'Supply the executable Rex fixture under /fixtures.'
rex=$(realpath -e -- "$1")
[[ $rex == /fixtures/* && -x $rex && -f $rex ]] || fail 'Supply the executable Rex fixture under /fixtures.'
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
override=''
purge_needed=false
cleanup() {
    local status=$?
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    if [[ -n $override ]]; then rm -f -- "$override" || status=1; fi
    if $purge_needed; then dpkg --purge rex-ox || status=1; fi
    rm -rf -- "$work" || status=1
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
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
override=''
verify_dpkg_policy ubuntu "$work"

pkg="$work/pkg"
prefix=rex-ox-0.0.0-linux-$arch
app=io.github.zzwong.RexOx
archive="$work/$prefix.tar.gz"
desktop="/usr/share/applications/$app.desktop"
metainfo="/usr/share/metainfo/$app.metainfo.xml"
license=/usr/share/licenses/rex-ox/LICENSE
notices=/usr/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt
copyright=/usr/share/doc/rex-ox/copyright
mkdir -p "$pkg"/{DEBIAN,usr/bin,usr/share/applications,usr/share/doc/rex-ox,usr/share/licenses/rex-ox}
cp /usr/bin/sleep "$pkg/usr/bin/rex-gui"
printf '#!/bin/sh\nexit 127\n' > "$pkg/usr/bin/rex-tui"
chmod +x "$pkg/usr/bin/rex-tui"
for doc in README.md CHANGELOG.md THIRD-PARTY-NOTICES.txt; do
    printf '%s fixture\n' "$doc" > "$pkg/usr/share/doc/rex-ox/$doc"
done
printf 'Test license\n' > "$pkg$license"
printf 'Test desktop\n' > "$pkg$desktop"
for size in 16 24 32 48 64 128 256 512; do
    dir="/usr/share/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$pkg$dir"
    printf 'Test icon %s\n' "$size" > "$pkg$dir/$app.png"
done
icon="/usr/share/icons/hicolor/512x512/apps/$app.png"
cp -a "$pkg/usr" "$work/$prefix"
tar -czf "$archive" -C "$work" "$prefix"
{ cat -- "$pkg$license"; printf '\n\n'; cat -- "$pkg$notices"; } > "$pkg$copyright"
mkdir "$pkg/usr/share/metainfo"
printf '<component type="desktop-application"><id>%s</id></component>\n' "$app" > "$pkg$metainfo"
printf 'Package: rex-ox\nVersion: 0.0.0-1\nArchitecture: %s\nMaintainer: QA <qa@localhost>\nDepends: libc6\nDescription: inert qualification test fixture\n' \
    "$deb_arch" > "$pkg/DEBIAN/control"
# Correct dpkg checksums are not proof that the bytes match the release tarball.
printf 'Wrong desktop\n' > "$pkg$desktop"
(cd "$pkg"; find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
dpkg-deb --root-owner-group --build "$pkg" "$work/fixture.deb"
package_paths "$work/fixture.deb" "$work/stage"
stage_payload "$work/stage" "$work/fixture.deb" "$archive" "$prefix"
mkdir "$work/omitted"
grep -Fxv "$icon" "$work/stage/files" > "$work/omitted/files"
rejects 'The package file list differs from the expected payload' \
    stage_payload "$work/omitted" "$work/fixture.deb" "$archive" "$prefix"
removal_paths "$work/stage" > "$work/remove-paths"
require_absent < "$work/remove-paths"
purge_needed=true
dpkg -i "$work/fixture.deb"
verify_integrity "$work/stage" "$work/verify" ubuntu "$work"
rejects "The installed $desktop differs from the expected payload" verify_payload "$work/stage" "$work/payload"
rm "$license"
rejects 'Package verification found unexpected changes' verify_integrity "$work/stage" "$work/verify" ubuntu "$work"
cp "$pkg$license" "$license"
verify_integrity "$work/stage" "$work/verify" ubuntu "$work"
cp "$work/stage/expected${desktop#/usr}" "$desktop"
verify_payload "$work/stage" "$work/payload"
grep -Fxq -- "$(sha256sum -- "$metainfo")" "$work/payload" ||
    fail 'The payload evidence omitted the expected AppStream XML digest.'
for path in "$icon" "$license" "$copyright" "$metainfo"; do
    printf 'Wrong bytes\n' > "$path"
    rejects "The installed $path differs from the expected payload" verify_payload "$work/stage" "$work/payload"
    cp "$pkg$path" "$path"
done

install -d -m 700 -o nobody -g nogroup "$work/early"
(cd "$work/early"; rejects 'The installed TUI did not draw rex-before$' \
    runuser -u nobody -- env -i PATH=/usr/bin:/bin bash "$here/deb-smoke-tui.sh" "$rex")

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
rejects "outside the declared app dependency closure: /usr/lib/$arch-linux-gnu/liblzma.so." "${audit[@]}"
! grep -Fq '/libXau.so.' "$work/app-libraries.tsv" || fail 'The smoke-only fixture library was already installed.'
snapshot_maps libXau.so.6
rejects "outside the declared app dependency closure: /usr/lib/$arch-linux-gnu/libXau.so." "${audit[@]}"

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
purge_needed=false
[[ -z $(dpkg-query -W -f='${db:Status-Abbrev}' rex-ox 2>/dev/null || :) ]] || fail 'The package still has a database entry after purge.'
ln -s /nonexistent /usr/bin/rex-tui
rejects 'The package left /usr/bin/rex-tui behind' require_absent < "$work/remove-paths"
rm /usr/bin/rex-tui
require_absent < "$work/remove-paths"
[[ -d /usr/share/doc ]] || fail 'A shared directory was removed.'
printf '%s\n' 'PASS: all Debian smoke regression checks.'
