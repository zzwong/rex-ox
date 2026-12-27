#!/bin/sh
# Integration tests with the same offline inputs as verify-vendor-replay.sh.
set -eu

if [ "$#" -ne 7 ]; then
    echo "Usage: $0 GPUI_PLATFORM_LINUX_CRATE GPUI_RENDERER_WGPU_CRATE ACCESSKIT_ATSPI_COMMON_CRATE GPUI_CRATE GHOSTTY_VT_SYS_CRATE GHOSTTY_VT_CRATE ZBUS_CRATE" >&2
    exit 2
fi

here=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-vendor-test.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
trap 'exit 1' HUP INT TERM
mkdir "$scratch/scripts"
cp "$here/scripts/verify-vendor-replay.sh" "$here/scripts/verify-vendor-example-match.sh" \
    "$scratch/scripts/"
cp -R "$here/patches" "$here/vendor" "$scratch/"
verify=$scratch/scripts/verify-vendor-replay.sh
log=$scratch/replay.log

check() {
    want=$1
    label=$2
    shift 2
    got=0
    "$verify" "$@" >"$log" 2>&1 || got=$?
    if [ "$got" -ne "$want" ]; then
        printf 'FAIL %s (exit %s, expected %s)\n' "$label" "$got" "$want" >&2
        cat "$log" >&2
        exit 1
    fi
}

expect() {
    if ! grep -Fq -- "$1" "$log"; then
        printf 'FAIL %s (missing output: %s)\n' "$label" "$1" >&2
        cat "$log" >&2
        exit 1
    fi
}

check 0 'clean replay' "$@"
expect 'vendor/gpui matches the replay'
expect 'vendor/gpui_platform_linux matches the replay'
expect 'vendor/gpui_renderer_wgpu matches the replay'
expect 'vendor/accesskit_atspi_common matches the replay'
expect 'vendor/ghostty-vt-sys matches the replay'
expect 'vendor/ghostty-vt matches the replay'
expect 'vendor/zbus matches the replay'
echo "ok   $label"

# Model a refresh with a new archive pin in the scratch verifier only.
mkdir "$scratch/refresh"
tar -xzf "$6" -C "$scratch/refresh"
resources=$(cd "$scratch"/refresh/ghostty-vt-*/resources && pwd)
checkout=$scratch/vendor/ghostty-vt/resources
marker=synthetic-ghostty-script
printf '%s\n' "$marker" >"$scratch/script"
find "$resources/shell-integration" -type f -exec cp "$scratch/script" {} \;

check_refresh() {
    label=$1
    shift
    tar -czf "$scratch/refresh.crate" -C "$scratch/refresh" .
    sum=$(sha256sum <"$scratch/refresh.crate")
    awk -v digest="${sum%% *}" '/^vt_sha256=/ { $0 = "vt_sha256=" digest } { print }' \
        "$here/scripts/verify-vendor-replay.sh" >"$verify"
    check 1 "$label" "$1" "$2" "$3" "$4" "$5" "$scratch/refresh.crate" "$7"
}

expect_resource_error() {
    expect "$1"
    if grep -Fq -- "$marker" "$log"; then
        printf 'FAIL %s leaked script contents into replay output\n' "$label" >&2
        exit 1
    fi
    echo "ok   $label"
}

# A path change on both sides would otherwise produce a clean diff.
mv "$resources/shell-integration" "$resources/shell-hooks"
cp -R "$resources/shell-hooks" "$checkout/"
check_refresh 'renamed Ghostty script directory' "$@"
expect_resource_error 'missing ghostty-vt/resources/shell-integration (expected a directory)'
rm -r "$checkout/shell-hooks"
mv "$resources/shell-hooks" "$resources/shell-integration"

script=$resources/shell-integration/zsh/.zshenv
mv "$script" "$scratch/zshenv"
check_refresh 'missing Ghostty script' "$@"
expect_resource_error 'missing ghostty-vt/resources/shell-integration/zsh/.zshenv'
mv "$scratch/zshenv" "$script"

cp "$scratch/script" "$resources/shell-integration/extra.sh"
check_refresh 'extra Ghostty script in archive' "$@"
expect_resource_error 'unexpected ghostty-vt/resources/shell-integration/extra.sh'
cp "$here/scripts/verify-vendor-replay.sh" "$verify"

mkdir "$checkout/shell-hooks"
cp "$scratch/script" "$checkout/shell-hooks/extra.sh"
check 1 'unexpected Ghostty checkout resource' "$@"
expect_resource_error 'unexpected ghostty-vt/resources/shell-hooks/extra.sh'
rm -r "$checkout/shell-hooks"

# A checkout mismatch must stop before the general diff prints example content.
sample=$scratch/vendor/gpui/examples/text_wrapper.rs
marker=synthetic-wrapping-example-drift
printf '%s\n' "$marker" >"$sample"
check 1 'text-wrapping example content drift' "$@"
expect 'GPUI text-wrapping example differs from the replay'
if grep -Fq -- "$marker" "$log"; then
    printf 'FAIL text-wrapping drift leaked into replay output\n' >&2
    exit 1
fi
echo "ok   $label"
rm -- "$sample"
ln -s "$scratch/$marker" "$sample"
check 1 'dangling text-wrapping example symlink' "$@"
expect 'GPUI text-wrapping example differs from the replay'
if grep -Fq -- "$marker" "$log"; then
    printf 'FAIL dangling example target leaked into replay output\n' >&2
    exit 1
fi
rm -- "$sample"
cp "$here/vendor/gpui/examples/text_wrapper.rs" "$sample"
echo "ok   $label"

for tree in gpui gpui_platform_linux gpui_renderer_wgpu accesskit_atspi_common ghostty-vt-sys ghostty-vt zbus; do
    printf '# one-line drift\n' >>"$scratch/vendor/$tree/Cargo.toml"
    check 1 "$tree drift" "$@"
    expect "vendor/$tree differs from the replay"
    expect "vendor/$tree/Cargo.toml"
    expect '+# one-line drift'
    cp "$here/vendor/$tree/Cargo.toml" "$scratch/vendor/$tree/Cargo.toml"
    echo "ok   $label"
done

# Only a boundary context line changes; applying with fuzz=1 could ignore it.
entry=$(head -n 1 "$scratch/patches/series")
awk '!changed && /^@@ / { print; getline; print " // wrong context"; changed = 1; next } { print }' \
    "$scratch/patches/$entry" >"$scratch/changed.patch"
mv "$scratch/changed.patch" "$scratch/patches/$entry"
check 1 'mismatched patch context' "$@"
expect "could not apply patches/$entry with fuzz=0"
echo "ok   $label"

printf 'not the pinned crate\n' >"$scratch/wrong.crate"
check 1 'wrong Linux archive' "$scratch/wrong.crate" "$2" "$3" "$4" "$5" "$6" "$7"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong renderer archive' "$1" "$scratch/wrong.crate" "$3" "$4" "$5" "$6" "$7"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong AT-SPI archive' "$1" "$2" "$scratch/wrong.crate" "$4" "$5" "$6" "$7"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong GPUI core archive' "$1" "$2" "$3" "$scratch/wrong.crate" "$5" "$6" "$7"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong ghostty-vt-sys archive' "$1" "$2" "$3" "$4" "$scratch/wrong.crate" "$6" "$7"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong ghostty-vt archive' "$1" "$2" "$3" "$4" "$5" "$scratch/wrong.crate" "$7"
expect 'SHA-256 mismatch'
echo "ok   $label"

check 1 'wrong zbus archive' "$1" "$2" "$3" "$4" "$5" "$6" "$scratch/wrong.crate"
expect 'SHA-256 mismatch'
echo "ok   $label"

check 2 'usage' "$1" "$2" "$3" "$4" "$5" "$6"
expect 'Usage:'
echo "ok   $label"
