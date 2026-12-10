#!/usr/bin/env bash
# Compiler dependencies for native Linux release builds, not release packages.
set -euo pipefail

case ${1:-} in
    packages)
        sudo apt-get update
        sudo apt-get install -y --no-install-recommends \
            build-essential clang cmake pkg-config \
            libfontconfig-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
            libx11-dev libx11-xcb-dev libxcursor-dev libxi-dev libxcb1-dev \
            libssl-dev libzstd-dev libvulkan-dev libegl1 time
        ;;
    *) echo 'usage: native-release-cache.sh packages' >&2; exit 2 ;;
esac
