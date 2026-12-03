#!/bin/sh
# Usage: scripts/build-linux-aarch64.sh [command args...]
# Run a command in an Ubuntu 24.04 x64 builder, or report the toolchain with
# no command. Set CONTAINER_ENGINE=podman for rootless Podman (default: docker).
# Install the pinned Rust standard library for aarch64-unknown-linux-gnu with
# rustup first. Set ZIG to the pinned Zig binary or install it via mise.
# Cargo state and the VT cache (xdg-cache/rex-ox/ghostty-vt) are separate
# from native builds, under target/cross-aarch64/ in this checkout.
set -eu

fail() {
    printf 'build-linux-aarch64: %s\n' "$*" >&2
    exit 1
}

if [ "$#" -eq 1 ] && [ "$1" = --help ]; then
    sed -n '2,8s/^# //p' "$0"
    exit 0
fi
[ "$(uname -sm)" = 'Linux x86_64' ] || fail 'an x86_64 Linux host is required'
export TMPDIR=/var/tmp
repo=$(cd "$(dirname "$0")/.." && pwd -P)
target=aarch64-unknown-linux-gnu
engine=${CONTAINER_ENGINE:-docker}
engine_version=$("$engine" --version) || fail "cannot run $engine"

rust_pin=$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$repo/rust-toolchain.toml")
[ -n "$rust_pin" ] || fail 'rust-toolchain.toml does not pin Rust'
rustc=$(rustup which --toolchain "$rust_pin" rustc) || fail "install Rust $rust_pin with rustup"
rust_dir=$(realpath "$(dirname "$rustc")/..")
installed=$(rustup target list --installed --toolchain "$rust_pin")
printf '%s\n' "$installed" | grep -Fxq "$target" ||
    fail "install the pinned ARM standard library: rustup target add --toolchain $rust_pin $target"

zig_pin=$(sed -n 's/^zig *= *"\([^"]*\)".*/\1/p' "$repo/mise.toml")
[ -n "$zig_pin" ] || fail 'mise.toml does not pin Zig'
if [ -n "${ZIG:-}" ]; then
    zig=$(command -v "$ZIG") || fail "cannot find ZIG=$ZIG"
elif command -v mise >/dev/null 2>&1; then
    zig=$(cd "$repo" && mise which zig) || fail "install Zig $zig_pin with mise or set ZIG"
else
    zig=$(command -v zig) || fail "install Zig $zig_pin with mise or set ZIG"
fi
zig=$(realpath "$zig")
zig_dir=$(dirname "$zig")
[ "$zig" = "$zig_dir/zig" ] && [ -d "$zig_dir/lib" ] ||
    fail "ZIG must resolve to the zig binary in a complete Zig distribution"
version=$("$zig" version) || fail "cannot run $zig"
[ "$version" = "$zig_pin" ] || fail "Zig $zig_pin is pinned in mise.toml; found $version"

context=$repo/packaging/linux
image=rex-ox-linux-aarch64:noble
"$engine" build --platform linux/amd64 --tag "$image" --file "$context/Dockerfile.aarch64" "$context" >&2

cross=$repo/target/cross-aarch64
mkdir -p "$cross/cargo-target" "$cross/cargo-home" "$cross/xdg-cache"
# Keep the checkout path so `build-cache.sh cache-info` emits a host path.
set -- --env "CARGO_TARGET_DIR=$cross/cargo-target" \
    --env "CARGO_BUILD_BUILD_DIR=$cross/cargo-target" \
    --env "CARGO_HOME=$cross/cargo-home" \
    --env "XDG_CACHE_HOME=$cross/xdg-cache" \
    --env CARGO_NET_OFFLINE --env CARGO_BUILD_JOBS \
    --volume "$repo:$repo:ro" --volume "$repo/target:$repo/target:rw" \
    --volume "$rust_dir:/opt/rex-rust:ro" --volume "$zig_dir:/opt/rex-zig:ro" \
    "$image" "$@"

# A linked worktree's .git file refers to metadata outside the checkout.
# Mount it at its original location so the binary records the actual commit.
if [ -f "$repo/.git" ]; then
    common=$(git -C "$repo" rev-parse --path-format=absolute --git-common-dir)
    worktree=$(git -C "$repo" rev-parse --absolute-git-dir)
    set -- --volume "$common:$common:ro" "$@"
    case $worktree in
        "$common"|"$common"/*) ;;
        *) set -- --volume "$worktree:$worktree:ro" "$@" ;;
    esac
fi

case $engine_version in
    'podman version '*)
        # Keep host ownership of outputs without relabeling the mounted
        # toolchain and checkout on SELinux hosts.
        set -- --userns=keep-id --security-opt label=disable "$@"
        ;;
esac
exec "$engine" run --rm --interactive --platform linux/amd64 \
    --user "$(id -u):$(id -g)" --workdir "$repo" "$@"
