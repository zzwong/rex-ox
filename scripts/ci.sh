#!/bin/sh
# CI steps that are easier to read as shell. Running setup in the background
# lets downloads overlap cache restores on fresh hosted machines.
#
#   ci.sh scope              print the check scope, dependency and vendor
#                            replay decisions
#   ci.sh start NAME CMD...  run CMD in the background, logging to RUNNER_TEMP
#   ci.sh wait NAME...       print each job's log and return the first failure
#   ci.sh summary            print a Markdown table of every started job's result
#   ci.sh packages [scripts] install the GPUI build packages that are missing,
#                            or with scripts, only what the script suites need
#   ci.sh rust               install rustup if needed and the pinned toolchain
#   ci.sh vt-env             print the stored libghostty-vt's variables for
#                            GITHUB_ENV, or fail when none is stored
#   ci.sh vendor-mtimes      backdate vendor/ crates the cached target/ built
#   ci.sh prune-target       drop what the next run rebuilds before a save
#   ci.sh vendored           fail unless the build uses only the vendored
#                            copies of the patched crates
#   ci.sh verify-target-cache CACHE_HIT
#                            fail unless the cache service found the saved key
#   ci.sh cache-budget       read the main cache inventory and allow at most two generations
#   ci.sh target-key          hash Cargo inputs except workspace release numbers
#   ci.sh target-build-jobs MATCHED_KEY
#                            choose build jobs based on the target/ restore
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
jobs=${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ci-jobs

# OpenSSH runs the client's SSH tests. GPUI links the windowing, font and
# Vulkan libraries.
packages="build-essential clang cmake pkg-config openssh-client
libfontconfig-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev
libx11-dev libx11-xcb-dev libxcursor-dev libxi-dev libxcb1-dev
libssl-dev libzstd-dev libvulkan-dev mesa-vulkan-drivers libegl1"

cmd_scope() {
    case ${GITHUB_EVENT_NAME:-} in
    schedule)
        printf 'code=false\ndeps=true\nscope=advisories\nreplay=false\n'
        return
        ;;
    pull_request)
        # The merge commit's first parent is the base. Without renames, both
        # ends of a move must be allowed. Missing history and empty diffs run all checks.
        if git -C "$here" rev-parse --verify -q HEAD^2 >/dev/null &&
            changed=$(git -C "$here" -c core.quotePath=false diff --no-renames --name-only HEAD^1 HEAD --) &&
            [ -n "$changed" ]; then
            # The GUI reads the changelog as UTF-8 but only uses release headings.
            # Keep ordinary release notes on the docs, lab or TUI fast path.
            notes_only=0
            if [ -f "$here/CHANGELOG.md" ] && [ ! -L "$here/CHANGELOG.md" ] &&
                iconv -f UTF-8 -t UTF-8 "$here/CHANGELOG.md" >/dev/null &&
                git -C "$here" diff --quiet --text -G'^## ' HEAD^1 HEAD -- CHANGELOG.md; then
                notes_only=1
            fi
            printf '%s\n' "$changed" | awk -v notes_only="$notes_only" '
                /^docs\// || (/^[^\/".][^\/]*\.md$/ && ($0 != "CHANGELOG.md" || notes_only)) { next }
                { not_docs = 1 }
                !/^tools\/lab\// { not_lab = 1 }
                !/^crates\/tui\// { not_tui = 1 }
                # Manifests can change workspace feature unification without a
                # lockfile diff. Build scripts can also change what Cargo builds.
                /(^|\/)(Cargo\.toml|build\.rs)$/ { not_lab = not_tui = 1 }
                /(^|\/)Cargo\.toml$/ || /^(Cargo\.lock|deny\.toml|rust-toolchain\.toml|\.github\/workflows\/ci\.yml|scripts\/ci\.sh)$/ || /^\.cargo\// { deps = 1 }
                /^(vendor|patches)\// || /^(scripts\/(verify-vendor-replay|verify-vendor-example-match|test-vendor-replay)\.sh|\.github\/workflows\/ci\.yml)$/ { replay = 1 }
                END {
                    scope = !not_docs ? "docs" : !not_lab ? "lab" : !not_tui ? "tui" : "full"
                    code = scope == "tui" || scope == "full"
                    printf "code=%s\ndeps=%s\nscope=%s\nreplay=%s\n", code ? "true" : "false", code && deps ? "true" : "false", scope, replay ? "true" : "false"
                }'
            return
        fi
        ;;
    esac
    # Pushes also populate the shared cache and never take a narrow path.
    printf 'code=true\ndeps=true\nscope=full\nreplay=true\n'
}

# Cargo builds a registry copy of a vendored crate without its patches, and
# only warns when a version bump leaves a [patch.crates-io] entry unused.
# Read the feature-resolved graph rather than Cargo.lock, which also keeps
# optional dependencies that are never built and lists unused patches.
# CI sets CARGO_TERM_COLOR=always, which would color the (*) marker.
cmd_vendored() {
    cd "$here"
    root=$(pwd -P)
    tree=$(cargo tree --locked -q --color never -e all --workspace \
        --target x86_64-unknown-linux-gnu --target aarch64-unknown-linux-gnu \
        --prefix none -f '{p}')
    failed=0
    for manifest in vendor/*/Cargo.toml; do
        dir=${manifest%/Cargo.toml}
        name=$(sed -n '/^\[package\]/,/^\[/s/^name = "\(.*\)"/\1/p' "$manifest")
        version=$(sed -n '/^\[package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$manifest")
        printf '%s\n' "$tree" | awk -v name="$name" -v want="$name v$version ($root/$dir)" -v dir="$dir" '
            $1 == name && $2 ~ /^v[0-9]/ {
                sub(/ \(\*\)$/, "")
                if ($0 == want) found = 1
                else if (!seen[$0]++) { printf "ci.sh: %s is built without the patches in %s\n", $0, dir > "/dev/stderr"; bad = 1 }
            }
            END {
                if (!found) { printf "ci.sh: the build does not use %s; check its [patch.crates-io] entry\n", dir > "/dev/stderr"; bad = 1 }
                exit bad
            }' || failed=1
    done
    return "$failed"
}

cmd_start() {
    name=$1
    shift
    mkdir -p "$jobs"
    rm -f "$jobs/$name.status"
    # The step that starts the job must not wait on it, so the job keeps no
    # descriptor of the step's own output open.
    (
        start=$(date +%s)
        if "$@"; then status=0; else status=$?; fi
        printf '%s %s\n' "$status" "$(($(date +%s) - start))" >"$jobs/$name.status.tmp"
        mv "$jobs/$name.status.tmp" "$jobs/$name.status"
    ) </dev/null >"$jobs/$name.log" 2>&1 &
}

wait_one() {
    name=$1
    [ -f "$jobs/$name.log" ] || {
        echo "ci.sh: $name was never started" >&2
        return 1
    }
    waited=0
    while [ ! -f "$jobs/$name.status" ]; do
        sleep 1 || return
        waited=$((waited + 1))
        if [ $((waited % 30)) -eq 0 ]; then
            echo "ci.sh: still waiting for $name after ${waited}s; its log ends:"
            tail -n 3 "$jobs/$name.log" || return
        fi
    done
    read -r status seconds <"$jobs/$name.status" || return
    cat "$jobs/$name.log" || return
    echo "ci.sh: $name ran for ${seconds}s, and this step waited ${waited}s for it; exit status $status"
    return "$status"
}

cmd_wait() {
    result=0
    for job do
        if wait_one "$job"; then
            continue
        else
            wait_status=$?
            if [ "$result" -eq 0 ]; then
                result=$wait_status
            fi
        fi
    done
    return "$result"
}

# Reads only the status files, so it reports a job that a failed or skipped
# wait step never printed.
cmd_summary() {
    printf '| Check | Result | Seconds |\n| --- | --- | ---: |\n'
    for log in "$jobs"/*.log; do
        [ -f "$log" ] || continue
        name=${log##*/}
        name=${name%.log}
        seconds=
        if [ -f "$jobs/$name.status" ]; then
            read -r status seconds <"$jobs/$name.status" || return
            if [ "$status" -eq 0 ]; then result=passed; else result="failed (exit $status)"; fi
        else
            result='did not finish'
        fi
        # shellcheck disable=SC2016
        printf '| `%s` | %s | %s |\n' "$name" "$result" "$seconds"
    done
}

apt_mirror=https://us.archive.ubuntu.com/ubuntu
# The offline test points this at fixtures instead of the host's files.
apt_dir=${APT_DIR:-/etc/apt}
# Matches every host the retry below can rewrite.
ubuntu_host='(([[:alnum:]-]+\.)?archive|security)\.ubuntu\.com/ubuntu'

apt_fetch() {
    # Bound each mirror's network work without interrupting dpkg. One
    # alternate mirror is enough; don't retry each stalled file in turn.
    limit=$1
    shift
    sudo timeout --kill-after=15s "$limit" apt-get \
        -o Acquire::http::Timeout=15 -o Acquire::https::Timeout=15 -o Acquire::Retries=0 "$@"
}

# The image lists its own apt sources beside Ubuntu's, and Error-Mode=any
# fails the update when any host it lists does not answer. The retry below can
# only repair Ubuntu URLs, so an update reads the Ubuntu files alone. They are
# copied because the retry rewrites the originals. Ubuntu's cloud images keep
# their archive hosts in an apt mirror list that the sources refer to.
ubuntu_sources() {
    dir=$1
    mkdir "$dir/parts"
    : >"$dir/sources.list"
    found=
    for list in "$apt_dir/sources.list" "$apt_dir/sources.list.d"/*.list "$apt_dir/sources.list.d"/*.sources; do
        [ -f "$list" ] || continue
        grep -Eq "https?://$ubuntu_host|mirror\+file:" "$list" || continue
        case $list in
        "$apt_dir/sources.list") cp "$list" "$dir/sources.list" ;;
        *) cp "$list" "$dir/parts/" ;;
        esac
        found=1
    done
    [ -n "$found" ]
}

fetch_packages() {
    dir=$(mktemp -d)
    status=0
    ubuntu_sources "$dir" || status=1
    if [ "$status" -ne 0 ]; then
        echo "ci.sh: no Ubuntu apt sources under $apt_dir" >&2
    else
        # Package installation needs no translations, AppStream catalog or
        # command-not-found index. Limit these options to this update.
        apt_fetch 2m -o APT::Update::Error-Mode=any \
            -o Acquire::Languages=none \
            -o Acquire::IndexTargets::deb::DEP-11::DefaultEnabled=false \
            -o Acquire::IndexTargets::deb::CNF::DefaultEnabled=false \
            -o Dir::Etc::sourcelist="$dir/sources.list" \
            -o Dir::Etc::sourceparts="$dir/parts" update || status=$?
    fi
    if [ "$status" -eq 0 ]; then
        apt_fetch 8m -o "Dir::Cache::archives=$archives" install -y --no-install-recommends --download-only "$@" || status=$?
    fi
    rm -rf "$dir"
    return "$status"
}

# Install the packaging tools without pulling in the GPUI libraries.
script_packages="build-essential openssh-client bubblewrap"

cmd_packages() {
    case ${1:-} in
    '') ;;
    scripts) packages=$script_packages ;;
    *) exit 2 ;;
    esac
    missing=
    for package in $packages; do
        state=$(dpkg-query -W -f='${Status}' "$package" 2>/dev/null) || state=
        [ "$state" = "install ok installed" ] || missing="$missing $package"
    done
    if [ -z "$missing" ]; then
        echo "every build package is already installed"
        return 0
    fi
    echo "installing:$missing"
    archives=${CI_DEB_DIR:-/var/cache/apt/archives}
    if [ -n "${CI_DEB_DIR:-}" ]; then
        mkdir -p "$archives"
        if [ -f "$archives/SHA256SUMS" ]; then
            (cd "$archives" && sha256sum -- *.deb | cmp - SHA256SUMS)
            sudo apt-get install -y --no-install-recommends --no-download "$archives"/*.deb
            for package in $missing; do
                [ "$(dpkg-query -W -f='${Status}' "$package")" = 'install ok installed' ] || return 1
            done
            return 0
        fi
    fi
    # shellcheck disable=SC2086
    set -- $missing
    if ! fetch_packages "$@"; then
        # Switch from the hosted image's Azure mirror to Canonical's archive.
        # A third-party mirror can lag behind packages installed on the image.
        echo "apt-get fetch failed; retrying against $apt_mirror"
        # Every file the update can take a host from, which includes a mirror
        # list that the sources refer to.
        for list in "$apt_dir"/* "$apt_dir"/sources.list.d/*; do
            [ -f "$list" ] || continue
            grep -Eq "https?://$ubuntu_host" "$list" || continue
            sudo sed -i -E "s#https?://$ubuntu_host/?#$apt_mirror/#g" "$list"
        done
        fetch_packages "$@"
    fi
    if [ -n "${CI_DEB_DIR:-}" ]; then
        (cd "$archives" && sha256sum -- *.deb >SHA256SUMS)
    fi
    sudo apt-get -o "Dir::Cache::archives=$archives" install -y --no-install-recommends --no-download "$@"
}

# Installs what rust-toolchain.toml pins, with the minimal profile: its
# components plus rustc, cargo and the standard library, and no local docs.
cmd_rust() {
    cargo_bin=${CARGO_HOME:-$HOME/.cargo}/bin
    PATH=$cargo_bin:$PATH
    if ! command -v rustup >/dev/null 2>&1; then
        curl --proto '=https' --tlsv1.2 --retry 10 --retry-connrefused -fsSL https://sh.rustup.rs |
            sh -s -- --default-toolchain none --profile minimal --no-modify-path -y
    fi
    rustup set profile minimal
    cd "$here"
    rustup toolchain install
    rustc -vV
    cargo -V
}

cmd_vt_env() {
    eval "$("$here/scripts/build-cache.sh" env)"
    [ -n "${GHOSTTY_VT_LIB_DIR:-}" ] || {
        echo "ci.sh: no libghostty-vt is stored for this checkout" >&2
        exit 1
    }
    printf 'GHOSTTY_VT_LIB_DIR=%s\nGHOSTTY_VT_LIB_SHA256=%s\nGHOSTTY_VT_INCLUDE_DIR=%s\n' \
        "$GHOSTTY_VT_LIB_DIR" "$GHOSTTY_VT_LIB_SHA256" "$GHOSTTY_VT_INCLUDE_DIR"
}

# Cargo decides whether a path crate is fresh by comparing its sources'
# mtimes with the build's, and a checkout gives every file the current time,
# so the cached build of vendor/gpui_platform_linux and of the registry crates
# above it would be redone on every run. Backdating the sources is safe only
# for a crate whose tree is the one the cached target/ was built from, which
# prune-target records; any other crate keeps its new mtimes and rebuilds.
trees=target/.ci-vendor-trees

vendor_trees() {
    for dir in vendor/*/; do
        dir=${dir%/}
        [ -f "$dir/Cargo.toml" ] || continue
        printf '%s %s\n' "$dir" "$(git rev-parse "HEAD:$dir")"
    done
}

cmd_vendor_mtimes() {
    cd "$here"
    vendor_trees | while read -r dir tree; do
        if [ -f "$trees" ] && grep -qxF "$dir $tree" "$trees"; then
            git ls-files -z -- "$dir" | xargs -0 touch -h -d @946684800 --
            echo "$dir matches the cached build"
        else
            # Dropping the package's build directory, fingerprints included,
            # forces the rebuild rather than trusting the new mtimes to be
            # later than the cached build's, which depends on the clocks of
            # the guests involved.
            package=$(sed -n '/^\[package\]/,/^\[/s/^name = "\(.*\)"/\1/p' "$dir/Cargo.toml")
            [ -n "$package" ] || {
                echo "ci.sh: $dir/Cargo.toml names no package" >&2
                exit 1
            }
            rm -rf target/debug/build/"$package"
            echo "$dir differs from the cached build; $package rebuilds"
        fi
    done
}

# What Swatinem/rust-cache drops before a save: the workspace's own
# artifacts, which every run rebuilds from its checkout, top-level outputs,
# and the registry sources cargo unpacks again from registry/cache. It keeps
# the -sys crates' sources, whose build scripts can watch files there.
# Cargo keeps each package's outputs and fingerprints in build/PACKAGE/.
cmd_prune_target() {
    cd "$here"
    names=$(cargo metadata --no-deps --format-version 1 | python3 -I -c '
import json, sys
meta = json.load(sys.stdin)
names = set()
for package in meta["packages"]:
    names.add(package["name"].replace("-", "_"))
    for target in package["targets"]:
        names.add(target["name"].replace("-", "_"))
print("\n".join(sorted(names)))
')
    profile=target/debug
    if [ -d "$profile" ]; then
        find "$profile" -mindepth 1 -maxdepth 1 ! -name build -exec rm -rf {} +
        for name in $names; do
            dashed=$(printf '%s' "$name" | tr _ -)
            rm -rf "$profile/build/$name" "$profile/build/$dashed"
        done
    fi
    registry=${CARGO_HOME:-$HOME/.cargo}/registry
    for dir in "$registry"/src/*/*; do
        case ${dir##*/} in
        *-sys-*) ;;
        *) rm -rf "$dir" ;;
        esac
    done
    rm -rf "${CARGO_HOME:-$HOME/.cargo}/git/checkouts"
    vendor_trees >"$trees"
    du -sh target "$registry" 2>/dev/null || true
}

cmd_verify_target_cache() {
    if [ "$1" = true ]; then
        echo 'Saved build cache is available.'
    else
        echo 'The build cache was not saved. Check the Save target/ step for details, then rerun the job.' >&2
        return 1
    fi
}

# Main pushes are serialized. Let old entries expire rather than evicting other workflows' data.
cmd_cache_budget() {
    python3 -I -c '
import json, re, sys

page = json.load(sys.stdin)
entries = page["actions_caches"]
if len(entries) != page["total_count"]:
    print("::warning::Incomplete cache inventory; skipping saves.", file=sys.stderr)
    sys.exit(0)
for kind, limit in (("target", 2250), ("debs", 150), ("vt", 50)):
    pattern = rf"rex-ox-(?:.+-)?{kind}-"
    sizes = [row["size_in_bytes"] for row in entries if re.match(pattern, row["key"])]
    if len(sizes) < 2 and sum(sizes) <= limit * 1_000_000:
        print(kind + "=true")
    else:
        print(f"Cache budget full for {kind}; waiting for expiry.", file=sys.stderr)
'
}

# Workspace artifacts are pruned. A version-only release can reuse the same dependencies.
cmd_target_key() {
    cd "$here"
    python3 -I - <<'PY'
import hashlib, json, tomllib
from pathlib import Path

manifest = tomllib.loads(Path('Cargo.toml').read_text())
lock = tomllib.loads(Path('Cargo.lock').read_text())
del manifest['workspace']['package']['version']
for package in lock['package']:
    if 'source' not in package and package['name'] in ('rex-core', 'rex-tui', 'rex-gui'):
        del package['version']
inputs = json.dumps([manifest, lock], sort_keys=True).encode()
print('cargo=' + hashlib.sha256(inputs).hexdigest())
PY
}

cmd_target_build_jobs() {
    # A fallback key also means dependencies were restored. Limit cold test
    # builds conservatively on 4 GiB lab guests.
    if [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ] || [ -n "$1" ]; then
        printf 'test=4\n'
    else
        printf 'test=1\n'
    fi
}

[ $# -gt 0 ] || {
    sed -n '2,/^set -eu$/s/^# \{0,1\}//p' "$0" >&2
    exit 2
}
command=$1
shift
case $command in
scope) cmd_scope ;;
start)
    [ $# -ge 2 ] || exit 2
    cmd_start "$@"
    ;;
wait)
    [ $# -ge 1 ] || exit 2
    cmd_wait "$@"
    ;;
summary)
    [ $# -eq 0 ] || exit 2
    cmd_summary
    ;;
packages)
    [ $# -le 1 ] || exit 2
    cmd_packages "$@"
    ;;
rust) cmd_rust ;;
vt-env) cmd_vt_env ;;
vendor-mtimes) cmd_vendor_mtimes ;;
prune-target) cmd_prune_target ;;
vendored) cmd_vendored ;;
verify-target-cache)
    [ $# -eq 1 ] || exit 2
    cmd_verify_target_cache "$1"
    ;;
cache-budget) cmd_cache_budget ;;
target-key) cmd_target_key ;;
target-build-jobs)
    [ $# -eq 1 ] || exit 2
    cmd_target_build_jobs "$1"
    ;;
*)
    sed -n '2,/^set -eu$/s/^# \{0,1\}//p' "$0" >&2
    exit 2
    ;;
esac
