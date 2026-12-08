#!/usr/bin/env bash
# Compiler dependencies for native Linux release builds, not release packages.
set -euo pipefail
cd "$(dirname "$0")/.."

# The native job can discard a partial restore without touching the runner's Cargo home.
target=target/native-release
cargo_home=$target/cargo-home
export AWS_LC_SYS_USE_SYSTEM=0 AWS_LC_SYS_USE_SYSTEM_x86_64_unknown_linux_gnu=0
export AWS_LC_SYS_STATIC=1 AWS_LC_SYS_STATIC_x86_64_unknown_linux_gnu=1

cache_inputs() {
    printf 'target=x86_64-unknown-linux-gnu\nprofile=release\nvt=%s\n' "$1" || return
    rustc -vV || return
    cargo -V || return
    # A changed guest library or header must not reuse a build script's output.
    local inventory
    inventory=$(dpkg-query -W -f='${db:Status-Abbrev} ${binary:Package}=${Version}\n' | LC_ALL=C sort) || return
    if [[ -z $inventory ]]; then
        echo 'Could not identify the installed build packages.' >&2
        return 1
    fi
    printf '%s\n' "$inventory" || return
    compgen -e | LC_ALL=C sort | while read -r name; do
        case "$name" in
            CARGO_BUILD_*|CARGO_PROFILE_RELEASE_*|CARGO_ENCODED_RUSTFLAGS|CARGO_TARGET_*|\
            RUSTFLAGS|RUSTC|RUSTC_*|CC|CXX|LD|AR|CFLAGS|CXXFLAGS|CPPFLAGS|LDFLAGS|PKG_CONFIG*)
                printf '%s=%q\n' "$name" "${!name-}" || return ;;
        esac
    done || return
    # Git's stage records include the path and mode as well as the blob ID.
    # Ordinary workspace source edits must not create new dependency entries.
    git ls-files --stage -z -- ':(glob)**/Cargo.toml' Cargo.lock .cargo vendor build \
        .github/workflows/package-linux.yml scripts/{build-cache,native-release-cache,package-linux}.sh \
        packaging/linux/cargo-release.toml \
        rust-toolchain.toml mise.toml
}

case ${1:-} in
    packages)
        sudo apt-get update
        sudo apt-get install -y --no-install-recommends \
            build-essential clang cmake pkg-config \
            libfontconfig-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
            libx11-dev libx11-xcb-dev libxcursor-dev libxi-dev libxcb1-dev \
            libssl-dev libzstd-dev libvulkan-dev libegl1 time
        ;;
    configure)
        : "${2:?missing libghostty-vt key}" "${GITHUB_ENV:?}" "${GITHUB_OUTPUT:?}"
        key=$(cache_inputs "$2" | sha256sum)
        {
            printf 'key=rex-ox-native-release-v2-%s\n' "${key%% *}"
            printf 'paths<<NATIVE_CACHE_PATHS\n%s/release/\n' "$target"
            printf '%s\n' "$cargo_home/registry/" "$cargo_home/git/" 'NATIVE_CACHE_PATHS'
        } >> "$GITHUB_OUTPUT"
        {
            printf 'CARGO_TARGET_DIR=%s\nCARGO_BUILD_BUILD_DIR=%s\nCARGO_HOME=%s/%s\n' \
                "$target" "$target" "$PWD" "$cargo_home"
            for name in AWS_LC_SYS_USE_SYSTEM AWS_LC_SYS_STATIC; do
                target_name=${name}_x86_64_unknown_linux_gnu
                printf '%s=%s\n%s=%s\n' "$name" "${!name}" "$target_name" "${!target_name}"
            done
        } >> "$GITHUB_ENV"
        ;;
    restored)
        if [[ ${2:-} == true ]] && git diff --quiet HEAD -- vendor &&
            [[ -z $(git ls-files --others --exclude-standard -- vendor) ]]; then
            # An exact key covers all vendor files. Without their original
            # mtimes, Cargo would rebuild these path crates on every checkout.
            git ls-files -z -- vendor | xargs -0 -r touch -h -d @946684800 --
        else
            # A failed extraction can leave compiled objects or incomplete sources behind.
            rm -rf -- "$target"
        fi
        ;;
    prune)
        # A build from modified files must not be saved under a checkout key.
        changes=$(git status --porcelain)
        if [[ -n $changes ]]; then
            echo 'Source files changed during the build. Dependencies were not saved.' >&2
            exit 1
        fi
        # This includes the clients' build scripts that stamp the Git revision.
        CARGO_TARGET_DIR=$target CARGO_BUILD_BUILD_DIR=$target cargo clean --locked --release --workspace
        find "$target/release" -mindepth 1 -maxdepth 1 ! -name .fingerprint ! -name build ! -name deps \
            -exec rm -rf -- {} +
        ;;
    *) echo 'usage: native-release-cache.sh packages | configure VT_KEY | restored CACHE_HIT | prune' >&2; exit 2 ;;
esac
