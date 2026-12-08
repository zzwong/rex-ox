#!/bin/sh
# Test that the installer from a v1.0.0 checkout respects newer install locks and receipts.
# Needs curl and flock (util-linux). No GitHub account is needed.
#
#   install-release.sh vX.Y.Z
#
# REX_OX_BIN names another directory for the binaries.
set -eu
releases=https://github.com/zzwong/rex-ox/releases/download
bin=${REX_OX_BIN:-$HOME/.local/bin}
data=${XDG_DATA_HOME:-$HOME/.local/share}
arch=$(uname -m)

fail() { echo "install-release: $*" >&2; exit 1; }
[ "$#" -eq 1 ] || fail 'usage: install-release.sh vX.Y.Z'
tag=$1
bad_tag() { fail 'Choose an exact release tag (vX.Y.Z) that has Linux binaries.'; }
case $tag in *[!v0-9.]*) bad_tag ;; esac
printf '%s\n' "$tag" | LC_ALL=C grep -Exq 'v(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}' || bad_tag
# Take the same lock as the receipt-aware installers before checking for receipts.
command -v flock >/dev/null || fail 'needs flock (util-linux)'
exec 9< "$HOME"
flock -n 9 || fail 'Another install is running for this home directory.'
require_unmanaged() {
    # A first managed setup may have been interrupted before writing receipts.
    store="$bin/.rex-ox-releases-v1"
    if [ -e "$store" ] || [ -L "$store" ]; then
        fail 'these paths are reserved for a managed install; choose separate bin and data roots'
    fi
    for root in "$bin" "$data"; do
        receipt="$root/.rex-ox-install-v1.json"
        if [ -e "$receipt" ] || [ -L "$receipt" ]; then
            fail "found an install receipt at $receipt; choose separate bin and data roots"
        fi
    done
}
require_unmanaged

cannot_open_root() {
    fail "Cannot open the install directory for locking: $1. Give the directory read permission and try again."
}

check_existing_roots() {
    for root in "$bin" "$data"; do
        if [ -d "$root" ] && ! ( : < "$root" ) 2>/dev/null; then
            cannot_open_root "$root"
        fi
    done
}
check_existing_roots

case $arch in
    x86_64) manifest=SHA256SUMS ;;
    aarch64) manifest=SHA256SUMS-aarch64 ;;
    *) fail "unsupported architecture: $arch" ;;
esac
command -v curl >/dev/null || fail 'needs curl'

tmp=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-release.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
asset=rex-ox-${tag#v}-linux-$arch.tar.gz
for name in "$manifest" "$asset"; do
    # Ignore curl's config file: this installer only reads public assets.
    curl --disable --fail --silent --show-error --location --proto =https --proto-redir =https \
        --output "$tmp/$name" -- "$releases/$tag/$name" 2>/dev/null ||
        fail "Could not download $name for $tag. Check your connection or choose a public release with Linux binaries for $arch."
done
(cd "$tmp" && sha256sum -- "$asset" | cmp -s "$manifest" -) ||
    fail "$manifest does not match $asset"
tar -C "$tmp" --no-same-owner -xzf "$tmp/$asset"
stage=$tmp/${asset%.tar.gz}

# A binary linked against a newer glibc than this system has fails here,
# before anything installed is replaced.
version=$("$stage/bin/rex-gui" --version) ||
    fail "rex-gui from $asset does not start here; the release notes state the glibc it needs"

app=io.github.zzwong.RexOx
hicolor=icons/hicolor
legacy_icon="$hicolor/scalable/apps/$app.svg"
# Pin the v0.1.7 SVG and the shipped logo PNGs so cleanup also works
# when this script is run outside a checkout or installs an SVG-only archive.
shipped_icon_sha256() {
    case $1 in
        "$legacy_icon") printf '%s\n' f2fd368807931aa7e9e85b8b4a54a1e5f6bf81d859be1ed7d779f086f3389b4e ;;
        "$hicolor/16x16/apps/$app.png") printf '%s\n' 86fa24b8c4ae0ead451d9febd8f6382730b090a5d6c03cd936c7103f20b96477 ;;
        "$hicolor/24x24/apps/$app.png") printf '%s\n' 0afcd6ffe5753587296fe43a012f7af71852cb046dd7064735e2d5c9e7afd5c9 ;;
        "$hicolor/32x32/apps/$app.png") printf '%s\n' 4475be9ff34b7b6e49e7777581374b4e630eabed7178751661833e2aaa37ad09 ;;
        "$hicolor/48x48/apps/$app.png") printf '%s\n' e28fd1e364fbd790b69171cd5293479f04316c3f279043df0fa23e8af9db437b ;;
        "$hicolor/64x64/apps/$app.png") printf '%s\n' aa8589c6f26b419482abf060dbc1697064d58d06d9527d52783e7a5328e1d9c4 ;;
        "$hicolor/128x128/apps/$app.png") printf '%s\n' 57a01c49c1070f83b9e6c8dd0005ed86559ce8cbf694ef927c970874dda6dcdb ;;
        "$hicolor/256x256/apps/$app.png") printf '%s\n' 28ed81fb2323c04a157afc2a7d14b2045e5093e23692ac7c5c3353fbbadf01b3 ;;
        "$hicolor/512x512/apps/$app.png") printf '%s\n' 8eb021164638eaaad7360940ce269b9a3a37e6e064bcaf8dd6fe3f0273ee6219 ;;
        *) return 1 ;;
    esac
}
png_icons=
for size in 16 24 32 48 64 128 256 512; do
    png_icons="$png_icons $hicolor/${size}x${size}/apps/$app.png"
done
# Explicit version installs still need to accept older, SVG-only releases.
if [ -f "$stage/share/$legacy_icon" ] && [ ! -e "$stage/share/$hicolor/16x16/apps/$app.png" ]; then
    icons=$legacy_icon
    obsolete_icons=$png_icons
else
    icons=$png_icons
    obsolete_icons=$legacy_icon
fi
for icon in $icons; do
    [ -f "$stage/share/$icon" ] && [ -s "$stage/share/$icon" ] ||
        fail "missing or empty icon in $asset: $icon"
    [ ! -d "$data/$icon" ] || fail "icon destination is a directory: $data/$icon"
done
legal_docs='doc/rex-ox/THIRD-PARTY-NOTICES.txt licenses/rex-ox/LICENSE'
for doc in $legal_docs; do
    [ -e "$stage/share/$doc" ] || continue  # Older archives may omit these files.
    [ -f "$stage/share/$doc" ] && [ -s "$stage/share/$doc" ] ||
        fail "empty or invalid licence file in $asset: $doc"
    [ ! -d "$data/$doc" ] || fail "licence destination is a directory: $data/$doc"
done

# Permissions may have changed during the download. Check both roots again
# before creating either missing directory.
check_existing_roots

make_install_root() {
    if [ -d "$1" ]; then
        return
    fi
    # Use the same ancestor creation as the file installs below. Unlike
    # install -d or mkdir -m, it doesn't chmod away inherited restrictions.
    # -D creates the ancestors before refusing to copy the scratch directory.
    install -DT -- "$tmp" "$1/${tmp##*/}" 2>/dev/null || [ -d "$1" ] ||
        fail "Cannot create the install directory: $1"
}
make_install_root "$bin"
make_install_root "$data"

# Use the same directory inodes as the signed installer.
{ command exec 8< "$bin"; } 2>/dev/null || cannot_open_root "$bin"
{ command exec 7< "$data"; } 2>/dev/null || cannot_open_root "$data"
if ! [ "$bin" -ef "$HOME" ]; then
    flock -n 8 || fail 'Another install is using the bin directory.'
fi
if ! [ "$data" -ef "$HOME" ] && ! [ "$data" -ef "$bin" ]; then
    flock -n 7 || fail 'Another install is using the data directory.'
fi
require_unmanaged

install -Dm755 "$stage/bin/rex-gui" "$bin/rex-gui"
install -Dm755 "$stage/bin/rex-tui" "$bin/rex-tui"
for icon in $icons; do
    install -DTm644 -- "$stage/share/$icon" "$data/$icon"
done
for doc in $legal_docs; do
    [ ! -f "$stage/share/$doc" ] || install -DTm644 -- "$stage/share/$doc" "$data/$doc"
done
entry="$data/applications/$app.desktop"
# The entry runs rex-gui by name, which may not be on PATH for the desktop
# session; point it at the installed binary instead, quoted as desktop
# entries quote a path with spaces.
exec_line=$(printf 'Exec="%s"' "$(printf '%s' "$bin/rex-gui" | sed 's/[\\"`$]/\\&/g')")
mkdir -p "$data/applications"
awk -v line="$exec_line" '/^Exec=/ { print line; next } { print }' \
    "$stage/share/applications/$app.desktop" > "$entry.tmp"
mv "$entry.tmp" "$entry"
kept_icons=no
for icon in $obsolete_icons; do
    path="$data/$icon"
    [ -e "$path" ] || [ -L "$path" ] || continue
    if [ ! -L "$path" ] && [ -f "$path" ] &&
        expected=$(shipped_icon_sha256 "$icon") && checksum=$(sha256sum 2>/dev/null < "$path") &&
        [ "${checksum%% *}" = "$expected" ]; then
        rm -f -- "$path"
    else
        kept_icons=yes
    fi
done
[ "$kept_icons" = no ] || printf 'note: kept custom icons in %s\n' "$data/$hicolor"

command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -qtf "$data/icons/hicolor" || true
echo "installed $version and rex-tui in $bin"

# A copy from an earlier `cargo install` or install-local.sh would keep
# winning in a shell while the launcher runs the new one.
for name in rex-gui rex-tui; do
    found=$(command -v "$name" || true)
    case $found in
        "$bin/$name") ;;
        '') echo "note: $bin is not on PATH" ;;
        *) echo "note: $found comes first on PATH; remove it to run the release from a shell" ;;
    esac
done
