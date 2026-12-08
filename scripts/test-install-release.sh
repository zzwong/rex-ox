#!/bin/sh
# Exercise anonymous release downloads with a local stand-in for curl.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
installer=${INSTALL_RELEASE_SCRIPT-"$here/scripts/fixtures/install-checksum-release.sh"}
if [ ! -f "$installer" ] || [ ! -r "$installer" ]; then
    printf 'Cannot read the installer under test: %s\n' "$installer" >&2
    exit 2
fi
scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-install-test.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
mkdir -p "$scratch/tools" "$scratch/legacy" "$scratch/x86-only" "$scratch/dual" "$scratch/home"
export HOME="$scratch/home"
export TMPDIR="$scratch"

sh "$here/scripts/install-release.sh" --help | grep -F 'Usage: sh install-release.sh'
if sh "$here/scripts/install-release.sh" v1.0.0 > "$scratch/refusal" 2>&1; then
    echo 'FAIL: signed installer did not refuse the source-only release' >&2
    exit 1
fi
grep -Fq 'v1.0.0 is source only' "$scratch/refusal"
[ ! -e "$HOME/.local" ]

cat > "$scratch/tools/uname" <<'EOF'
#!/bin/sh
[ "$*" = -m ] || exit 2
printf '%s\n' "$FIXTURE_ARCH"
EOF
cat > "$scratch/tools/gh" <<'EOF'
#!/bin/sh
printf '%s\n' 'unexpected credentialed download: gh' >&2
exit 99
EOF
cat > "$scratch/tools/curl" <<'EOF'
#!/bin/sh
set -eu
[ -z "${FIXTURE_CURL_CALLED:-}" ] || touch "$FIXTURE_CURL_CALLED"
if [ "${FIXTURE_CHECK_INSTALL_LOCK:-}" = yes ]; then
    lock_status=0
    flock -n -E 75 "$HOME" true || lock_status=$?
    [ "$lock_status" -eq 75 ]
fi
[ "$1 $2 $3 $4 $5 $6 $7 $8 $9" = '--disable --fail --silent --show-error --location --proto =https --proto-redir =https' ]
shift 9
[ "$1" = --output ] && [ "$3" = -- ] && [ "$#" -eq 4 ]
name=${4##*/}
[ "$4" = "https://github.com/zzwong/rex-ox/releases/download/v1.2.3/$name" ]
case $name in
    "rex-ox-1.2.3-linux-$FIXTURE_ARCH.tar.gz"|"$FIXTURE_MANIFEST") ;;
    *) exit 2 ;;
esac
cp -- "$FIXTURE_RELEASE/$name" "$2"
EOF
chmod +x "$scratch/tools/uname" "$scratch/tools/gh" "$scratch/tools/curl"
PATH="$scratch/tools:$PATH"
export PATH

app=io.github.zzwong.RexOx
legacy_icon="icons/hicolor/scalable/apps/$app.svg"
# Use the exact v0.1.7 SVG even in checkouts without release tags.
legacy_svg="$here/scripts/fixtures/legacy-rex-ox.svg"
make_package() (
    cd "$scratch/dual"
    name="rex-ox-1.2.3-linux-$1"
    mkdir -p "$name/bin" "$name/share/applications"
    for bin in rex-gui rex-tui; do
        printf '#!/bin/sh\nprintf "%%s\\n" "%s %s"\n' "$bin" "$1" > "$name/bin/$bin"
        chmod +x "$name/bin/$bin"
    done
    cp "$here/packaging/linux/$app.desktop" "$name/share/applications/"
    case $3 in
        svg)
            sed -i 's/^Name=.*/Name=Rex/' "$name/share/applications/$app.desktop"
            install -Dm644 "$legacy_svg" "$name/share/$legacy_icon"
            ;;
        png)
            for size in 16 24 32 48 64 128 256 512; do
                icon="icons/hicolor/${size}x${size}/apps/$app.png"
                install -Dm644 "$here/packaging/linux/$icon" "$name/share/$icon"
            done
            install -Dm644 "$here/LICENSE" "$name/share/licenses/rex-ox/LICENSE"
            install -d "$name/share/doc/rex-ox"
            printf 'Notice fixture for %s\n\nKeep this attribution and the complete terms.\n' "$1" \
                > "$name/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
            cp "$name/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt" "notices-$1.txt"
            ;;
    esac
    tar -czf "$name.tar.gz" "$name"
    sha256sum -- "$name.tar.gz" > "$2"
    rm -r -- "$name"
)
make_package x86_64 SHA256SUMS svg
cp "$scratch/dual/SHA256SUMS" "$scratch/dual/rex-ox-1.2.3-linux-x86_64.tar.gz" "$scratch/legacy/"
icon_format=png
make_package x86_64 SHA256SUMS png
make_package aarch64 SHA256SUMS-aarch64 "$icon_format"
cp "$scratch/dual/SHA256SUMS" "$scratch/dual/rex-ox-1.2.3-linux-x86_64.tar.gz" "$scratch/x86-only/"
(
    cd "$scratch/x86-only"
    printf 'fixture RPM\n' > rex-ox-1.2.3-1.x86_64.rpm
    sha256sum -- rex-ox-1.2.3-1.x86_64.rpm > rex-ox-1.2.3-1.x86_64.rpm.sha256
    cp rex-ox-1.2.3-1.x86_64.rpm* "$scratch/dual/"
)

run_install() {
    FIXTURE_RELEASE="$scratch/$1" FIXTURE_ARCH="$2" FIXTURE_MANIFEST="$3" \
        sh "$installer" v1.2.3
}
assert_installed() {
    [ "$("$REX_OX_BIN/rex-gui" --version)" = "rex-gui $1" ]
    [ "$("$REX_OX_BIN/rex-tui" --version)" = "rex-tui $1" ]
    grep -Fxq "Exec=\"$REX_OX_BIN/rex-gui\"" "$XDG_DATA_HOME/applications/$app.desktop"
    if [ "${2:-$icon_format}" = svg ]; then
        cmp "$legacy_svg" "$XDG_DATA_HOME/$legacy_icon"
        for size in 16 24 32 48 64 128 256 512; do
            icon="icons/hicolor/${size}x${size}/apps/$app.png"
            [ "${3:-}" = "$icon" ] || [ ! -e "$XDG_DATA_HOME/$icon" ]
        done
    else
        for size in 16 24 32 48 64 128 256 512; do
            icon="icons/hicolor/${size}x${size}/apps/$app.png"
            cmp "$here/packaging/linux/$icon" "$XDG_DATA_HOME/$icon"
        done
        [ "${3:-}" = "$legacy_icon" ] || [ ! -e "$XDG_DATA_HOME/$legacy_icon" ]
        cmp "$here/LICENSE" "$XDG_DATA_HOME/licenses/rex-ox/LICENSE"
        cmp "$scratch/dual/notices-$1.txt" "$XDG_DATA_HOME/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
    fi
}
assert_launcher() (
    expected_name=$1
    set -- "$XDG_DATA_HOME/applications/"*.desktop
    [ "$#" -eq 1 ]
    [ "$1" = "$XDG_DATA_HOME/applications/$app.desktop" ]
    [ "$(grep '^Name=' "$1")" = "Name=$expected_name" ]
    grep -Fxq "StartupWMClass=$app" "$1"
    grep -Fxq "Icon=$app" "$1"
)
set_install_paths() {
    export REX_OX_BIN="$scratch/installed-$1/bin" XDG_DATA_HOME="$scratch/installed-$1/data"
}
assert_preserved() {
    cmp "$1" "$XDG_DATA_HOME/$2"
    [ "$(grep '^note: kept custom icons' "$scratch/install.out")" = \
        "note: kept custom icons in $XDG_DATA_HOME/icons/hicolor" ]
}
install_fresh() {
    set_install_paths "$1-$2"
    run_install "$1" "$2" "$3"
    assert_installed "$2" "${4:-$icon_format}"
}
install_fresh legacy x86_64 SHA256SUMS svg
assert_launcher Rex
echo 'ok: legacy x86-64 tarball-only release'
if [ "$icon_format" = png ]; then
    run_install x86-only x86_64 SHA256SUMS
    assert_installed x86_64
    assert_launcher 'Rex Ox'
    echo 'ok: PNG release replaces the legacy SVG and renames the same launcher to Rex Ox on upgrade'
    run_install legacy x86_64 SHA256SUMS
    assert_installed x86_64 svg
    assert_launcher Rex
    echo 'ok: legacy SVG release removes all eight PNGs on downgrade'

    set_install_paths custom-svg
    printf '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>\n' > "$scratch/custom.svg"
    install -Dm644 "$scratch/custom.svg" "$XDG_DATA_HOME/$legacy_icon"
    run_install x86-only x86_64 SHA256SUMS > "$scratch/install.out" 2>&1
    assert_installed x86_64 png "$legacy_icon"
    assert_preserved "$scratch/custom.svg" "$legacy_icon"
    echo 'ok: first PNG install keeps a custom SVG'

    set_install_paths custom-png
    png_icon="icons/hicolor/16x16/apps/$app.png"
    printf '%s\n' 'iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR4nGNQWjWTJMQwqmFUw/DVAABUDmUQgWDxJgAAAABJRU5ErkJggg==' |
        base64 -d > "$scratch/custom.png"
    install -Dm644 "$scratch/custom.png" "$XDG_DATA_HOME/$png_icon"
    run_install legacy x86_64 SHA256SUMS > "$scratch/install.out" 2>&1
    assert_installed x86_64 svg "$png_icon"
    assert_preserved "$scratch/custom.png" "$png_icon"
    echo 'ok: first SVG install keeps a custom PNG'

    cp "$legacy_svg" "$scratch/modified.svg"
    printf '<!-- customized -->\n' >> "$scratch/modified.svg"
    cp "$scratch/modified.svg" "$XDG_DATA_HOME/$legacy_icon"
    run_install x86-only x86_64 SHA256SUMS > "$scratch/install.out" 2>&1
    assert_installed x86_64 png "$legacy_icon"
    assert_preserved "$scratch/modified.svg" "$legacy_icon"
    echo 'ok: PNG release keeps a modified shipped SVG on upgrade'

    printf 'customized\n' >> "$XDG_DATA_HOME/$png_icon"
    cp "$XDG_DATA_HOME/$png_icon" "$scratch/modified.png"
    run_install legacy x86_64 SHA256SUMS > "$scratch/install.out" 2>&1
    assert_installed x86_64 svg "$png_icon"
    assert_preserved "$scratch/modified.png" "$png_icon"
    echo 'ok: legacy SVG release removes unmodified PNGs but keeps a modified shipped PNG on downgrade'

    set_install_paths symlink-svg
    cp "$legacy_svg" "$scratch/linked.svg"
    mkdir -p "$XDG_DATA_HOME/${legacy_icon%/*}"
    ln -s "$scratch/linked.svg" "$XDG_DATA_HOME/$legacy_icon"
    run_install x86-only x86_64 SHA256SUMS > "$scratch/install.out" 2>&1
    assert_installed x86_64 png "$legacy_icon"
    [ "$(readlink "$XDG_DATA_HOME/$legacy_icon")" = "$scratch/linked.svg" ]
    assert_preserved "$legacy_svg" "$legacy_icon"
    echo 'ok: PNG release keeps a symlink to an unmodified legacy SVG'

    for release in dual legacy; do
        set_install_paths "blocked-$release"
        case $release in
            dual)
                run_install legacy x86_64 SHA256SUMS
                arch=aarch64 manifest=SHA256SUMS-aarch64
                prior_arch=x86_64 prior_format=svg
                blocked_rel="icons/hicolor/512x512/apps/$app.png"
                ;;
            legacy)
                run_install dual aarch64 SHA256SUMS-aarch64
                arch=x86_64 manifest=SHA256SUMS
                prior_arch=aarch64 prior_format=png
                blocked_rel=$legacy_icon
                ;;
        esac
        prior_entry="$XDG_DATA_HOME/applications/$app.desktop"
        printf '# prior installation\n' >> "$prior_entry"
        cp "$prior_entry" "$scratch/prior.desktop"
        blocked_icon="$XDG_DATA_HOME/$blocked_rel"
        mkdir -p "$blocked_icon"
        if run_install "$release" "$arch" "$manifest" > "$scratch/install.out" 2>&1; then
            echo "FAIL: install-release accepted a directory at $blocked_icon" >&2
            exit 1
        fi
        grep -Fq "$blocked_icon" "$scratch/install.out"
        [ -d "$blocked_icon" ]
        [ ! -e "$blocked_icon/${blocked_rel##*/}" ]
        assert_installed "$prior_arch" "$prior_format" "$blocked_rel"
        cmp "$scratch/prior.desktop" "$prior_entry"
        echo "ok: install-release rejects a directory at the ${blocked_rel##*/} destination without changing the prior install"
    done
fi
install_fresh x86-only x86_64 SHA256SUMS
echo 'ok: x86-64-only release with an RPM'
install_fresh dual x86_64 SHA256SUMS
echo 'ok: x86-64 from a dual-target release'

set_install_paths exact-tag
for tag in '' latest v01.2.3 v1.2.3/other; do
    if FIXTURE_CURL_CALLED="$scratch/curl-called" sh "$installer" "$tag" > "$scratch/install.out" 2>&1; then
        exit 1
    fi
    grep -Fq 'Choose an exact release tag' "$scratch/install.out"
    [ ! -e "$scratch/curl-called" ]
done
echo 'ok: requires an exact numeric release tag before downloading'

set_install_paths competing-install
(
    exec 8< "$HOME"
    flock -n 8
    if FIXTURE_CURL_CALLED="$scratch/curl-called" run_install dual x86_64 SHA256SUMS > "$scratch/install.out" 2>&1; then
        echo 'FAIL: checksum installer proceeded while another installer held the lock' >&2
        exit 1
    fi
    grep -Fq 'Another install is running' "$scratch/install.out"
    [ ! -e "$scratch/curl-called" ]
    [ ! -e "$REX_OX_BIN" ]
    [ ! -e "$XDG_DATA_HOME" ]
)
FIXTURE_CHECK_INSTALL_LOCK=yes run_install dual x86_64 SHA256SUMS
assert_installed x86_64
echo 'ok: checksum installer takes the shared lock before download'

for root in bin data; do
    set_install_paths "receipt-$root"
    case $root in
        bin) directory=$REX_OX_BIN ;;
        data) directory=$XDG_DATA_HOME ;;
    esac
    mkdir -p "$directory"
    receipt="$directory/.rex-ox-install-v1.json"
    case $root in
        bin) printf 'receipt fixture\n' > "$receipt" ;;
        data) ln -s "$scratch/absent-receipt" "$receipt" ;;
    esac
    if FIXTURE_CURL_CALLED="$scratch/curl-called" run_install dual x86_64 SHA256SUMS > "$scratch/install.out" 2>&1; then
        exit 1
    fi
    grep -Fq "found an install receipt at $receipt" "$scratch/install.out"
    [ ! -e "$scratch/curl-called" ]
    [ ! -e "$REX_OX_BIN/rex-gui" ]
    [ ! -d "$XDG_DATA_HOME/applications" ]
    echo "ok: checksum installer leaves receipt-managed $root roots alone"
done

set_install_paths dual-x86_64
if run_install x86-only aarch64 SHA256SUMS-aarch64; then exit 1; fi
assert_installed x86_64
echo 'ok: x86-64-only release fails on AArch64 without replacing installed files'
install_fresh dual aarch64 SHA256SUMS-aarch64
echo 'ok: AArch64 from a dual-target release'
if run_install legacy aarch64 SHA256SUMS-aarch64; then exit 1; fi
assert_installed aarch64
echo 'ok: old release has no AArch64 install'
cp "$scratch/dual/SHA256SUMS" "$scratch/dual/SHA256SUMS-aarch64"
if run_install dual aarch64 SHA256SUMS-aarch64; then exit 1; fi
assert_installed aarch64
echo 'ok: wrong-architecture checksum rejected before install'
(cd "$scratch/dual" && sha256sum -- rex-ox-1.2.3-linux-aarch64.tar.gz > SHA256SUMS-aarch64)
printf 'corrupt\n' >> "$scratch/dual/rex-ox-1.2.3-linux-aarch64.tar.gz"
if run_install dual aarch64 SHA256SUMS-aarch64; then exit 1; fi
assert_installed aarch64
echo 'ok: corrupt archive rejected before install'
(
    cd "$scratch/x86-only"
    name=rex-ox-1.2.3-linux-x86_64
    tar -xzf "$name.tar.gz"
    icon="icons/hicolor/512x512/apps/$app.png"
    rm "$name/share/$icon"
    for kind in missing empty directory; do
        case $kind in
            empty) touch "$name/share/$icon" ;;
            directory)
                rm "$name/share/$icon"
                mkdir "$name/share/$icon"
                # An empty directory can have size zero on some filesystems.
                touch "$name/share/$icon/marker"
                ;;
        esac
        tar -czf "$name.tar.gz" "$name"
        sha256sum -- "$name.tar.gz" > SHA256SUMS
        if run_install x86-only x86_64 SHA256SUMS > "$scratch/install.out" 2>&1; then exit 1; fi
        grep -Fx "install-release: missing or empty icon in $name.tar.gz: $icon" "$scratch/install.out"
        assert_installed aarch64
        echo "ok: $kind icon rejected before install"
    done
)
