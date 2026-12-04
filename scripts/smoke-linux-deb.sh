#!/usr/bin/env bash
# Run in a fresh, offline Podman guest. This changes its package database.
set -euo pipefail
export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive

usage() {
    printf '%s\n' \
        'Usage: smoke-linux-deb.sh [--api-revision N] [--record]' \
        '    OLD_DEB OLD_TAR OLD_COMMIT NEW_DEB NEW_TAR NEW_COMMIT REX GRID EVIDENCE' \
        '   or: smoke-linux-deb.sh --fresh [--api-revision N] [--record]' \
        '    NEW_DEB NEW_TAR NEW_COMMIT REX GRID EVIDENCE' \
        'Use a pinned amd64 Podman guest with --pull=never --network=none, as in packaging/debian/README.md.' \
        'Mount a trusted local apt pool with a Packages index read-only at /pool.' \
        'Supply each qualified tarball, its local Debian package and full build commit,' \
        'a dedicated Rex fixture, and lab_grid. EVIDENCE must be an empty writable directory.'
}

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

prompt_options=()
record=false
fresh=false
revision_env=()
while [[ ${1:-} == -* ]]; do
    case $1 in
        -h|--help) usage; exit 0 ;;
        --api-revision)
            [[ ${2:-} =~ ^(2[0-9]|30)$ ]] || fail 'Choose an API revision from 20 to 30.'
            prompt_options+=(--api-revision "$2"); revision_env=("REX_OX_API_REVISION=$2"); shift ;;
        --fresh) fresh=true ;;
        --record) record=true; prompt_options+=(--record) ;;
        *) usage >&2; exit 2 ;;
    esac
    shift
done
if $fresh; then
    [[ $# == 6 ]] || { usage >&2; exit 2; }
else
    [[ $# == 9 ]] || { usage >&2; exit 2; }
fi
[[ $EUID == 0 && ${container:-} == podman && -f /run/.containerenv && $(ls /sys/class/net) == lo ]] ||
    fail 'Start a fresh Podman guest with --network=none and run this as guest root.'
# shellcheck disable=SC1091
. /etc/os-release
case "$ID:$VERSION_ID:$(dpkg --print-architecture):$(uname -m)" in
    ubuntu:24.04:amd64:x86_64|debian:13:amd64:x86_64) ;;
    *) fail 'Use an amd64 Ubuntu 24.04 or Debian 13 guest.' ;;
esac
if [[ ! -s /pool/Packages ]] || ! awk '$5 == "/pool" && $6 ~ /^ro(,|$)/ {found=1} END {exit !found}' /proc/self/mountinfo; then
    fail 'Mount the local apt pool read-only at /pool with its Packages index.'
fi

if ! $fresh; then
    old_deb=$(realpath -e -- "$1"); old_tar=$(realpath -e -- "$2"); old_commit=$3
    [[ $old_commit =~ ^[0-9a-f]{40}$ ]] || fail 'Supply the full old build commit.'
    shift 3
fi
new_deb=$(realpath -e -- "$1"); new_tar=$(realpath -e -- "$2"); new_commit=$3
rex=$(realpath -e -- "$4"); grid=$(realpath -e -- "$5"); evidence=$(realpath -e -- "$6")
[[ $new_commit =~ ^[0-9a-f]{40}$ ]] || fail 'Supply the full new build commit.'
[[ $rex == /fixtures/* && -x $rex && -f $rex && -x $grid && -f $grid ]] ||
    fail 'Supply an executable Rex server under /fixtures and an executable lab_grid.'
[[ -d $evidence && -w $evidence && -z $(ls -A -- "$evidence") ]] || fail 'Choose an empty, writable evidence directory.'
here=$(dirname -- "$(realpath -e -- "$0")")
[[ -r $here/../crates/gui/src/stage.rs && -x $here/../tools/lab/check-installed-prompts.sh ]] ||
    fail 'Mount the checkout read-only. The lab needs the client font setting and prompt check.'
# shellcheck source=scripts/deb-smoke-policy.sh
source "$here/deb-smoke-policy.sh"

verify_no_server_or_config() {
    local path
    for path in /etc/rex* /etc/xdg/rex* /var/lib/rex* /usr/bin/rex /usr/local/bin/rex \
        /{etc,run,usr/lib}/{systemd/system,systemd/user,dbus-1/services}/rex*; do
        [[ ! -e $path && ! -L $path ]] || fail "Unexpected Rex server, configuration or service at $path."
    done
}

[[ -z $(dpkg-query -W -f='${db:Status-Abbrev}' rex-ox 2>/dev/null || :) &&
   ! -e /usr/bin/rex-gui && ! -e /usr/bin/rex-tui ]] || fail 'Start from a guest without rex-ox.'
for tool in python3 Xvfb convert ffmpeg gcc cargo; do
    if command -v "$tool" >/dev/null; then fail "Start without $tool so the package resolves its own dependencies."; fi
done
verify_no_server_or_config

work=$(mktemp -d /var/tmp/rex-deb.XXXXXX)
trap 'rm -rf -- "$work"' EXIT
chmod 755 "$work"
export HOME="$work/user/home" XDG_CONFIG_HOME="$work/user/config" XDG_DATA_HOME="$work/user/data"
export XDG_STATE_HOME="$work/user/state" XDG_CACHE_HOME="$work/user/cache" XDG_RUNTIME_DIR="$work/user/run"
export FLATPAK_USER_DIR="$XDG_DATA_HOME/flatpak" TMPDIR="$work"
for dir in "$HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"; do
    install -d -m 700 -- "$dir"
    printf '%s\n' 'Keep this user file.' > "$dir/keep"
done
snapshot_user() { tar --sort=name -cf - -C "$work" user | sha256sum; }
snapshot_user > "$work/user.before"
verify_dpkg_policy "$ID" "$evidence"

stage_expected() {
    local stage=$1 deb=$2 archive=$3 name version binary
    name=${archive##*/}
    [[ $name =~ ^rex-ox-([0-9]+\.[0-9]+\.[0-9]+)-linux-x86_64\.tar\.gz$ ]] || fail 'Supply a qualified x86-64 tarball.'
    version=${BASH_REMATCH[1]}
    [[ $(dpkg-deb -f "$deb" Package) == rex-ox && $(dpkg-deb -f "$deb" Architecture) == amd64 &&
       $(dpkg-deb -f "$deb" Version) == "$version-1" ]] || fail "The package does not match $name."
    [[ $(dpkg-deb --ctrl-tarfile "$deb" | tar -tf - | sort) == $'./\n./control\n./md5sums' ]] ||
        fail 'Expected package metadata and checksums only, with no maintainer scripts or conffiles.'
    mkdir "$stage"
    package_paths "$deb" "$stage"
    for binary in rex-gui rex-tui; do
        tar -xOzf "$archive" "${name%.tar.gz}/bin/$binary" > "$stage/$binary"
        [[ -s $stage/$binary ]] || fail "Missing $binary in $name."
    done
    # The image may exclude standalone docs. The complete legal text must survive in copyright.
    {
        tar -xOzf "$archive" "${name%.tar.gz}/share/licenses/rex-ox/LICENSE"
        printf '\n\n'
        tar -xOzf "$archive" "${name%.tar.gz}/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
    } > "$stage/copyright"
    printf '%s\n' "$version" > "$stage/version"
}

verify_install() {
    local stage=$1 commit=$2 label=$3 version package status arch binary actual path owner
    version=$(<"$stage/version")
    IFS=$'\t' read -r package status arch < <(dpkg-query -W -f='${Version}\t${Status}\t${Architecture}\n' rex-ox)
    [[ $package == "$version-1" && $status == 'install ok installed' && $arch == amd64 ]] ||
        fail "Expected rex-ox $version-1 (amd64) to be installed."
    dpkg-query -W -f='${Package} ${Version} ${Architecture}: ${Status}\nDepends: ${Depends}\n' rex-ox
    [[ -z $(dpkg-query -W -f='${Conffiles}' rex-ox) ]] || fail 'Unexpected package configuration files.'
    verify_integrity "$stage" "$evidence/$label-verify.txt" "$ID" "$evidence"
    dpkg-query -L rex-ox > "$evidence/$label-paths.txt"
    sort "$evidence/$label-paths.txt" > "$work/$label-paths"
    comm -23 "$stage/files" "$work/$label-paths" > "$work/$label-unowned"
    [[ ! -s $work/$label-unowned ]] || fail 'The package database omitted a declared file.'
    : > "$evidence/$label-owners.txt"
    while IFS= read -r path; do
        case $path in
            /usr/bin/rex-gui|/usr/bin/rex-tui|/usr/share/doc/rex-ox/*|/usr/share/licenses/rex-ox/LICENSE|\
            /usr/share/applications/io.github.zzwong.RexOx.desktop|/usr/share/metainfo/io.github.zzwong.RexOx.metainfo.xml|\
            /usr/share/icons/hicolor/*/apps/io.github.zzwong.RexOx.png) ;;
            *) fail "Unexpected installed path: $path." ;;
        esac
        owner=$(dpkg-query -S -- "$path")
        [[ $owner == "rex-ox: $path" ]] || fail "The package does not own $path."
        if grep -Fxq "$path" "$stage/excluded"; then
            [[ ! -e $path && ! -L $path ]] || fail "The excluded file was installed: $path."
        else
            [[ -f $path && ! -L $path ]] || fail "Expected an installed file at $path."
            printf '%s\n' "$owner" >> "$evidence/$label-owners.txt"
        fi
    done < "$stage/files"
    for binary in rex-gui rex-tui; do
        grep -Fxq "/usr/bin/$binary" "$stage/files" || fail "The package did not install $binary."
        cmp -- "$stage/$binary" "/usr/bin/$binary" || fail "The installed $binary differs from the tarball."
        actual=$(timeout 15s "/usr/bin/$binary" --version)
        [[ $actual =~ \(([0-9a-f]{7,40})\)$ && $actual == "$binary $version (${BASH_REMATCH[1]})" &&
           $commit == "${BASH_REMATCH[1]}"* ]] ||
            fail "The installed $binary did not report the expected version and commit."
        printf '%s\n' "$actual"
        sha256sum -- "/usr/bin/$binary"
    done
    verify_no_server_or_config
}

verify_absent() {
    require_absent
    verify_no_server_or_config
    snapshot_user > "$work/user.after"
    cmp -- "$work/user.before" "$work/user.after" || fail 'The private user files changed.'
}

stage_expected "$work/new" "$new_deb" "$new_tar"
if $fresh; then
    stages=("$work/new")
else
    stage_expected "$work/old" "$old_deb" "$old_tar"
    stages=("$work/old" "$work/new")
    dpkg --compare-versions "$(<"$work/old/version")" lt "$(<"$work/new/version")" || fail 'Give the older package first.'
    for binary in rex-gui rex-tui; do
        if cmp -s -- "$work/old/$binary" "$work/new/$binary"; then fail "Supply two different builds of $binary."; fi
    done
    sha256sum -- "$old_deb" "$old_tar"
    printf 'Old commit: %s\n' "$old_commit"
fi
printf '%s; %s; dpkg architecture %s; Xvfb (X11), Mesa software Vulkan\n' \
    "$PRETTY_NAME" "$(getconf GNU_LIBC_VERSION)" "$(dpkg --print-architecture)"
sha256sum -- "$new_deb" "$new_tar" "$rex" "$grid" /pool/Packages
printf 'New commit: %s\n' "$new_commit"
removal_paths "${stages[@]}" > "$evidence/remove-paths.txt"

# A trusted, read-only pool prepared from the suite's authenticated repositories.
printf 'deb [trusted=yes] file:/pool ./\n' > "$work/pool.list"
apt=(apt-get -o "Dir::Etc::sourcelist=$work/pool.list" -o Dir::Etc::sourceparts=-)
inventory() { dpkg-query -W -f='${binary:Package}\t${Version}\t${Status}\n' | sort; }
"${apt[@]}" update
inventory > "$evidence/base-packages.txt"
if ! $fresh; then
    "${apt[@]}" install -y --no-install-recommends "$old_deb"
    verify_install "$work/old" "$old_commit" old
fi
"${apt[@]}" install -y --no-install-recommends "$new_deb"
verify_install "$work/new" "$new_commit" new
inventory > "$evidence/app-packages.txt"
if $fresh; then
    printf '%s\n' 'PASS: apt installed the new package directly on the fresh base.'
else
    comm -23 "$work/old/files" "$work/new/files" | verify_absent
    printf '%s\n' 'PASS: apt installed and upgraded the package with its declared dependencies.'
fi

shopt -s nullglob
drivers=(/usr/share/vulkan/icd.d/lvp_icd*.json)
[[ ${#drivers[@]} == 1 ]] || fail 'Expected one Mesa lavapipe driver before smoke tools. Check the package dependencies.'
user=(runuser -u nobody -- env -i PATH=/usr/bin:/bin)
smoke_tools=(python3 xvfb imagemagick libxtst6)
if $fresh; then
    install -d -m 700 -o nobody -g nogroup "$work/early"
    status=0
    (cd "$work/early"; "${user[@]}" "${revision_env[@]}" bash "$here/deb-smoke-tui.sh" "$rex") || status=$?
    mkdir "$evidence/tui-before-tools"
    for path in "$work/early"/{transcript.raw,capture.txt,server.log}; do
        if [[ -f $path ]]; then cp -- "$path" "$evidence/tui-before-tools/"; fi
    done
    [[ $status == 0 ]] || fail 'The TUI prompt failed before smoke tools were installed.'
    cp /var/lib/dpkg/status "$work/app-status"
    snapshot_app_libraries "$evidence/app-packages.txt" > "$work/app-libraries.tsv"
    smoke_tools+=(python3-apt)
    prompt_options+=(--gui-maps)
fi
# Xvfb and screenshots need their own libraries. The fresh row audits what the GUI actually mapped.
if $record; then smoke_tools+=(ffmpeg); fi
"${apt[@]}" install -y --no-install-recommends "${smoke_tools[@]}"
inventory > "$evidence/smoke-packages.txt"
verify_install "$work/new" "$new_commit" prompt
install -d -m 700 -o nobody -g nogroup "$work/lab"
lab=("${user[@]}" TMPDIR="$work/lab" HOME="$work/lab")
lab_id='deb-installed'
status=0
"${lab[@]}" "$here/../tools/lab/check-installed-prompts.sh" "$lab_id" \
    --gui /usr/bin/rex-gui --tui /usr/bin/rex-tui --grid-bin "$grid" --rex "$rex" \
    --version "$(<"$work/new/version")" --commit "$new_commit" --backend x11 \
    --vulkan-driver "${drivers[0]}" "${prompt_options[@]}" || status=$?
lab_dir="$work/lab/rex-lab/$lab_id"
if [[ -d $lab_dir ]]; then
    "${lab[@]}" python3 -I -B "$here/../tools/lab/lab.py" "$lab_id" down || status=1
    "${lab[@]}" python3 -I -B "$here/../tools/lab/lab.py" "$lab_id" check || status=1
    [[ ! -e $lab_dir/rex-run/server.sock ]] || status=1
    # Copy the proof, not the guest's sessions, sockets or configuration.
    mkdir "$evidence/prompts"
    for path in "$lab_dir"/{clients.txt,gui-capture.txt,gui-maps.txt,tui*,logs,shots,recordings}; do
        [[ -e $path ]] || continue
        cp -R -- "$path" "$evidence/prompts/"
    done
fi
[[ $status == 0 ]] || fail 'The installed-client prompt check failed. See the guest log and prompt evidence.'

if $fresh; then
    python3 -I -B "$here/deb-smoke-closure.py" "$work/app-status" "$work/app-libraries.tsv" \
        "$evidence/prompts/gui-maps.txt" "$evidence"
fi
dpkg --remove rex-ox
verify_absent < "$evidence/remove-paths.txt"
dpkg --purge rex-ox
verify_absent < "$evidence/remove-paths.txt"
[[ -z $(dpkg-query -W -f='${db:Status-Abbrev}' rex-ox 2>/dev/null || :) ]] || fail 'The package still has a database entry after purge.'
printf '%s\n' 'PASS: Remove and purge left no package files, server or configuration. Private user files were unchanged.'
