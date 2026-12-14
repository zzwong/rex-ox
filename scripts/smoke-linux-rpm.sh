#!/usr/bin/env bash
# Run in a fresh Fedora container. Only installed smoke runs the prompt lab and removes the RPM.
set -euo pipefail
usage() {
    echo 'Usage: smoke-linux-rpm.sh [--installed-smoke REX GRID] ARCHIVE VERSION COMMIT RPM' >&2
    echo 'For installed smoke, use a fresh native Fedora 44 container with the checkout, a dedicated Rex fixture and lab_grid readable by nobody.' >&2
    exit 2
}
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

installed_smoke=false
if [[ ${1:-} == --installed-smoke ]]; then
    [[ $# == 7 ]] || usage
    installed_smoke=true
    rex=$2
    grid=$3
    shift 3
fi
[[ $# == 4 ]] || usage
archive=$1
version=$2
commit=$3
rpm=$4
arch=$(uname -m)
case $arch in
    x86_64) ldconfig_abi=libc6,x86-64 ;;
    aarch64) ldconfig_abi=libc6,AArch64 ;;
    *) fail 'Use a native x86-64 or AArch64 guest.' ;;
esac
name="rex-ox-$version-linux-$arch"
nevra="rex-ox-$version-1.$arch"
[[ ${archive##*/} == "$name.tar.gz" && ${rpm##*/} == "$nevra.rpm" ]] ||
    fail "Expected $name.tar.gz and $nevra.rpm."
check_payload_absent() {
    local path status=0
    while IFS= read -r path; do
        if [[ -e $path || -L $path ]]; then
            printf 'FAIL: Unexpected RPM payload path: %s\n' "$path" >&2
            status=1
        fi
    done <<< "$payload"
    return "$status"
}

lab_as_user() (
    cd -- "$root/lab" || exit
    runuser -u nobody -- env -i PATH=/usr/bin:/bin LANG=C.UTF-8 \
        HOME="$root/lab" TMPDIR="$root/lab" "$@"
)

cleanup_installed() {
    local status=$? remaining
    # The prompt check reaps its own children. Down checks for leftovers and removes sockets.
    if [[ -d $root/lab/rex-lab/$lab_name ]]; then
        lab_as_user python3 -I -B "$lab_tools/lab.py" "$lab_name" down || status=1
        lab_as_user python3 -I -B "$lab_tools/lab.py" "$lab_name" check || status=1
    fi
    if $install_attempted; then
        dnf -y --setopt=cachedir="$root/dnf-cache" --setopt=logdir="$root" \
            remove --noautoremove rex-ox || status=1
        if ! remaining=$(rpm -qa --qf '%{NAME}\n' rex-ox); then
            printf 'FAIL: Could not check the RPM database after removal.\n' >&2
            status=1
        elif [[ -n $remaining ]]; then
            printf 'FAIL: rex-ox is still in the RPM database.\n' >&2
            status=1
        fi
        check_payload_absent || status=1
    fi
    rm -rf -- "$root" || status=1
    if [[ $status == 0 ]]; then
        echo 'PASS: Both installed clients returned to a prompt. Removal left no RPM entry or payload files.'
    fi
    exit "$status"
}

if $installed_smoke; then
    [[ $EUID == 0 && ( -f /.dockerenv || -f /run/.containerenv ) ]] ||
        fail 'Run installed smoke as root in a fresh Fedora container.'
    # shellcheck disable=SC1091
    . /etc/os-release
    [[ ${ID:-}:${VERSION_ID:-} == fedora:44 && $(rpm --eval '%{_arch}') == "$arch" ]] ||
        fail 'Use a native Fedora 44 container.'
    installed=$(rpm -qa --qf '%{NAME}\n' rex rex-server rex-ox rex-linux rex-gui rex-tui) ||
        fail 'Could not inspect the guest RPM database.'
    [[ -z $installed ]] || fail 'Start with no Rex server or clients installed.'
    for bin in rex rex-server rex-linux rex-gui rex-tui; do
        if command -v "$bin" >/dev/null; then
            fail "Start without $bin on PATH."
        fi
        for path in /usr/bin/"$bin" /usr/local/bin/"$bin" /root/.local/bin/"$bin"; do
            [[ ! -e $path && ! -L $path ]] || fail "Unexpected Rex executable: $path"
        done
    done
    rex=$(realpath -e -- "$rex") && grid=$(realpath -e -- "$grid") &&
        [[ -f $rex && -x $rex && -f $grid && -x $grid ]] ||
        fail 'Supply a dedicated executable Rex fixture and an executable lab_grid.'
    here=$(realpath -e -- "$0")
    lab_tools=${here%/*}/../tools/lab
    [[ -x $lab_tools/check-installed-prompts.sh && -r $lab_tools/lab.py ]] ||
        fail 'Mount the checkout so installed smoke can run tools/lab/check-installed-prompts.sh.'
    [[ $(rpm -qp --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' "$rpm") == "$nevra" ]] ||
        fail "Expected an RPM for $nevra."
    # Keep the paths from the input RPM so removal can be checked even after a failed install.
    payload=$(rpm -qp --qf '[%{FILEMODES:perms}\t%{FILENAMES}\n]' "$rpm" |
        awk -F '\t' '$1 !~ /^d/ && $1 != "" {print substr($0, index($0, "\t")+1)}') ||
        fail 'Could not read the RPM payload.'
    [[ -n $payload ]] || fail 'The RPM has no non-directory payload.'
    check_payload_absent || exit 1
    root=$(mktemp -d /var/tmp/rex-ox-rpm-smoke.XXXXXX)
    lab_name='rpm-installed'
    install_attempted=false
    trap cleanup_installed EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
else
    root=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-rpm-smoke.XXXXXX")
    trap 'rm -rf -- "$root"' EXIT
fi
install_packages() {
    # The Fedora container defaults to nodocs; install the README to check it too.
    dnf -y --setopt=install_weak_deps=False --setopt=tsflags= \
        --setopt=cachedir="$root/dnf-cache" --setopt=logdir="$root" install "$@"
}
install_attempted=true
install_packages "$rpm"
[[ $(rpm -q rex-ox) == "$nevra" ]]
for bin in rex-gui rex-tui; do
    actual=$("/usr/bin/$bin" --version)
    expected="$bin $version ($commit)"
    report=$actual
    if [[ $bin == rex-gui ]]; then
        report=${report% quiet-restore-v1}
        report=${report% workspace-restore-v1}
    fi
    [[ $report =~ ^"$expected libghostty-vt "[0-9][-+.0-9A-Za-z]*$ ]] || { printf 'Expected %s, got %s\n' "$expected" "$actual" >&2; exit 1; }
    printf '%s\n' "$actual"
done
# Check runtime-loaded libraries before installing test utilities that might bring them in.
ldconfig -p > "$root/ldconfig"
for lib in libEGL.so.1 libvulkan.so.1 libwayland-client.so.0 libwayland-egl.so.1 \
           libX11-xcb.so.1 libXcursor.so.1 libXi.so.6 libfontconfig.so.1; do
    awk -v lib="$lib" -v abi="$ldconfig_abi" '
        $1 == lib && ($2 == "(" abi ")" || $2 == "(" abi ",") && $NF ~ /^\/(usr\/)?lib64\// { found=1 }
        END { exit !found }
    ' "$root/ldconfig" || {
        printf 'Missing runtime library %s for %s\n' "$lib" "$arch" >&2
        exit 1
    }
done
rpm -q dejavu-sans-fonts dejavu-sans-mono-fonts hicolor-icon-theme mesa-libEGL mesa-vulkan-drivers openssh-clients xdg-utils
if $installed_smoke; then
    shopt -s nullglob
    icd_dir=/usr/share/vulkan/icd.d
    drivers=("$icd_dir"/lvp_icd*.json)
    [[ ${#drivers[@]} == 1 && -r ${drivers[0]} ]] ||
        fail 'Expected one Mesa lavapipe driver before smoke tools.'
    driver=${drivers[0]}
fi

install_packages appstream desktop-file-utils diffutils python3 tar
tar -xzf "$archive" -C "$root"
for bin in rex-gui rex-tui; do
    cmp "$root/$name/bin/$bin" "/usr/bin/$bin"
done
app=io.github.zzwong.RexOx
desktop="/usr/share/applications/$app.desktop"
metainfo="/usr/share/metainfo/$app.metainfo.xml"
desktop-file-validate "$desktop"
appstreamcli validate --strict --no-net "$metainfo"
python3 -I -B - "$desktop" "$metainfo" "$app" <<'PY'
from configparser import ConfigParser
import sys
from xml.etree import ElementTree

desktop, metainfo, app = sys.argv[1:]
entry = ConfigParser(interpolation=None)
entry.read(desktop, encoding="utf-8")
assert entry["Desktop Entry"]["Name"] == "Rex Ox", "Unexpected desktop entry name"

component = ElementTree.parse(metainfo).getroot()
assert component.tag == "component", "Missing AppStream component"
assert component.findtext("name") == "Rex Ox", "Unexpected AppStream component name"
assert component.findtext("id") == app, "Unexpected AppStream component ID"
assert component.findtext("launchable[@type='desktop-id']") == f"{app}.desktop", "Unexpected AppStream launchable"
PY
for size in 16 24 32 48 64 128 256 512; do
    icon="/usr/share/icons/hicolor/${size}x${size}/apps/$app.png"
    [[ -s $icon ]] || { printf 'Missing or empty icon: %s\n' "$icon" >&2; exit 1; }
    cmp "$root/$name${icon#/usr}" "$icon"
done
test -s /usr/share/doc/rex-ox/README.md
# Test RPM's document filtering without replacing the running installation.
mkdir "$root/nodocs"
rpm --root "$root/nodocs" -i --nodeps --noscripts --notriggers --excludedocs "$rpm"
test ! -e "$root/nodocs/usr/share/doc/rex-ox/README.md"
test ! -e "$root/nodocs/usr/share/doc/rex-ox/CHANGELOG.md"
rpm -qp --licensefiles "$rpm" > "$root/license-files"
rpm -qp --qf 'License: %{LICENSE}\n' "$rpm"
for legal in /usr/share/licenses/rex-ox/LICENSE /usr/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt; do
    grep -Fx "$legal" "$root/license-files"
    test -s "$legal"
    cmp "$root/$name${legal#/usr}" "$legal"
    cmp "$legal" "$root/nodocs$legal"
done
echo "Installed $nevra; both binaries match the release archive."

if $installed_smoke; then
    smoke_tools=(python3 xorg-x11-server-Xvfb ImageMagick libXtst)
    if ! command -v runuser >/dev/null; then smoke_tools+=(util-linux); fi
    install_packages "${smoke_tools[@]}"
    chmod 711 "$root"
    install -d -m 700 -o nobody -- "$root/lab"
    lab_as_user "$lab_tools/check-installed-prompts.sh" "$lab_name" \
        --gui /usr/bin/rex-gui --tui /usr/bin/rex-tui --grid-bin "$grid" --rex "$rex" \
        --version "$version" --commit "$commit" --backend x11 --vulkan-driver "$driver"
fi
