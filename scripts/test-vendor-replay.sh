#!/bin/sh
# Integration tests with the same offline inputs as verify-vendor-replay.sh.
set -eu

if [ "$#" -ne 6 ]; then
    echo "Usage: $0 GPUI_PRE_LINUX_CRATE GPUI_PRE_WGPU_CRATE ACCESSKIT_ATSPI_COMMON_CRATE GPUI_PRE_CRATE GHOSTTY_VT_SYS_CRATE GHOSTTY_VT_CRATE" >&2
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
expect 'vendor/gpui-pre matches the replay'
expect 'vendor/gpui-pre-linux matches the replay'
expect 'vendor/gpui-pre-wgpu matches the replay'
expect 'vendor/accesskit_atspi_common matches the replay'
expect 'vendor/ghostty-vt-sys matches the replay'
expect 'vendor/ghostty-vt matches the replay'
echo "ok   $label"

# A checkout mismatch must stop before the general diff prints example content.
sample=$scratch/vendor/gpui-pre/examples/text_wrapper.rs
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
cp "$here/vendor/gpui-pre/examples/text_wrapper.rs" "$sample"
echo "ok   $label"

for tree in gpui-pre gpui-pre-linux gpui-pre-wgpu accesskit_atspi_common ghostty-vt-sys ghostty-vt; do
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
check 1 'wrong Linux archive' "$scratch/wrong.crate" "$2" "$3" "$4" "$5" "$6"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong renderer archive' "$1" "$scratch/wrong.crate" "$3" "$4" "$5" "$6"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong AT-SPI archive' "$1" "$2" "$scratch/wrong.crate" "$4" "$5" "$6"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong GPUI core archive' "$1" "$2" "$3" "$scratch/wrong.crate" "$5" "$6"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong ghostty-vt-sys archive' "$1" "$2" "$3" "$4" "$scratch/wrong.crate" "$6"
expect 'SHA-256 mismatch'
echo "ok   $label"
check 1 'wrong ghostty-vt archive' "$1" "$2" "$3" "$4" "$5" "$scratch/wrong.crate"
expect 'SHA-256 mismatch'
echo "ok   $label"

check 2 'usage' "$1" "$2" "$3" "$4" "$5"
expect 'Usage:'
echo "ok   $label"
