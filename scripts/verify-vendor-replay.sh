#!/bin/sh
set -eu
export LC_ALL=C

fail() {
    printf 'verify-vendor-replay: %s\n' "$*" >&2
    exit 1
}

usage() {
    echo "Usage: $0 GPUI_PLATFORM_LINUX_CRATE GPUI_RENDERER_WGPU_CRATE ACCESSKIT_ATSPI_COMMON_CRATE GPUI_CRATE GHOSTTY_VT_SYS_CRATE GHOSTTY_VT_CRATE ZBUS_CRATE" >&2
    echo "       $0 --fetch" >&2
    exit 2
}

fetch=0
case $# in
    1) [ "$1" = --fetch ] || usage; fetch=1 ;;
    7) ;;
    *) usage ;;
esac

here=$(cd "$(dirname "$0")/.." && pwd)
patches=$here/patches
core=gpui
core_version=0.3.0
core_sha256=92c8921628e3982138048a3f759d156040a440ca299c99977a8472e4c311035c
linux=gpui_platform_linux
linux_version=0.3.0
linux_sha256=661f1ddbc3dd778f083f4bdffc931dfc13ad02c6d4c1b6b434c4b85dbcf12f51
renderer=gpui_renderer_wgpu
renderer_version=0.3.0
renderer_sha256=4e18c61ed6fc8c58788a14d847138a601f80e35298c7a51c03e5063624ab1a60
atspi=accesskit_atspi_common
atspi_version=0.21.2
atspi_sha256=49d8189d4f4ea662799d2ecfc5274643d6c00ae0537f3b117e59cb71674ebb0a
vtsys=ghostty-vt-sys
vtsys_version=0.9.0+ghostty-vt.1.0.1
vtsys_sha256=c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
vt=ghostty-vt
vt_version=0.9.0+ghostty-vt.1.0.1
vt_sha256=5f231031b00f8d9ccc373eb692877f4ac1df715daac4fc7784019cfd12fa4fcf

zbus=zbus
zbus_version=5.19.0
zbus_sha256=5db4be7c075cb421e4b7ee645541604239bd243ba7c357511f4ff3a74b555907

scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-vendor-replay.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
trap 'exit 1' HUP INT TERM

if [ "$fetch" = 1 ]; then
    # unpack_crate checks each download's SHA-256 before reading it.
    mkdir "$scratch/download"
    for crate in "$linux:$linux_version" "$renderer:$renderer_version" \
        "$atspi:$atspi_version" "$core:$core_version" "$vtsys:$vtsys_version" "$vt:$vt_version" \
        "$zbus:$zbus_version"; do
        name=${crate%%:*} version=${crate#*:}
        curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL --retry 3 \
            -o "$scratch/download/$name-$version.crate" \
            "https://static.crates.io/crates/$name/$name-$version.crate" ||
            fail "cannot download $name $version from crates.io"
    done
    d=$scratch/download
    set -- "$d/$linux-$linux_version.crate" "$d/$renderer-$renderer_version.crate" \
        "$d/$atspi-$atspi_version.crate" "$d/$core-$core_version.crate" \
        "$d/$vtsys-$vtsys_version.crate" "$d/$vt-$vt_version.crate" \
        "$d/$zbus-$zbus_version.crate"
fi

unpack_crate() {
    archive=$1 release=$2 digest=$3 tree=$4
    [ -f "$archive" ] || fail "missing $release.crate: $archive"
    # Check the same bytes we unpack, even if the caller's cache changes.
    cp -- "$archive" "$scratch/$tree.crate"
    sum=$(sha256sum <"$scratch/$tree.crate")
    [ "${sum%% *}" = "$digest" ] || fail "SHA-256 mismatch for $archive (expected $digest)"
    tar -xzf "$scratch/$tree.crate" -C "$scratch"
    mv "$scratch/$release" "$scratch/$tree"
    rm "$scratch/$tree/Cargo.lock"
}

unpack_crate "$1" "$linux-$linux_version" "$linux_sha256" "$linux"
unpack_crate "$2" "$renderer-$renderer_version" "$renderer_sha256" "$renderer"
unpack_crate "$3" "$atspi-$atspi_version" "$atspi_sha256" "$atspi"
unpack_crate "$4" "$core-$core_version" "$core_sha256" "$core"
unpack_crate "$5" "$vtsys-$vtsys_version" "$vtsys_sha256" "$vtsys"
unpack_crate "$6" "$vt-$vt_version" "$vt_sha256" "$vt"
unpack_crate "$7" "$zbus-$zbus_version" "$zbus_sha256" "$zbus"

require_vt_files() {
    for path do
        [ -f "$path" ] && [ ! -L "$path" ] || fail "missing $vt/$path (expected a regular file)"
    done
}

check_vt_resources() (
    cd "$1"
    set -- resources/terminfo/ghostty.terminfo resources/terminfo/67/ghostty resources/terminfo/78/xterm-ghostty
    require_vt_files "$@"
    extra=$(find resources ! -type d ! -path "$1" ! -path "$2" ! -path "$3" -print -quit)
    [ -z "$extra" ] || fail "unexpected $vt/$extra; only the three reviewed terminfo files may remain"
)

# Remove only the reviewed files. A refresh must not silently omit a new
# script or keep the old scripts under a different name.
(
    cd "$scratch/$vt"
    dir=resources/shell-integration
    [ -d "$dir" ] && [ ! -L "$dir" ] || fail "missing $vt/$dir (expected a directory)"
    set -- "$dir/bash/bash-preexec.sh" "$dir/bash/ghostty.bash" \
        "$dir/elvish/lib/ghostty-integration.elv" "$dir/fish/vendor_conf.d/ghostty-shell-integration.fish" \
        "$dir/nushell/vendor/autoload/ghostty.nu" "$dir/zsh/.zshenv" "$dir/zsh/ghostty-integration" \
        src/shell_integration.rs
    require_vt_files "$@"
    rm "$@"
    find "$dir" -depth -type d -empty -delete
)
check_vt_resources "$scratch/$vt"

# Omit source-only media without a retained grant and the demos that need it.
# Do not embed the omitted files as deleted lines or binary blobs in a patch.
(
    cd "$scratch/$core/examples"
    rm image/app-icon.png image/arrow_circle.svg image/black-cat-typing.gif \
        image/color.svg svg/dragon.svg animation.rs gif_viewer.rs image/image.rs \
        image_loading.rs opacity.rs svg/svg.rs svg_animation.rs \
        example_support/image_http.rs image_gallery.rs
    rmdir svg
)

# Drop the borrowed sample without carrying it in a patch.
example=$scratch/$core/examples/text_wrapper.rs
awk '
    /^        let text = "/ { skipping = 1; starts++ }
    skipping && /";$/ { skipping = 0; ends++; next }
    !skipping { print }
    END { if (starts != 1 || ends != 1) exit 1 }
' "$example" >"$scratch/text_wrapper.rs" || fail 'cannot locate the old text-wrapping sample'
mv "$scratch/text_wrapper.rs" "$example"

# Drop the attributed sRGB implementation without carrying it in a patch.
shader=$scratch/$renderer/src/shaders.wgsl
awk '
    /^\/\/ https:\/\/gamedev\.stackexchange\.com\/questions\/92015\// { skipping = 1; starts++ }
    /^\/\/\/ Convert a linear color to sRGBA space\.$/ { if (skipping) ends++; skipping = 0 }
    !skipping { print }
    END { if (starts != 1 || ends != 1) exit 1 }
' "$shader" >"$scratch/shader.wgsl" || fail 'cannot locate the old sRGB shader functions'
mv "$scratch/shader.wgsl" "$shader"

for file in "$patches/"*.patch; do
    grep -Fxq -- "${file##*/}" "$patches/series" || fail "patches/${file##*/} is not listed in patches/series"
done

while IFS= read -r entry || [ -n "$entry" ]; do
    case $entry in
        '') continue ;;
        */*) fail "invalid patches/series entry: $entry" ;;
        "$linux"-*.patch) tree=$linux ;;
        "$renderer"-*.patch) tree=$renderer ;;
        "$atspi"-*.patch) tree=$atspi ;;
        "$core"-*.patch) tree=$core ;;
        # Before ghostty-vt, whose prefix also matches these names.
        "$vtsys"-*.patch) tree=$vtsys ;;
        "$vt"-*.patch) tree=$vt ;;
        "$zbus"-*.patch) tree=$zbus ;;
        *) fail "invalid patches/series entry: $entry" ;;
    esac
    [ -f "$patches/$entry" ] || fail "patches/series lists a missing patch: $entry"
    patch -d "$scratch/$tree" -p3 --fuzz=0 --batch --forward --quiet \
        --no-backup-if-mismatch --reject-file=- <"$patches/$entry" || fail "could not apply patches/$entry with fuzz=0"
done <"$patches/series"

# Reject unexpected resources on either side before the diff can print them.
check_vt_resources "$scratch/$vt"
check_vt_resources "$here/vendor/$vt"

# Do not show the previous sample if the checkout or replay differs.
checkout_example=$here/vendor/$core/examples/text_wrapper.rs
sh "$here/scripts/verify-vendor-example-match.sh" "$example" "$checkout_example" ||
    fail 'GPUI text-wrapping example differs from the replay. Check the example and its patch, then rerun the verifier.'

status=0
for tree in "$core" "$linux" "$renderer" "$atspi" "$vtsys" "$vt" "$zbus"; do
    [ -d "$here/vendor/$tree" ] || fail "missing vendor/$tree"
    if git --no-pager diff --no-index --no-ext-diff --no-textconv --no-color --no-renames \
        -- "$scratch/$tree" "$here/vendor/$tree"; then
        printf 'vendor/%s matches the replay\n' "$tree"
    else
        [ "$?" -eq 1 ] || fail "could not compare vendor/$tree with the replay"
        printf 'verify-vendor-replay: vendor/%s differs from the replay\n' "$tree" >&2
        status=1
    fi
done
exit "$status"
