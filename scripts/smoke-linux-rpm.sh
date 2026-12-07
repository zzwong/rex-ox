#!/usr/bin/env bash
# Run in a fresh Fedora container; exercise only package installation and metadata.
set -euo pipefail
[[ $# == 4 ]] || { echo 'usage: smoke-linux-rpm.sh ARCHIVE VERSION COMMIT RPM' >&2; exit 2; }
archive=$1
version=$2
commit=$3
rpm=$4
name="rex-ox-$version-linux-x86_64"
nevra="rex-ox-$version-1.x86_64"
[[ ${archive##*/} == "$name.tar.gz" && ${rpm##*/} == "$nevra.rpm" ]]
root=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-rpm-smoke.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
install_packages() {
    # The Fedora container defaults to nodocs; install the README to check it too.
    dnf -y --setopt=install_weak_deps=False --setopt=tsflags= \
        --setopt=cachedir="$root/dnf-cache" --setopt=logdir="$root" install "$@"
}
install_packages "$rpm"
[[ $(rpm -q rex-ox) == "$nevra" ]]
for bin in rex-gui rex-tui; do
    actual=$("/usr/bin/$bin" --version)
    expected="$bin $version ($commit)"
    [[ $actual == "$expected" ]] || { printf 'Expected %s, got %s\n' "$expected" "$actual" >&2; exit 1; }
    printf '%s\n' "$actual"
done
# Check runtime-loaded libraries before installing test utilities that might bring them in.
ldconfig -p > "$root/ldconfig"
for lib in libEGL.so.1 libvulkan.so.1 libwayland-client.so.0 libwayland-egl.so.1 \
           libX11-xcb.so.1 libXcursor.so.1 libXi.so.6 libfontconfig.so.1; do
    awk -v lib="$lib" '$1 == lib && $2 ~ /^\(libc6,x86-64/ { found=1 } END { exit !found }' "$root/ldconfig" || {
        printf 'Missing runtime library %s\n' "$lib" >&2
        exit 1
    }
done
rpm -q dejavu-sans-fonts dejavu-sans-mono-fonts hicolor-icon-theme mesa-libEGL mesa-vulkan-drivers openssh-clients xdg-utils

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
