#!/bin/sh
set -eu
export LC_ALL=C

fail() {
    printf 'verify-vendor-replay: %s\n' "$*" >&2
    exit 1
}

if [ "$#" -ne 4 ]; then
    echo "Usage: $0 GPUI_PRE_LINUX_CRATE GPUI_PRE_WGPU_GIT_REPO ACCESSKIT_ATSPI_COMMON_CRATE GPUI_PRE_CRATE" >&2
    exit 2
fi

here=$(cd "$(dirname "$0")/.." && pwd)
patches=$here/patches
core=gpui-pre
core_release=$core-0.3.14
core_sha256=ab22c23c1304a0b3f34f64568f59a4ce2abbfab3727273a90c66b37924d31089
linux=gpui-pre-linux
renderer=gpui-pre-wgpu
linux_release=$linux-0.3.14
linux_sha256=9515d52d8378c5dda95b3b2536d3d05ea2431bc25d1d8bb4cdeb32f21090f4a1
renderer_rev=6484ffb059a0dc81ff3e2d83bd48a0a09abae9f5
atspi=accesskit_atspi_common
atspi_release=$atspi-0.19.1
atspi_sha256=023da0e5097f46df7092d5280b02efb9bbf8d93298daeced42652463e357d636

[ -d "$2" ] || fail "missing local $renderer Git repository: $2"

scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-vendor-replay.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
trap 'exit 1' HUP INT TERM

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

unpack_crate "$1" "$linux_release" "$linux_sha256" "$linux"
unpack_crate "$3" "$atspi_release" "$atspi_sha256" "$atspi"
unpack_crate "$4" "$core_release" "$core_sha256" "$core"

# Omit source-only media without a retained grant and the demos that need it.
# Do not embed the omitted files as deleted lines or binary blobs in a patch.
(
    cd "$scratch/$core/examples"
    rm image/app-icon.png image/arrow_circle.svg image/black-cat-typing.gif \
        image/color.svg svg/dragon.svg animation.rs gif_viewer.rs image/image.rs \
        image_loading.rs opacity.rs svg/svg.rs svg_animation.rs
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

# Use the pinned objects, not the working tree or replacement refs. Deny all
# transports so even a partial clone cannot fetch missing objects.
GIT_ALLOW_PROTOCOL='' GIT_NO_LAZY_FETCH=1 GIT_NO_REPLACE_OBJECTS=1 \
    git -C "$2" archive --format=tar "$renderer_rev" Cargo.toml LICENSE-APACHE src benches \
    >"$scratch/renderer.tar" || fail "cannot export $renderer revision $renderer_rev from $2; supply a complete local copy of that revision"
mkdir "$scratch/$renderer"
tar -xf "$scratch/renderer.tar" -C "$scratch/$renderer"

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
        *) fail "invalid patches/series entry: $entry" ;;
    esac
    [ -f "$patches/$entry" ] || fail "patches/series lists a missing patch: $entry"
    patch -d "$scratch/$tree" -p3 --fuzz=0 --batch --forward --quiet \
        --no-backup-if-mismatch --reject-file=- <"$patches/$entry" || fail "could not apply patches/$entry with fuzz=0"
done <"$patches/series"

# Do not show the previous sample if the checkout or replay differs.
checkout_example=$here/vendor/$core/examples/text_wrapper.rs
sh "$here/scripts/verify-vendor-example-match.sh" "$example" "$checkout_example" ||
    fail 'GPUI text-wrapping example differs from the replay. Check the example and its patch, then rerun the verifier.'

status=0
for tree in "$core" "$linux" "$renderer" "$atspi"; do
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
