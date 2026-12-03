#!/bin/sh
# The target-scoped variables are set by Dockerfile.aarch64.
# shellcheck disable=SC2154
set -eu

mkdir -p "$HOME"

# Use the same target-only search settings as pkg-config-rs, without changing
# the native pkg-config environment used by host build tools.
arm_pkg_config() {
    PKG_CONFIG_PATH="$PKG_CONFIG_PATH_aarch64_unknown_linux_gnu" \
        PKG_CONFIG_LIBDIR="$PKG_CONFIG_LIBDIR_aarch64_unknown_linux_gnu" \
        PKG_CONFIG_SYSROOT_DIR="$PKG_CONFIG_SYSROOT_DIR_aarch64_unknown_linux_gnu" \
        "$PKG_CONFIG_aarch64_unknown_linux_gnu" --print-errors "$@"
}

{
    # shellcheck source=/dev/null
    . /etc/os-release
    printf 'Cross-builder: %s (%s) -> %s\n' "$PRETTY_NAME" "$(dpkg --print-architecture)" "$CARGO_BUILD_TARGET"
    rustc -vV
    cargo --version
    zig_version=$(zig version)
    printf 'Zig %s\n' "$zig_version"
    sysroot=$("$CC_aarch64_unknown_linux_gnu" -print-sysroot)
    if [ "$sysroot" != "$PKG_CONFIG_SYSROOT_DIR_aarch64_unknown_linux_gnu" ]; then
        printf 'cross-builder: GNU sysroot %s does not match target pkg-config sysroot %s\n' \
            "$sysroot" "$PKG_CONFIG_SYSROOT_DIR_aarch64_unknown_linux_gnu" >&2
        exit 1
    fi
    printf 'GNU linker driver: %s (sysroot %s)\n' "$CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER" "$sysroot"
    dpkg-query -W -f='${binary:Package} ${Version}\n' \
        gcc-13-aarch64-linux-gnu g++-13-aarch64-linux-gnu binutils-aarch64-linux-gnu \
        libc6-dev-arm64-cross libc6-dev:arm64 pkgconf
    printf 'Package manifest: /usr/local/share/rex-ox-cross-packages.tsv\n'

    # Architecture-independent X11 protocol files live in /usr/share/pkgconfig;
    # the libraries themselves must resolve from the ARM multiarch directory.
    for pc in fontconfig freetype2 wayland-client x11 x11-xcb xcb xcursor xi \
        xkbcommon xkbcommon-x11 egl vulkan openssl libzstd; do
        pcdir=$(arm_pkg_config --variable=pcfiledir "$pc")
        if [ "$pcdir" != /usr/lib/aarch64-linux-gnu/pkgconfig ]; then
            printf 'cross-builder: expected ARM %s.pc, got %s\n' "$pc" "$pcdir" >&2
            exit 1
        fi
        version=$(arm_pkg_config --modversion "$pc")
        printf '  %s %s (%s/%s.pc)\n' "$pc" "$version" "$pcdir" "$pc"
    done
} >&2

if [ "$#" -gt 0 ]; then
    exec "$@"
fi
