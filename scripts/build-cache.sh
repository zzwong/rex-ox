#!/bin/sh
# Keeps the Zig build of libghostty-vt in a per-user cache, so that a fresh
# worktree links the stored library instead of spending two minutes in
# ghostty-vt-sys's build script, and with --kache, puts Kache in front of
# rustc. It prints shell assignments for an interactive shell, or runs one
# command with them:
#
#   eval "$(scripts/build-cache.sh ensure)"           # libghostty-vt
#   eval "$(scripts/build-cache.sh ensure --kache)"   # and Kache
#   scripts/build-cache.sh run [--ensure] [--kache] -- cargo build --locked
#
#   env     print the assignments for what is already stored
#   run     env's assignments for one command; --ensure builds missing entries
#           first. Inputs are checked each time; scripts should use this, because a
#           shell that evaluated env keeps its library after an input moves
#   ensure  build, install and store what is missing first
#   store   after a build here, store the library that build made
#   status  show the key, its inputs and what is stored
#   cache-info  print key and path as key=value lines without building
#   clear   delete every stored libghostty-vt
#
# Set CARGO_BUILD_TARGET before invoking the cache for a cross-build. A
# direct cargo command's --target must agree with it (or the default host).
#
# --kache sets RUSTC_WRAPPER to Kache 0.21.0 under scripts/kache.toml's
# policy; without it, env and ensure take back what a --kache run set.
#
# An entry is keyed by everything that reaches the Zig build, so a changed
# input is a different entry and never a stale library.
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
# A relative XDG_CACHE_HOME is invalid by the XDG spec and would move with
# the working directory.
case ${XDG_CACHE_HOME:-} in
/*) cache_home=$XDG_CACHE_HOME ;;
*) cache_home=$HOME/.cache ;;
esac
root=$cache_home/rex-ox/ghostty-vt
# Hashed into every key: a change to the entry layout or to what the key
# covers must not reuse entries stored under the old rules.
layout=1
kache_version=0.21.0
tools=$cache_home/rex-ox/tools/kache
stage=
kstage=

note() { printf 'build-cache: %s\n' "$*" >&2; }
die() {
    note "$@"
    exit 1
}

cleanup() {
    [ -z "$stage" ] || rm -rf "$stage"
    [ -z "$kstage" ] || rm -rf "$kstage"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Single quotes survive any path, including spaces, quotes and dollars.
quote() {
    printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$@" | cut -d ' ' -f 1
    else
        shasum -a 256 "$@" | cut -d ' ' -f 1
    fi
}

# Prints "version source checksum" of ghostty-vt-sys in Cargo.lock.
lock_entry() {
    awk '
        /^\[\[package\]\]/ {
            if (name == "ghostty-vt-sys") exit
            name = version = source = checksum = ""
        }
        /^name = / { name = $3 }
        /^version = / { version = $3 }
        /^source = / { source = $3 }
        /^checksum = / { checksum = $3 }
        { gsub(/"/, "", name); gsub(/"/, "", version); gsub(/"/, "", source); gsub(/"/, "", checksum) }
        END { if (name == "ghostty-vt-sys") print version, source, checksum }
    ' "$here/Cargo.lock"
}

# Prints one digest of every file's path and bytes under directory $1.
vendor_digest() {
    (
        cd "$1" &&
            find . -type f | LC_ALL=C sort | while IFS= read -r file; do
                printf '%s  %s\n' "$(sha256 "$file")" "$file"
            done
    ) | sha256
}

# Finds the Zig the build script would run, in its order: ZIG, then a `zig`
# of the pinned series on PATH, then mise. With none, the version mise.toml
# pins stands in for it: that is the Zig a build here would use, and it lets
# a warm cache serve a machine that has no Zig at all.
resolve_zig() {
    zig_bin=
    zig_version=
    pin=$(sed -n 's/^zig *= *"\([^"]*\)".*/\1/p' "$here/mise.toml" 2>/dev/null | head -n 1)
    if [ -n "${ZIG:-}" ]; then
        zig_version=$("$ZIG" version 2>/dev/null) || {
            why="ZIG=$ZIG does not run"
            return 1
        }
        zig_bin=$ZIG
        return 0
    fi
    if [ -n "$pin" ]; then
        series=${pin%.*}.
        if found=$(command -v zig 2>/dev/null) && version=$("$found" version 2>/dev/null); then
            case $version in
            "$series"*)
                zig_bin=$found
                zig_version=$version
                return 0
                ;;
            esac
        fi
    fi
    if command -v mise >/dev/null 2>&1 && found=$(cd "$here" && mise which zig 2>/dev/null) &&
        [ -n "$found" ] && version=$("$found" version 2>/dev/null); then
        zig_bin=$found
        zig_version=$version
        return 0
    fi
    [ -n "$pin" ] || {
        why="no Zig found, and mise.toml pins none"
        return 1
    }
    zig_version=$pin
}

# Sets key, inputs and entry, or why and a failure when the cache does not
# apply to this build.
compute_key() {
    why=
    fields=$(lock_entry)
    read -r sys_version sys_source sys_checksum <<EOF
$fields
EOF
    case $sys_source in
    registry+*)
        [ -n "$sys_checksum" ] || {
            why="Cargo.lock has no checksum for ghostty-vt-sys"
            return 1
        }
        ;;
    '')
        # Cargo.lock records no checksum for a path crate, so the vendored
        # files stand in for it: GHOSTTY.lock names the library release and
        # its tarballs, and build.rs the Zig flags.
        [ -n "$sys_version" ] && [ -f "$here/vendor/ghostty-vt-sys/GHOSTTY.lock" ] || {
            why="Cargo.lock has no ghostty-vt-sys from a registry or vendor/ghostty-vt-sys"
            return 1
        }
        sys_checksum=vendor:$(vendor_digest "$here/vendor/ghostty-vt-sys")
        ;;
    *)
        why="Cargo.lock has no ghostty-vt-sys from a registry or vendor/ghostty-vt-sys"
        return 1
        ;;
    esac
    # These replace the pinned source or Zig's standard library, which the
    # Cargo.lock checksum then no longer describes. GHOSTTY_VT_FROM_SOURCE
    # would also take precedence over GHOSTTY_VT_LIB_DIR.
    for name in GHOSTTY_SOURCE_DIR GHOSTTY_ZIG_SYSTEM_DIR ZIG_LIB_DIR; do
        eval "value=\${$name:-}"
        [ -z "$value" ] || {
            why="$name is set"
            return 1
        }
    done
    case ${GHOSTTY_VT_FROM_SOURCE:-0} in
    0 | '') ;;
    *)
        why="GHOSTTY_VT_FROM_SOURCE is set"
        return 1
        ;;
    esac

    target=$(build_target)
    [ -n "$target" ] || {
        why="rustc -vV names no host"
        return 1
    }
    # The Apple and Windows targets link a prebuilt release with no Zig, and
    # ghostty-vt-sys names their archive differently.
    case $target in
    *-linux-*) ;;
    *)
        why="$target links a prebuilt libghostty-vt, not a Zig build"
        return 1
        ;;
    esac
    cpu=${GHOSTTY_VT_CPU-baseline}
    resolve_zig || return 1

    # The checksum covers the crate's build script, so the Zig flags it
    # passes, and its GHOSTTY.lock, so the source and dependency tarballs.
    inputs=$(printf 'layout=%s\nghostty-vt-sys=%s\nchecksum=%s\nzig=%s\ntarget=%s\ncpu=%s' \
        "$layout" "$sys_version" "$sys_checksum" "$zig_version" "$target" "$cpu")
    key=$(printf '%s\n' "$inputs" | sha256 | cut -c 1-32)
    entry=$root/$key
}

build_target() {
    if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
        printf '%s\n' "$CARGO_BUILD_TARGET"
    else
        (cd "$here" && rustc -vV 2>/dev/null) | sed -n 's/^host: //p'
    fi
}

check_cargo_target() {
    # Cargo's CLI overrides its environment, but ensure/store are separate
    # cargo runs. They must never look up a different target's archive.
    [ "${1##*/}" = cargo ] || return 0
    shift
    while [ $# -gt 0 ]; do
        case $1 in
        --) break ;;
        --target) shift; [ $# -gt 0 ] || die 'cargo --target needs a value'; requested=$1 ;;
        --target=*) requested=${1#*=} ;;
        *) shift; continue ;;
        esac
        [ -n "$requested" ] && [ "$requested" = "$(build_target)" ] ||
            die "cargo --target $requested does not match the cache target; set CARGO_BUILD_TARGET before running the cache"
        shift
    done
}

stored() {
    [ -f "$entry/manifest" ] && [ -f "$entry/lib/libghostty-vt.a" ] &&
        grep -qxF "target=$target" "$entry/manifest"
}

print_exports() {
    sha=$(sed -n 's/^sha256=//p' "$entry/manifest")
    printf 'export GHOSTTY_VT_LIB_DIR=%s\n' "$(quote "$entry/lib")"
    printf 'export GHOSTTY_VT_LIB_SHA256=%s\n' "$sha"
    printf 'export GHOSTTY_VT_INCLUDE_DIR=%s\n' "$(quote "$entry/include")"
}

# Takes back assignments an earlier eval made from this cache, which would
# otherwise keep linking the old key's library after an input changed. A
# GHOSTTY_VT_LIB_DIR that points anywhere else was set by hand and is kept.
print_unset() {
    case ${GHOSTTY_VT_LIB_DIR:-} in
    "$root"/*) printf 'unset GHOSTTY_VT_LIB_DIR GHOSTTY_VT_LIB_SHA256 GHOSTTY_VT_INCLUDE_DIR\n' ;;
    esac
}

cmd_env() {
    if ! compute_key; then
        note "libghostty-vt cache not used: $why"
        print_unset
    elif stored; then
        print_exports
    else
        note "libghostty-vt cache has no $key; store after the build keeps the one it makes"
        print_unset
    fi
}

# Takes the key's lock and a staging directory, or returns 1 when another
# build stored the key meanwhile. flock releases the lock when its holder
# dies, so a killed build never leaves it held. Without flock, concurrent
# builds of one key both run and the rename in publish picks one.
begin_store() {
    mkdir -p "$root" || die "cannot create $root"
    if command -v flock >/dev/null 2>&1; then
        exec 9>"$root/.lock-$key"
        if ! flock -n 9; then
            note "waiting for another build of libghostty-vt $key"
            flock 9
        fi
        # Holding the lock, any staging directory of this key is a dead
        # build's.
        rm -rf "$root/.tmp-$key".*
        if stored; then
            return 1
        fi
    fi
    stage=$(mktemp -d "$root/.tmp-$key.XXXXXX") || die "cannot create a staging directory in $root"
}

# The OUT_DIR of ghostty-vt-sys's build script in cargo's JSON messages.
# A registry package ID ends in #ghostty-vt-sys@VERSION, and a path package
# ID in /ghostty-vt-sys#VERSION.
out_dir() {
    printf '%s\n' "$1" |
        grep '"reason":"build-script-executed"' |
        grep -E '"package_id":"[^"]*(#ghostty-vt-sys@|/ghostty-vt-sys#)' |
        sed -n 's/.*"out_dir":"\([^"]*\)".*/\1/p' |
        tail -n 1
}

# Copies the Zig output in OUT_DIR $1 into the staging directory and renames
# it into place as the key's entry.
publish() {
    zig_out=$1/zig-out
    [ -f "$zig_out/lib/libghostty-vt.a" ] && [ -f "$zig_out/include/ghostty/vt.h" ] ||
        die "the build left no Zig output in ${1:-its OUT_DIR}"
    mkdir "$stage/entry" "$stage/entry/lib"
    cp "$zig_out/lib/libghostty-vt.a" "$stage/entry/lib/"
    cp -R "$zig_out/include" "$stage/entry/include"
    commit=$(git -C "$here" rev-parse HEAD 2>/dev/null) || commit=unknown
    {
        printf '%s\n' "$inputs"
        printf 'key=%s\n' "$key"
        printf 'sha256=%s\n' "$(sha256 "$stage/entry/lib/libghostty-vt.a")"
        printf 'built=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
        printf 'zig_path=%s\n' "${zig_bin:-unknown}"
        printf 'commit=%s\n' "$commit"
    } >"$stage/entry/manifest"

    # rename(2) is atomic, so env sees either no entry or a whole one, and it
    # refuses to replace a non-empty directory, so the first build to finish
    # keeps its entry.
    if mv -T "$stage/entry" "$entry" 2>/dev/null; then
        note "stored libghostty-vt in $entry"
    elif stored; then
        note "another build stored $key first; using it"
    else
        die "$entry exists but is incomplete; scripts/build-cache.sh clear removes it"
    fi
}

cmd_ensure() {
    if ! compute_key; then
        note "libghostty-vt cache not used: $why"
        print_unset
        return 0
    fi
    if stored; then
        print_exports
        return 0
    fi
    [ -n "$zig_bin" ] ||
        die "building libghostty-vt needs Zig $zig_version: set ZIG to its binary, or run mise install"
    if begin_store; then
        note "building libghostty-vt $sys_version with Zig $zig_version for $target, cpu $cpu"
        # A private target directory makes the build script run now, with
        # this Zig and none of the overrides, rather than reuse an earlier
        # run's output. Closing the lock descriptors keeps a daemon the
        # build leaves behind, such as Kache's, from holding a lock.
        json=$(
            cd "$here"
            unset GHOSTTY_VT_LIB_DIR GHOSTTY_VT_LIB_SHA256 GHOSTTY_VT_INCLUDE_DIR
            ZIG=$zig_bin CARGO_TARGET_DIR=$stage/target CARGO_BUILD_BUILD_DIR=$stage/target \
                exec cargo build --locked -p ghostty-vt-sys --message-format=json-render-diagnostics 8>&- 9>&-
        ) || die "cargo build -p ghostty-vt-sys failed"
        publish "$(out_dir "$json")"
    fi
    print_exports
}

# Stores the library that an ordinary build in this checkout made, so that
# the first build on a machine runs Zig alongside the Rust crates rather
# than before them. The cargo run below is a no-op when it follows that
# build in the same environment: cargo replays the build script's output,
# OUT_DIR included, and reruns the script only if an input changed.
cmd_store() {
    if ! compute_key; then
        note "libghostty-vt cache not used: $why"
        return 0
    fi
    if stored; then
        print_exports
        return 0
    fi
    [ -z "${GHOSTTY_VT_LIB_DIR:-}" ] ||
        die "GHOSTTY_VT_LIB_DIR is set, so a build here ran no Zig to store"
    [ -n "$zig_bin" ] ||
        die "no Zig $zig_version here, so a build here ran no Zig to store"
    if begin_store; then
        json=$(
            cd "$here"
            exec cargo build --locked -p ghostty-vt-sys --message-format=json-render-diagnostics 8>&- 9>&-
        ) || die "cargo build -p ghostty-vt-sys failed"
        publish "$(out_dir "$json")"
    fi
    print_exports
}

cmd_status() {
    printf 'cache:  %s\n' "$root"
    if compute_key; then
        printf 'key:    %s (%s)\n' "$key" "$(if stored; then echo stored; else echo not stored; fi)"
        printf '%s\n' "$inputs" | sed 's/^/        /'
    else
        printf 'not used: %s\n' "$why"
    fi
    [ -d "$root" ] || return 0
    for dir in "$root"/*/; do
        [ -f "$dir/manifest" ] || continue
        printf '%s  %s  %s\n' "$(du -sh "$dir" | cut -f 1)" "$(basename "$dir")" \
            "$(grep -E '^(ghostty-vt-sys|zig|target|cpu|built)=' "$dir/manifest" | paste -sd ' ' -)"
    done
    for dir in "$root"/.tmp-*; do
        [ -e "$dir" ] || continue
        printf 'staging: %s (a build in progress, or one that was killed)\n' "$dir"
    done
}

cmd_cache_info() {
    compute_key || die "libghostty-vt cache not used: $why"
    case $entry in
    *'
'*) die 'cannot print a cache path containing a newline' ;;
    esac
    printf 'key=%s\npath=%s\n' "$key" "$entry"
}

cmd_clear() {
    case $root in
    */rex-ox/ghostty-vt) ;;
    *) die "refusing to remove $root" ;;
    esac
    rm -rf "$root"
    note "removed $root"
}

kache_paths() {
    host=$(cd "$here" && rustc -vV 2>/dev/null | sed -n 's/^host: //p') || true
    [ -n "$host" ] || die "rustc -vV names no host"
    kache_bin=$tools/$kache_version/$host/bin/kache
}

kache_installed() {
    [ -x "$kache_bin" ] && [ "$("$kache_bin" --version 2>/dev/null)" = "kache $kache_version" ]
}

# Installs the pinned Kache once per machine and host, the way cmd_ensure
# stores a library: under a lock, staged beside its place and renamed in.
kache_install() {
    dir=$tools/$kache_version
    mkdir -p "$dir"
    if command -v flock >/dev/null 2>&1; then
        exec 8>"$dir/.lock-$host"
        if ! flock -n 8; then
            note "waiting for another install of Kache $kache_version"
            flock 8
        fi
        rm -rf "$dir/.tmp-$host".*
        if kache_installed; then
            return 0
        fi
    fi
    kstage=$(mktemp -d "$dir/.tmp-$host.XXXXXX")
    note "installing Kache $kache_version for $host, once per machine"
    (
        cd "$here"
        unset RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER
        CARGO_TARGET_DIR=$kstage/target CARGO_BUILD_BUILD_DIR=$kstage/target \
            exec cargo install --locked --version "$kache_version" --target "$host" \
            --root "$kstage/install" kache 8>&- 9>&-
    ) >&2 || die "cargo install kache $kache_version failed"
    [ "$("$kstage/install/bin/kache" --version 2>/dev/null)" = "kache $kache_version" ] ||
        die "cargo install did not produce Kache $kache_version"
    if ! mv -T "$kstage/install" "$dir/$host" 2>/dev/null; then
        kache_installed || die "$dir/$host exists but holds no Kache $kache_version"
    fi
}

# Writes the policy where every worktree names the same file: Kache's
# daemon restarts when the file it was started with changes or disappears,
# and a worktree's copy disappears with the worktree. Kache expands only a
# leading ~/ in a path, so the copy puts the cache home in place of ~/.cache.
kache_config() {
    case $cache_home in
    *"'"* | *'
'*) die "Kache's policy cannot name a cache directory with a quote or newline: $cache_home" ;;
    esac
    escaped=$(printf '%s' "$cache_home" | sed 's/[\\|&]/\\&/g')
    text=$(sed "s|'~/\.cache/|'$escaped/|" "$here/scripts/kache.toml")
    config=$cache_home/rex-ox/kache/config/$(printf '%s\n' "$text" | sha256 | cut -c 1-16).toml
    [ -f "$config" ] && return 0
    mkdir -p "${config%/*}"
    tmp=$(mktemp "${config%/*}/.tmp.XXXXXX")
    printf '%s\n' "$text" >"$tmp"
    mv -f "$tmp" "$config"
}

kache_exports() {
    printf 'export RUSTC_WRAPPER=%s\n' "$(quote "$kache_bin")"
    printf 'export KACHE_CONFIG=%s\n' "$(quote "$config")"
    # An empty path turns off /etc/kache/config.toml, which would otherwise
    # fill in what the policy leaves unset.
    printf "export KACHE_HOST_CONFIG=''\n"
}

kache_unset() {
    case ${RUSTC_WRAPPER:-} in
    "$tools"/*) printf 'unset RUSTC_WRAPPER KACHE_CONFIG KACHE_HOST_CONFIG\n' ;;
    esac
}

kache_status() {
    kache_paths
    if kache_installed; then
        printf 'kache:  %s\n' "$kache_bin"
        kache_config
        printf 'policy: %s\n' "$config"
        store=$(sed -n "s|^local_store *= *'\(.*\)'.*|\1|p" "$config")
        if [ -n "$store" ] && [ -d "$store" ]; then
            printf 'store:  %s  %s\n' "$(du -sh "$store" | cut -f 1)" "$store"
        fi
    else
        printf 'kache:  Kache %s not installed; ensure --kache installs it\n' "$kache_version"
    fi
}

print_env() {
    if $kache; then
        kache_paths
        if kache_installed; then
            kache_config
            kache_exports
        else
            note "Kache $kache_version is not installed; scripts/build-cache.sh ensure --kache installs it"
            kache_unset
        fi
    else
        kache_unset
    fi
    cmd_env
}

print_ensure() {
    if $kache; then
        kache_paths
        kache_config
        kache_installed || kache_install
        kache_exports
        # The library build also benefits from the installed wrapper.
        eval "$(kache_exports)"
    else
        kache_unset
    fi
    cmd_ensure
}

usage() {
    sed -n '2,25s/^# \{0,1\}//p' "$0" >&2
    exit 2
}

command=
kache=false
ensure=false
while [ $# -gt 0 ]; do
    case $1 in
    --kache) kache=true ;;
    --ensure) ensure=true ;;
    --)
        [ "$command" = run ] || usage
        shift
        break
        ;;
    *)
        if [ -z "$command" ]; then command=$1; else usage; fi
        ;;
    esac
    shift
done

if $ensure && [ "$command" != run ]; then usage; fi

case $command in
env) print_env ;;
run)
    [ $# -gt 0 ] || usage
    check_cargo_target "$@"
    # The assignments apply to this process and so to the command it
    # becomes, and to no shell that outlives it.
    if $ensure; then
        assignments=$(
            # The command substitution owns the staging directory and lock.
            trap cleanup EXIT
            print_ensure
        )
        eval "$assignments"
    else
        eval "$(print_env)"
    fi
    exec "$@"
    ;;
ensure) print_ensure ;;
store) cmd_store ;;
cache-info) cmd_cache_info ;;
status)
    cmd_status
    kache_status
    ;;
clear) cmd_clear ;;
*) usage ;;
esac
