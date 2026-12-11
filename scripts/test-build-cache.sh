#!/bin/sh
# Tests scripts/build-cache.sh against a fixture checkout, with stand-ins
# for cargo, rustc, Zig and Kache, so that it runs in seconds:
#
#   sh scripts/test-build-cache.sh           # the fixture tests
#   sh scripts/test-build-cache.sh --cargo   # also the real build script
#
# --cargo compiles ghostty-vt-sys's build script (no Zig) to check that it
# refuses an archive whose sha256 differs from the one the cache prints.
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
failures=0

pass() { printf 'ok   %s\n' "$1"; }
fail() {
    printf 'FAIL %s\n' "$1"
    failures=$((failures + 1))
}
check() {
    name=$1
    shift
    if "$@"; then pass "$name"; else fail "$name"; fi
}

# The fixture: the script beside a Cargo.lock and mise.toml it can read.
repo=$scratch/repo
mkdir -p "$repo/scripts" "$scratch/bin"
cp "$here/scripts/build-cache.sh" "$here/scripts/kache.toml" "$repo/scripts/"
cat >"$repo/mise.toml" <<'EOF'
[tools]
zig = "0.17.1"
EOF
write_lock() {
    cat >"$repo/Cargo.lock" <<EOF
version = 4

[[package]]
name = "ghostty-vt"
version = "0.9.0+ghostty-vt.1.0.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "1111111111111111111111111111111111111111111111111111111111111111"

[[package]]
name = "ghostty-vt-sys"
version = "$1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "$2"
dependencies = [
 "sha2",
]
EOF
}
write_lock 0.9.0+ghostty-vt.1.0.1 c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66

fake_zig() {
    printf '#!/bin/sh\necho %s\n' "$2" >"$scratch/bin/$1"
    chmod +x "$scratch/bin/$1"
}
fake_zig zig-a 0.17.1
fake_zig zig-b 0.17.2

# Stands in for `cargo build -p ghostty-vt-sys`: counts its runs, records
# whether a GHOSTTY_VT_LIB_DIR reached it, leaves a zig-out in the private
# target directory, and reports it the way cargo's JSON messages do.
mkdir "$scratch/fake"
cat >"$scratch/fake/cargo" <<'EOF'
#!/bin/sh
if [ "$1" = install ] && [ "${3:-}" = --path ]; then
    printf '%s|%s\n' "$4" "${GHOSTTY_VT_LIB_DIR:-none}" >>"$FAKE_INSTALL_LOG"
    [ "$5" = --root ] || exit 2
    name=rex-${4##*/}
    [ "${FAKE_INSTALL_FAIL:-}" != "$name" ] || exit 1
    mkdir -p "$6/bin"
    printf '#!/bin/sh\necho "%s fixture"\n' "$name" >"$6/bin/$name"
    chmod 755 "$6/bin/$name"
    exit 0
fi
if [ "$1" = install ]; then
    echo "$*" >>"$FAKE_KACHE_LOG"
    while [ $# -gt 1 ]; do
        [ "$1" = --root ] && install_root=$2
        shift
    done
    sleep "${FAKE_DELAY:-0}"
    mkdir -p "$install_root/bin"
    printf '#!/bin/sh\necho kache 0.21.0\n' >"$install_root/bin/kache"
    chmod +x "$install_root/bin/kache"
    exit 0
fi
[ "${FAKE_FAIL:-0}" = 0 ] || exit 1
echo "${GHOSTTY_VT_LIB_DIR:-none}" >>"$FAKE_LOG"
echo "${RUSTC_WRAPPER:-none}" >>"$FAKE_WRAPPER_LOG"
out=${CARGO_TARGET_DIR:-$PWD/target}/debug/build/ghostty-vt-sys-0123456789abcdef/out
mkdir -p "$out/zig-out/lib" "$out/zig-out/include/ghostty"
sleep "${FAKE_DELAY:-0}"
printf 'zig %s cpu %s\n' "$ZIG" "${GHOSTTY_VT_CPU:-baseline}" >"$out/zig-out/lib/libghostty-vt.a"
echo '/* vt */' >"$out/zig-out/include/ghostty/vt.h"
echo '{"reason":"build-script-executed","package_id":"registry+https://github.com/rust-lang/crates.io-index#ring@0.17.14","out_dir":"/elsewhere"}'
if ! grep -A 2 '^name = "ghostty-vt-sys"$' Cargo.lock | grep -q '^source = '; then
    printf '{"reason":"build-script-executed","package_id":"path+file://%s/vendor/ghostty-vt-sys#0.9.0+ghostty-vt.1.1.0","linked_libs":[],"out_dir":"%s"}\n' "$PWD" "$out"
    echo '{"reason":"build-script-executed","package_id":"path+file:///elsewhere/ghostty-vt#0.9.0+ghostty-vt.1.1.0","out_dir":"/elsewhere"}'
else
    printf '{"reason":"build-script-executed","package_id":"registry+https://github.com/rust-lang/crates.io-index#ghostty-vt-sys@0.9.0+ghostty-vt.1.0.1","linked_libs":[],"out_dir":"%s"}\n' "$out"
fi
echo '{"reason":"build-finished","success":true}'
EOF
chmod +x "$scratch/fake/cargo"
printf '#!/bin/sh\nprintf "rustc 1.99.1\\nhost: x86_64-unknown-linux-gnu\\n"\n' >"$scratch/fake/rustc"
chmod +x "$scratch/fake/rustc"
export FAKE_LOG="$scratch/cargo.log" FAKE_KACHE_LOG="$scratch/kache.log" FAKE_WRAPPER_LOG="$scratch/wrapper.log" FAKE_INSTALL_LOG="$scratch/install.log"
: >"$FAKE_LOG"
: >"$FAKE_KACHE_LOG"
: >"$FAKE_WRAPPER_LOG"

# A cache path with a space and a quote checks the quoting of what env prints.
export XDG_CACHE_HOME="$scratch/cache dir'q"
root=$XDG_CACHE_HOME/rex-ox/ghostty-vt
export CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu
export ZIG="$scratch/bin/zig-a"
unset GHOSTTY_VT_CPU GHOSTTY_VT_LIB_DIR GHOSTTY_VT_LIB_SHA256 GHOSTTY_VT_INCLUDE_DIR \
    GHOSTTY_SOURCE_DIR GHOSTTY_ZIG_SYSTEM_DIR GHOSTTY_VT_FROM_SOURCE ZIG_LIB_DIR \
    RUSTC_WRAPPER KACHE_CONFIG KACHE_HOST_CONFIG
script=$repo/scripts/build-cache.sh
PATH=$scratch/fake:$PATH

key() { "$script" status | sed -n 's/^key: *\([0-9a-f]*\).*/\1/p'; }
entries() { find "$root" -mindepth 1 -maxdepth 1 -name '[0-9a-f]*' 2>/dev/null | wc -l | tr -d ' '; }
staging() { find "$root" -mindepth 1 -maxdepth 1 -name '.tmp-*' 2>/dev/null | wc -l | tr -d ' '; }
builds() { wc -l <"$FAKE_LOG" | tr -d ' '; }
wait_both() { wait "$1" && wait "$2"; }

# Key stability and sensitivity.
base=$(key)
check "a key is computed" test -n "$base"
check "the same inputs give the same key" test "$(key)" = "$base"
check "cache-info prints the exact key and entry path on a miss" \
    test "$("$script" cache-info)" = "$(printf 'key=%s\npath=%s\n' "$base" "$root/$base")"
check "cache-info does not create a cache or start a build" test ! -e "$root" -a "$(builds)" = 0
check "cache-info fails for an unsupported target" \
    sh -c "! CARGO_BUILD_TARGET=aarch64-apple-darwin '$script' cache-info >'$scratch/cache-info.out' 2>/dev/null && test ! -s '$scratch/cache-info.out'"
write_lock 0.9.1+ghostty-vt.1.0.2 c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
check "the ghostty-vt-sys version changes the key" test "$(key)" != "$base"
write_lock 0.9.0+ghostty-vt.1.0.1 d76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
check "the ghostty-vt-sys checksum changes the key" test "$(key)" != "$base"
write_lock 0.9.0+ghostty-vt.1.0.1 c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
check "the Zig version changes the key" test "$(ZIG=$scratch/bin/zig-b key)" != "$base"
check "the target changes the key" test "$(CARGO_BUILD_TARGET=aarch64-unknown-linux-gnu key)" != "$base"
check "GHOSTTY_VT_CPU changes the key" test "$(GHOSTTY_VT_CPU=x86_64_v3 key)" != "$base"
check "GHOSTTY_VT_CPU=baseline is the default" test "$(GHOSTTY_VT_CPU=baseline key)" = "$base"
sed 's/^layout=1$/layout=2/' "$script" >"$repo/scripts/layout2.sh"
check "the layout version changes the key" \
    test "$(sh "$repo/scripts/layout2.sh" status | sed -n 's/^key: *\([0-9a-f]*\).*/\1/p')" != "$base"
rm "$repo/scripts/layout2.sh"
# With no Zig at all the pinned version stands in, so the key is the one a
# build with the pinned Zig stored.
nozig=$(env -u ZIG PATH="$scratch/fake:/usr/bin:/bin" "$script" status | sed -n 's/^key: *\([0-9a-f]*\).*/\1/p')
check "with no Zig the key is the pinned Zig's" test "$nozig" = "$base"
for name in GHOSTTY_SOURCE_DIR GHOSTTY_ZIG_SYSTEM_DIR ZIG_LIB_DIR GHOSTTY_VT_FROM_SOURCE; do
    check "$name turns the cache off" \
        sh -c "env $name=/x '$script' status | grep -q '^not used: $name is set'"
done
check "a non-Linux target turns the cache off" \
    sh -c "CARGO_BUILD_TARGET=aarch64-apple-darwin '$script' status | grep -q '^not used:'"

# A vendored ghostty-vt-sys has no source or checksum in Cargo.lock.
write_vendor_lock() {
    cat >"$repo/Cargo.lock" <<EOF
version = 4

[[package]]
name = "ghostty-vt-sys"
version = "$1"
dependencies = [
 "sha2",
]
EOF
}
write_vendor_crate() {
    mkdir -p "$repo/vendor/ghostty-vt-sys"
    printf 'version = %s\nsha256 = %s\n' "$1" "$2" >"$repo/vendor/ghostty-vt-sys/GHOSTTY.lock"
    echo 'fn main() {}' >"$repo/vendor/ghostty-vt-sys/build.rs"
}
write_vendor_lock 0.9.0+ghostty-vt.1.1.0
check "a vendored ghostty-vt-sys needs vendor/ghostty-vt-sys" \
    sh -c "'$script' status | grep -q '^not used: Cargo.lock has no ghostty-vt-sys from a registry or vendor/ghostty-vt-sys'"
write_vendor_crate 1.1.0 e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570
vendored=$(key)
check "a vendored ghostty-vt-sys has a key" test -n "$vendored"
check "the vendored key differs from the registry 1.0.1 key" test "$vendored" != "$base"
check "the vendored key covers the crate's files" \
    sh -c "'$script' status | grep -q '^ *checksum=vendor:[0-9a-f]\{64\}$'"
write_vendor_crate 1.1.1 e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570
check "the vendored GHOSTTY.lock changes the key" test "$(key)" != "$vendored"
write_vendor_crate 1.1.0 e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570
echo '// changed' >>"$repo/vendor/ghostty-vt-sys/build.rs"
check "the vendored build script changes the key" test "$(key)" != "$vendored"
write_vendor_crate 1.1.0 e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570
check "the same vendored files give the same key" test "$(key)" = "$vendored"
# A library stored for the registry 1.0.1 crate never links into a vendored
# 1.1.0 build, even from a shell that evaluated the 1.0.1 entry.
(
    "$script" clear >/dev/null 2>&1
    : >"$FAKE_LOG"
    write_lock 0.9.0+ghostty-vt.1.0.1 c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
    eval "$("$script" ensure 2>/dev/null)"
    old=${GHOSTTY_VT_LIB_DIR:-none}
    check "ensure stores the registry 1.0.1 library" test "$old" != none
    write_vendor_lock 0.9.0+ghostty-vt.1.1.0
    check "a stored 1.0.1 library is not 1.1.0's entry" \
        sh -c "'$script' status | grep -q '^key: *[0-9a-f]* (not stored)'"
    check "env takes back the 1.0.1 library for a 1.1.0 build" \
        sh -c "'$script' env 2>/dev/null | grep -qx 'unset GHOSTTY_VT_LIB_DIR GHOSTTY_VT_LIB_SHA256 GHOSTTY_VT_INCLUDE_DIR'"
    check "a 1.1.0 run does not link the 1.0.1 library" \
        test "$("$script" run -- sh -c 'echo "${GHOSTTY_VT_LIB_DIR:-none}"' 2>/dev/null)" = none
    eval "$("$script" ensure 2>/dev/null)"
    new=${GHOSTTY_VT_LIB_DIR:-none}
    check "ensure builds and stores 1.1.0 separately" \
        test "$(builds)" = 2 -a "$(entries)" = 2 -a "$new" != none -a "$new" != "$old"
    check "the 1.1.0 entry records the vendored crate" \
        grep -qx 'ghostty-vt-sys=0.9.0+ghostty-vt.1.1.0' "$new/../manifest"
    exit "$failures"
) || failures=$((failures + 1))
rm -rf "$repo/vendor"
write_lock 0.9.0+ghostty-vt.1.0.1 c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
"$script" clear >/dev/null 2>&1
: >"$FAKE_LOG"

# An ARM miss cannot reuse a native archive, even one inherited from eval.
arm_target=aarch64-unknown-linux-gnu
(
    "$script" clear >/dev/null 2>&1
    eval "$("$script" ensure 2>/dev/null)"
    native=$GHOSTTY_VT_LIB_DIR
    arm=$(CARGO_BUILD_TARGET=$arm_target "$script" cache-info | sed -n 's/^path=//p')
    check "ARM lookup uses a different path" test "$arm/lib" != "$native"
    check "ARM miss clears inherited x64 cache assignments" \
        test "$(CARGO_BUILD_TARGET=$arm_target "$script" run -- sh -c 'echo "${GHOSTTY_VT_LIB_DIR:-none}"' 2>/dev/null)" = none
    check "ARM ensure stores its own archive" \
        test "$(CARGO_BUILD_TARGET=$arm_target "$script" run --ensure -- sh -c 'echo "$GHOSTTY_VT_LIB_DIR"' 2>/dev/null)" = "$arm/lib"
    cp "$native/../manifest" "$arm/manifest"
    check "ARM lookup refuses a misplaced x64 manifest" \
        test "$(CARGO_BUILD_TARGET=$arm_target "$script" run -- sh -c 'echo "${GHOSTTY_VT_LIB_DIR:-none}"' 2>/dev/null)" = none
    reject_mismatched_target() {
        before=$(builds)
        ! "$script" run --ensure -- cargo build "$@" >/dev/null 2>&1 && test "$(builds)" = "$before"
    }
    check "cargo --target cannot override the cache target" reject_mismatched_target --target "$arm_target"
    check "cargo --target= cannot override the cache target" reject_mismatched_target "--target=$arm_target"
    exit "$failures"
) || failures=$((failures + 1))
"$script" clear 2>/dev/null
: >"$FAKE_LOG"

# env on a miss.
out=$("$script" env 2>"$scratch/err")
check "env prints nothing on a miss" test -z "$out"
check "env notes a miss in one line on stderr" test "$(wc -l <"$scratch/err" | tr -d ' ')" = 1

# run --ensure must give the same invocation the newly stored entry.
run_out=$("$script" run --ensure -- sh -c 'printf "%s|%s|%s" "${GHOSTTY_VT_LIB_DIR:-none}" "${GHOSTTY_VT_LIB_SHA256:-none}" "${GHOSTTY_VT_INCLUDE_DIR:-none}"' 2>"$scratch/run.err") || run_out=failed
check "run --ensure builds once on a miss" test "$(builds)" = 1
check "run --ensure passes the new entry to its command" \
    test "$run_out" = "$root/$base/lib|$(sed -n 's/^sha256=//p' "$root/$base/manifest" 2>/dev/null)|$root/$base/include"
check "run --ensure turns the miss into an env hit" test -n "$("$script" env 2>/dev/null)"
check "run --ensure removes its staging directory" test "$(staging)" = 0
check "run --ensure reuses a hit" sh -c "'$script' run --ensure -- true >/dev/null 2>&1 && test \$(wc -l <'$FAKE_LOG') = 1"
check "run --ensure propagates ensure failure without running the command" \
    sh -c "! GHOSTTY_VT_CPU=fail FAKE_FAIL=1 '$script' run --ensure -- touch '$scratch/ran' >/dev/null 2>&1 && test ! -e '$scratch/ran'"
"$script" clear 2>/dev/null
: >"$FAKE_LOG"

# ensure stores, env then hits, and the assignments evaluate.
out=$("$script" ensure 2>/dev/null)
check "ensure builds once" test "$(builds)" = 1
check "ensure prints the assignments" test -n "$out"
assignments_name_the_entry() (
    eval "$out"
    test "$GHOSTTY_VT_LIB_DIR" = "$root/$base/lib" &&
        test -f "$GHOSTTY_VT_LIB_DIR/libghostty-vt.a" &&
        test -f "$GHOSTTY_VT_INCLUDE_DIR/ghostty/vt.h" &&
        test "$GHOSTTY_VT_LIB_SHA256" = "$(sha256sum "$GHOSTTY_VT_LIB_DIR/libghostty-vt.a" | cut -d ' ' -f 1)"
)
check "the assignments name the stored library and its sha256" assignments_name_the_entry
check "env hits after ensure" test "$("$script" env 2>/dev/null)" = "$out"
check "ensure hits without building again" sh -c "'$script' ensure >/dev/null 2>&1 && test \$(wc -l <'$FAKE_LOG') = 1"
check "with no Zig a warm cache still hits" \
    test "$(env -u ZIG PATH="$scratch/fake:/usr/bin:/bin" "$script" env 2>/dev/null)" = "$out"
check "the manifest records the inputs" grep -q '^cpu=baseline$' "$root/$base/manifest"

# A miss after an earlier eval takes the old assignments back.
cpu_out=$(
    eval "$out"
    GHOSTTY_VT_CPU=x86_64_v3 "$script" env 2>/dev/null
)
check "env on a miss unsets the assignments it made" \
    test "$cpu_out" = "unset GHOSTTY_VT_LIB_DIR GHOSTTY_VT_LIB_SHA256 GHOSTTY_VT_INCLUDE_DIR"
check "env on a miss keeps a GHOSTTY_VT_LIB_DIR set by hand" \
    test -z "$(GHOSTTY_VT_LIB_DIR=/opt/vt GHOSTTY_VT_CPU=x86_64_v3 "$script" env 2>/dev/null)"
check "ensure on a miss builds without the old assignments" sh -c "
    eval \"\$1\"
    GHOSTTY_VT_CPU=x86_64_v3 '$script' ensure >/dev/null 2>&1 && test \"\$(tail -n 1 '$FAKE_LOG')\" = none
" - "$out"
check "a changed input is a second entry" test "$(entries)" = 2

# run checks the current inputs for every command, where a shell that
# evaluated env keeps the library of the inputs it saw.
show='printf "%s|%s|%s\n" "${GHOSTTY_VT_LIB_DIR:-none}" "${GHOSTTY_VT_LIB_SHA256:-none}" "${GHOSTTY_VT_INCLUDE_DIR:-none}"'
check "run gives the command the stored entry's assignments" \
    test "$("$script" run -- sh -c "$show" 2>/dev/null)" = \
    "$root/$base/lib|$(sed -n 's/^sha256=//p' "$root/$base/manifest")|$root/$base/include"
check "run leaves the calling shell's variables alone" \
    test -z "$("$script" run -- true 2>/dev/null; printf '%s' "${GHOSTTY_VT_LIB_DIR:-}")"
write_lock 0.9.1+ghostty-vt.1.0.2 c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
stale_shell() (
    eval "$out"
    "$@"
)
check "a shell that evaluated env before the input changed still names the old library" \
    test "$(stale_shell sh -c "$show")" = "$root/$base/lib|$(sed -n 's/^sha256=//p' "$root/$base/manifest")|$root/$base/include"
check "run after the input changed gives a stale shell's command no library" \
    test "$(stale_shell "$script" run -- sh -c "$show" 2>/dev/null)" = "none|none|none"
check "run on a miss keeps a GHOSTTY_VT_LIB_DIR set by hand" \
    test "$(GHOSTTY_VT_LIB_DIR=/opt/vt "$script" run -- sh -c 'echo $GHOSTTY_VT_LIB_DIR' 2>/dev/null)" = /opt/vt
check "run on a miss notes it on stderr" sh -c "'$script' run -- true 2>&1 | grep -q 'has no'"
"$script" ensure >/dev/null 2>&1
newkey=$(key)
check "the changed input has its own entry" test "$newkey" != "$base"
check "run after the input changed gives a stale shell's command the new entry" \
    test "$(stale_shell "$script" run -- sh -c 'echo $GHOSTTY_VT_LIB_DIR' 2>/dev/null)" = "$root/$newkey/lib"
write_lock 0.9.0+ghostty-vt.1.0.1 c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66
check "run passes arguments with spaces and quotes through intact" \
    test "$("$script" run -- printf '%s|' 'a b' "it's" '' '$HOME  *' 2>/dev/null)" = "a b|it's||\$HOME  *|"
check "run passes the command's exit status through" sh -c "'$script' run -- sh -c 'exit 7' 2>/dev/null; test \$? = 7"
check "run fails when the command is not found" sh -c "'$script' run -- no-such-command-here 2>/dev/null; test \$? = 127"
check "run takes --kache before the separator only" \
    test "$("$script" run --kache -- echo --kache 2>/dev/null | tail -n 1)" = --kache
check "run without -- prints usage and fails" sh -c "'$script' run true 2>&1 >/dev/null | grep -q 'run  '; ! '$script' run true >/dev/null 2>&1"
check "run without a command prints usage and fails" sh -c "! '$script' run -- >/dev/null 2>&1"
check "run without a command exits 2" sh -c "'$script' run -- >/dev/null 2>&1; test \$? = 2"
check "-- with another subcommand fails" sh -c "! '$script' env -- true >/dev/null 2>&1"

# A cold local install builds once and both installs receive the stored entry.
"$script" clear 2>/dev/null
: >"$FAKE_LOG"
: >"$FAKE_INSTALL_LOG"
cp "$here/scripts/install-local.sh" "$here/scripts/install_local.py" "$here/scripts/release_ownership.py" "$repo/scripts/"
cat >"$repo/Cargo.toml" <<'EOF'
[workspace.package]
version = "1.2.3"
EOF
mkdir -p "$repo/packaging/linux"
app=io.github.zzwong.RexOx
cp "$here/packaging/linux/$app.desktop" "$repo/packaging/linux/"
cp -R "$here/packaging/linux/icons" "$repo/packaging/linux/"
legacy_svg="$here/scripts/fixtures/legacy-rex-ox.svg"
old_icons="$scratch/data/icons/hicolor/scalable/apps"
install -Dm644 "$legacy_svg" "$old_icons/$app.svg"
install_local() {
    HOME="$scratch" XDG_DATA_HOME="$1" CARGO_INSTALL_ROOT="$1 cargo root" sh "$repo/scripts/install-local.sh" >"$scratch/install.out" 2>&1
}
check "install-local succeeds with a cold cache" install_local "$scratch/data"
check "install-local builds the library once" test "$(builds)" = 1
check "both cargo installs receive the stored library" \
    test "$(grep -Fc "|$root/$base/lib" "$FAKE_INSTALL_LOG")" = 2
check "install-local writes the desktop entry" test -f "$scratch/data/applications/$app.desktop"
receipt=.rex-ox-install-v1.json
check "install-local records both roots" cmp "$scratch/data cargo root/bin/$receipt" "$scratch/data/$receipt"
check "install-local can reinstall its own files" install_local "$scratch/data"

failed_data="$scratch/failed-data"
check "install-local reports a failed Cargo install" sh -c \
    '! HOME="$1" XDG_DATA_HOME="$2" CARGO_INSTALL_ROOT="$2 cargo root" FAKE_INSTALL_FAIL=rex-tui sh "$3"' \
    sh "$scratch" "$failed_data" "$repo/scripts/install-local.sh"
check "a failed Cargo install has no bin receipt" test ! -e "$failed_data cargo root/bin/$receipt"
check "a failed Cargo install has no data receipt" test ! -e "$failed_data/$receipt"
for size in 16 24 32 48 64 128 256 512; do
    icon="icons/hicolor/${size}x${size}/apps/$app.png"
    check "install-local writes the ${size}x${size} icon" \
        cmp "$repo/packaging/linux/$icon" "$scratch/data/$icon"
done
check "install-local removes the old RexOx SVG" test ! -e "$old_icons/$app.svg"

custom_data="$scratch/custom-data"
custom_icons="$custom_data/icons/hicolor/scalable/apps"
printf '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>\n' > "$scratch/custom.svg"
install -Dm644 "$scratch/custom.svg" "$custom_icons/$app.svg"
check "install-local succeeds with custom SVGs" install_local "$custom_data"
check "install-local keeps a custom RexOx SVG on first install" cmp "$scratch/custom.svg" "$custom_icons/$app.svg"
check "install-local reports preserved icons in one line" \
    test "$(grep '^note: kept custom icons' "$scratch/install.out")" = "note: kept custom icons in $custom_data/icons/hicolor"

symlink_data="$scratch/symlink-data"
symlink_icon="$symlink_data/icons/hicolor/scalable/apps/$app.svg"
cp "$legacy_svg" "$scratch/linked.svg"
mkdir -p "${symlink_icon%/*}"
ln -s "$scratch/linked.svg" "$symlink_icon"
check "install-local succeeds with a legacy icon symlink" install_local "$symlink_data"
check "install-local keeps a symlink to an unmodified legacy SVG" \
    test "$(readlink "$symlink_icon")" = "$scratch/linked.svg"
check "install-local leaves the symlink target unchanged" cmp "$legacy_svg" "$scratch/linked.svg"

blocked_data="$scratch/blocked-data"
blocked_icon="$blocked_data/icons/hicolor/512x512/apps/$app.png"
prior_svg="$blocked_data/icons/hicolor/scalable/apps/$app.svg"
install -Dm644 "$legacy_svg" "$prior_svg"
mkdir -p "$blocked_icon"
: >"$FAKE_INSTALL_LOG"
reject_icon_directory() {
    ! install_local "$blocked_data" && grep -Fq "$blocked_icon" "$scratch/install.out"
}
check "install-local rejects a directory at the icon destination" reject_icon_directory
check "install-local does not run cargo install when an icon destination is blocked" test ! -s "$FAKE_INSTALL_LOG"
check "install-local keeps the prior SVG" cmp "$legacy_svg" "$prior_svg"
check "install-local does not write other PNGs" test ! -e "$blocked_data/icons/hicolor/16x16/apps/$app.png"
check "install-local keeps the icon destination directory" test -d "$blocked_icon"
check "install-local does not copy into the icon destination directory" test ! -e "$blocked_icon/$app.png"

# store keeps what an ordinary build in the checkout made.
"$script" clear 2>/dev/null
: >"$FAKE_LOG"
check "store refuses after a build that linked a stored library" \
    sh -c "! GHOSTTY_VT_LIB_DIR=/opt/vt '$script' store >/dev/null 2>&1"
stored_out=$("$script" store 2>/dev/null)
check "store on a miss stores the checkout's library" test "$(entries)" = 1
check "store reads the checkout's own target directory" test -f "$repo/target/debug/build/ghostty-vt-sys-0123456789abcdef/out/zig-out/lib/libghostty-vt.a"
check "store prints the assignments ensure would" test "$stored_out" = "$("$script" ensure 2>/dev/null)"
check "store on a hit runs no cargo" sh -c "'$script' store >/dev/null 2>&1 && test \$(wc -l <'$FAKE_LOG') = 1"
rm -rf "$repo/target"

# The concurrent-store race: two stores of one key, one entry, no staging
# directory left. First with flock, where the second waits and reuses.
"$script" clear 2>/dev/null
: >"$FAKE_LOG"
FAKE_DELAY=2 "$script" ensure >"$scratch/a" 2>/dev/null &
first=$!
FAKE_DELAY=2 "$script" ensure >"$scratch/b" 2>/dev/null &
second=$!
check "two concurrent ensures succeed" wait_both "$first" "$second"
check "with flock one of them builds" test "$(builds)" = 1
check "both print the same assignments" cmp -s "$scratch/a" "$scratch/b"
check "one entry is stored" test "$(entries)" = 1
check "no staging directory is left" test "$(staging)" = 0

# Without flock both build, and the rename decides.
mkdir "$scratch/noflock"
for tool in awk basename cat cmp cp cut date dirname du find git grep head mkdir mktemp mv paste rm rustc sed sh sha256sum sleep tail tr wc; do
    found=$(command -v "$tool") && ln -s "$found" "$scratch/noflock/$tool"
done
ln -s "$scratch/fake/cargo" "$scratch/noflock/cargo"
"$script" clear 2>/dev/null
: >"$FAKE_LOG"
PATH=$scratch/noflock FAKE_DELAY=2 "$script" ensure >"$scratch/a" 2>"$scratch/a.err" &
first=$!
PATH=$scratch/noflock FAKE_DELAY=2 "$script" ensure >"$scratch/b" 2>"$scratch/b.err" &
second=$!
check "without flock two concurrent ensures succeed" wait_both "$first" "$second"
check "without flock both build" test "$(builds)" = 2
check "without flock one keeps the other's entry" grep -q 'stored .* first; using it' "$scratch/a.err" "$scratch/b.err"
check "without flock both print the same assignments" cmp -s "$scratch/a" "$scratch/b"
check "without flock one entry is stored" test "$(entries)" = 1
check "without flock no staging directory is left" test "$(staging)" = 0

# A build killed mid-way leaves no entry env would hand out, and the next
# ensure, holding the lock, removes its staging directory.
"$script" clear 2>/dev/null
FAKE_DELAY=30 setsid "$script" ensure >/dev/null 2>&1 &
victim=$!
# Kill only once the build has made its staging directory; a fixed sleep
# loses that race on a busy runner.
for _ in $(seq 100); do test "$(staging)" = 1 && break; sleep 0.1; done
kill -KILL -- "-$victim" 2>/dev/null || kill -KILL "$victim"
wait "$victim" 2>/dev/null || true
check "a killed build leaves its staging directory" test "$(staging)" = 1
check "env does not hand out a killed build" test -z "$("$script" env 2>/dev/null)"
check "the next ensure stores the entry" test -n "$("$script" ensure 2>/dev/null)"
check "the next ensure removes the dead staging directory" test "$(staging)" = 0
"$script" clear 2>/dev/null
check "clear removes the cache" test ! -e "$root"

# run --ensure --kache installs both and uses Kache for the library build.
export XDG_CACHE_HOME="$scratch/run kache"
run_kache=$("$script" run --ensure --kache -- sh -c 'printf "%s|%s" "${RUSTC_WRAPPER:-none}" "${GHOSTTY_VT_LIB_DIR:-none}"' 2>/dev/null) || run_kache=failed
run_tools=$XDG_CACHE_HOME/rex-ox/tools/kache/0.21.0/x86_64-unknown-linux-gnu/bin/kache
check "run --ensure --kache installs Kache and passes it to the command" \
    test "$run_kache" = "$run_tools|$XDG_CACHE_HOME/rex-ox/ghostty-vt/$base/lib"
check "run --ensure --kache builds the library through Kache" test "$(tail -n 1 "$FAKE_WRAPPER_LOG")" = "$run_tools"
: >"$FAKE_KACHE_LOG"

# Kache, in a cache home without a quote, which its policy cannot name.
export XDG_CACHE_HOME="$scratch/kache home"
tools=$XDG_CACHE_HOME/rex-ox/tools/kache/0.21.0
check "env --kache sets no RUSTC_WRAPPER before Kache is installed" \
    sh -c "! '$script' env --kache 2>/dev/null | grep -q RUSTC_WRAPPER"
FAKE_DELAY=2 "$script" ensure --kache >"$scratch/a" 2>/dev/null &
first=$!
FAKE_DELAY=2 "$script" ensure --kache >"$scratch/b" 2>/dev/null &
second=$!
check "two concurrent ensure --kache succeed" wait_both "$first" "$second"
check "Kache is installed once" test "$(wc -l <"$FAKE_KACHE_LOG" | tr -d ' ')" = 1
check "Kache is installed at the pinned version for the host" \
    grep -q -- '--version 0.21.0 --target x86_64-unknown-linux-gnu' "$FAKE_KACHE_LOG"
check "both print the same assignments with --kache" cmp -s "$scratch/a" "$scratch/b"
check "no Kache staging directory is left" test -z "$(find "$tools" -name '.tmp-*')"
kache_assignments() (
    eval "$(cat "$scratch/a")"
    test "$RUSTC_WRAPPER" = "$tools/x86_64-unknown-linux-gnu/bin/kache" &&
        test -z "$KACHE_HOST_CONFIG" &&
        grep -qxF "local_store = '$XDG_CACHE_HOME/rex-ox/kache/store'" "$KACHE_CONFIG" &&
        grep -qxF "runtime_dir = '$XDG_CACHE_HOME/rex-ox/kache/runtime'" "$KACHE_CONFIG" &&
        grep -qxF "ignore_env = true" "$KACHE_CONFIG" &&
        grep -qxF "scheduler = false" "$KACHE_CONFIG" &&
        test -f "$GHOSTTY_VT_LIB_DIR/libghostty-vt.a"
)
check "ensure --kache names Kache, the policy in the cache home, and the library" kache_assignments
check "the libghostty-vt build runs through Kache" \
    test "$(tail -n 1 "$FAKE_WRAPPER_LOG")" = "$tools/x86_64-unknown-linux-gnu/bin/kache"
check "env --kache prints what ensure --kache printed" \
    test "$("$script" env --kache 2>/dev/null)" = "$(cat "$scratch/a")"
off=$(
    eval "$(cat "$scratch/a")"
    "$script" env 2>/dev/null
)
takes_kache_back() { printf '%s\n' "$off" | grep -qx 'unset RUSTC_WRAPPER KACHE_CONFIG KACHE_HOST_CONFIG'; }
check "env without --kache takes the Kache assignments back" takes_kache_back
check "env without --kache keeps a RUSTC_WRAPPER set by hand" \
    sh -c "! RUSTC_WRAPPER=/usr/bin/sccache '$script' env 2>/dev/null | grep -q RUSTC_WRAPPER"
refuses_quote() { ! XDG_CACHE_HOME="$scratch/q'uote" "$script" ensure --kache >/dev/null 2>&1; }
check "ensure --kache refuses a cache home its policy cannot name" refuses_quote
check "the refused cache home gets no Kache install" test "$(wc -l <"$FAKE_KACHE_LOG" | tr -d ' ')" = 1

if [ "${1:-}" = --cargo ]; then
    # The real build script, given an archive that is not the one whose
    # sha256 the cache printed, must stop the build.
    unset CARGO_BUILD_TARGET ZIG
    PATH=$(printf '%s' "$PATH" | sed "s|^$scratch/fake:||")
    real=$(XDG_CACHE_HOME=$scratch/real "$here/scripts/build-cache.sh" status | sed -n 's/^key: *\([0-9a-f]*\).*/\1/p')
    entry=$scratch/real/rex-ox/ghostty-vt/$real
    mkdir -p "$entry/lib" "$entry/include/ghostty"
    echo original >"$scratch/original"
    printf 'target=%s\nsha256=%s\n' "$(rustc -vV | awk '/^host: / {print $2}')" \
        "$(sha256sum "$scratch/original" | cut -d ' ' -f 1)" >"$entry/manifest"
    echo tampered >"$entry/lib/libghostty-vt.a"
    echo '/* vt */' >"$entry/include/ghostty/vt.h"
    if (
        eval "$(XDG_CACHE_HOME=$scratch/real "$here/scripts/build-cache.sh" env)"
        cd "$here"
        CARGO_TARGET_DIR=$scratch/target cargo build --locked -p ghostty-vt-sys >"$scratch/build.log" 2>&1
    ); then
        fail "the build refuses an archive with another sha256"
    elif grep -q 'does not match GHOSTTY_VT_LIB_SHA256' "$scratch/build.log"; then
        pass "the build refuses an archive with another sha256"
    else
        cat "$scratch/build.log"
        fail "the build refuses an archive with another sha256 (it failed for another reason)"
    fi
fi

if [ "$failures" -ne 0 ]; then
    printf '%s failed\n' "$failures"
    exit 1
fi
echo "all passed"
