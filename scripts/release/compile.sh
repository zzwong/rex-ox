#!/usr/bin/env bash
# Use one fresh library for both Cargo graphs without enabling dev features in the clients.
set -euo pipefail

# Only the sys crate's build script needs the archive before rustc can continue.
if [[ ${CARGO_PKG_NAME:-} == ghostty-vt-sys ]]; then
    while [[ ! -f $VT_READY ]]; do
        [[ ! -f $VT_READY.failed ]] || exit 1
        sleep 1
    done
    sha256sum --check --strict "$VT_READY"
    exec "$@"
elif [[ -v VT_READY ]]; then
    exec "$@"
fi

info=$(scripts/build-cache.sh cache-info)
entry=${info##*path=}
ready=$TMPDIR/vt-ready
[[ $entry == "$XDG_CACHE_HOME"/rex-ox/ghostty-vt/* && ! -e $entry && ! -e $ready ]] || exit 1

build_library() (
    trap 'touch "$ready.failed"' EXIT
    scripts/build-cache.sh ensure > /dev/null
    digest=$(awk -F= '$1 == "sha256" {print $2}' "$entry/manifest")
    [[ $digest =~ ^[a-f0-9]{64}$ ]]
    printf '%s  %s\n' "$digest" "$entry/lib/libghostty-vt.a" > "$ready.tmp"
    mv "$ready.tmp" "$ready"
    trap - EXIT
)

build_library & library=$!
VT_READY=$ready GHOSTTY_VT_LIB_DIR=$entry/lib GHOSTTY_VT_INCLUDE_DIR=$entry/include \
    RUSTC_WRAPPER=$PWD/scripts/release/compile.sh scripts/package-linux.sh --tar-only --timings & clients=$!
status=0
wait "$library" || status=$?
if ((status == 0)); then
    # Cargo locks its target directory, and examples activate test-only dependency features.
    CARGO_TARGET_DIR=$TMPDIR/grid scripts/build-cache.sh run -- \
        cargo build --release --locked -p rex-tui --example lab_grid & grid=$!
    wait "$grid" || status=$?
fi
wait "$clients" || status=$?
exit "$status"
