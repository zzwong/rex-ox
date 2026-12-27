#!/bin/sh
# Tests scope, the vendored crate guard and hosted package setup offline.
#
#   sh scripts/test-ci.sh
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
failures=0

repo=$scratch/repo
mkdir -p "$repo/scripts" "$repo/crates/gui/assets/glyphs" "$repo/crates/core/src" "$repo/docs" "$repo/vendor/a"
cp "$here/scripts/ci.sh" "$here/scripts/check.sh" "$repo/scripts/"
cd "$repo"
echo glyphs >crates/gui/assets/glyphs/SOURCES.md
echo code >crates/core/src/lib.rs
echo readme >README.md
echo '## [1.0.0] - 2026-01-01' >CHANGELOG.md
echo lab >docs/lab.md
echo vendored >vendor/a/README.md
git init -q -b main
git -c user.name=ci -c user.email=ci@example.invalid commit -q --allow-empty -m empty
git add -A
git -c user.name=ci -c user.email=ci@example.invalid commit -q -m base
base=$(git rev-parse HEAD)

# Merge each fixture the way a pull request does and compare the check decisions.
merge_change() {
    git checkout -q main
    git reset -q --hard "$base"
    git checkout -q -B pr
    sh -c "$1"
    git add -A
    git -c user.name=ci -c user.email=ci@example.invalid commit -q -m pr
    git checkout -q main
    git -c user.name=ci -c user.email=ci@example.invalid merge -q --no-ff -m merge pr
}

# The replay decision has its own cases below.
case_() {
    want="code=$1
deps=$2
scope=${4:-full}"
    change=$3
    merge_change "$change"
    got=$(GITHUB_EVENT_NAME=pull_request scripts/ci.sh scope | grep -v '^replay=')
    if [ "$got" = "$want" ]; then
        printf 'ok   scope=%s: %s\n' "${4:-full}" "$change"
    else
        printf 'FAIL %s: %s (got %s)\n' "$want" "$change" "$got"
        failures=$((failures + 1))
    fi
}

case_ false false 'echo more >>README.md' docs
case_ false false 'echo more >>SECURITY.md' docs
case_ false false 'mkdir -p docs/images; touch docs/images/hero.png' docs
case_ false false 'mkdir -p tools/lab; touch tools/lab/test_fixture.py; echo more >>README.md' lab
case_ false false 'echo more >>docs/lab.md; echo new >docs/new.md' docs
case_ false false 'git mv README.md docs/README.md' docs
case_ true false 'echo more >>crates/core/src/lib.rs'
case_ true false 'echo more >>crates/gui/assets/glyphs/SOURCES.md'
case_ true false 'echo more >>vendor/a/README.md'
case_ true false 'echo more >>README.md; echo x >scripts/new.sh'
case_ true false 'git mv crates/gui/assets/glyphs/SOURCES.md docs/SOURCES.md'
case_ true false 'git rm -q crates/core/src/lib.rs'
case_ true false 'git rm -q crates/core/src/lib.rs; echo more >>README.md'
case_ true true 'echo lock >Cargo.lock'
case_ true true 'echo manifest >crates/core/Cargo.toml'
case_ true true 'echo manifest >vendor/a/Cargo.toml'
case_ true true 'echo manifest >Cargo.toml'
case_ true true 'echo config >deny.toml'
case_ true true 'echo toolchain >rust-toolchain.toml'
case_ true true 'mkdir -p .cargo; echo config >.cargo/config.toml'
case_ true true 'mkdir -p .github/workflows; echo workflow >.github/workflows/ci.yml'
case_ true true 'echo "# more" >>scripts/ci.sh'

case_ false false 'mkdir -p tools/lab; touch tools/lab/notes.md tools/lab/test_fixture.py' lab
case_ false false 'mkdir -p tools/lab; touch tools/lab/test_fixture.py; echo more >>docs/lab.md' lab
case_ false false 'mkdir -p tools/lab; git mv docs/lab.md tools/lab/new.md' lab
case_ true false 'mkdir -p tools/lab; git mv crates/gui/assets/glyphs/SOURCES.md tools/lab/new.md'
case_ true false 'mkdir -p crates/tui/src; touch crates/tui/src/main.rs' tui
case_ true false 'mkdir -p crates/tui; touch crates/tui/new.rs; echo more >>README.md' tui
case_ false false 'echo more >>CHANGELOG.md' docs
case_ true false 'echo "## [1.1.0] - 2026-01-02" >>CHANGELOG.md'
case_ true false 'echo "## [1.0.0] - 2026-01-02" >CHANGELOG.md'
case_ true false 'git rm -q CHANGELOG.md'
case_ true false 'printf "\\377" >>CHANGELOG.md'
case_ true false 'mkdir -p crates/tui; touch crates/tui/new.rs; echo more >>CHANGELOG.md' tui
case_ true false 'mkdir -p crates/tui tools/lab; touch crates/tui/new.rs tools/lab/new.py; echo more >>CHANGELOG.md'
case_ true true 'mkdir -p crates/tui; touch crates/tui/Cargo.toml'
case_ true false 'mkdir -p crates/tui; touch crates/tui/build.rs'
case_ true true 'mkdir -p tools/lab; touch tools/lab/Cargo.toml'
for dir in crates/tui tools/lab; do
    case_ true true "mkdir -p $dir/helper; touch $dir/helper/Cargo.toml"
    case_ true false "mkdir -p $dir/helper; touch $dir/helper/build.rs"
    case_ true true "mkdir -p $dir; touch $dir/Cargo.toml; echo more >>CHANGELOG.md"
done
case_ true false 'mkdir -p crates/tuish; touch crates/tuish/new.rs'
case_ true false 'mkdir -p tools/labs; touch tools/labs/new.py'
case_ true false 'mkdir -p crates/test_support; touch crates/test_support/property.rs'
case_ true false 'mkdir -p build; touch build/git_revision.rs'
case_ true false 'mkdir -p packaging/linux; touch packaging/linux/external.md'

replay_case() {
    merge_change "$2"
    got=$(GITHUB_EVENT_NAME=pull_request scripts/ci.sh scope | grep '^replay=')
    if [ "$got" = "replay=$1" ]; then
        printf 'ok   replay=%s: %s\n' "$1" "$2"
    else
        printf 'FAIL replay=%s: %s (got %s)\n' "$1" "$2" "$got"
        failures=$((failures + 1))
    fi
}

replay_case true 'echo more >>vendor/a/README.md'
replay_case true 'mkdir -p patches; echo fix >patches/a.patch'
replay_case true 'echo more >>README.md; echo x >scripts/verify-vendor-replay.sh'
replay_case true 'echo x >scripts/verify-vendor-example-match.sh'
replay_case true 'echo x >scripts/test-vendor-replay.sh'
replay_case true 'mkdir -p .github/workflows; echo workflow >.github/workflows/ci.yml'
replay_case false 'echo more >>crates/core/src/lib.rs'
replay_case false 'echo more >>README.md'
replay_case false 'echo lock >Cargo.lock'
replay_case false 'echo x >scripts/verify-vendor-replay.sh.orig'

check_event() {
    want="code=$1
deps=$2
scope=$3
replay=$4"
    label=$5
    shift 5
    got=$(env "$@" scripts/ci.sh scope)
    if [ "$got" = "$want" ]; then
        echo "ok   $label"
    else
        printf 'FAIL %s (got %s, wanted %s)\n' "$label" "$got" "$want"
        failures=$((failures + 1))
    fi
}

git checkout -q main
git reset -q --hard "$base"
echo more >>README.md
git add README.md
git -c user.name=ci -c user.email=ci@example.invalid commit -q -m docs
check_event true true full true 'docs push' GITHUB_EVENT_NAME=push GITHUB_REF=refs/heads/main
for dir in tools/lab crates/tui; do
    mkdir -p "$dir"
    touch "$dir/push-fixture"
    git add "$dir"
    git -c user.name=ci -c user.email=ci@example.invalid commit -q -m scoped-push
    check_event true true full true "$dir push" GITHUB_EVENT_NAME=push GITHUB_REF=refs/heads/main
done
check_event true true full true 'pull request checkout without a merge commit' GITHUB_EVENT_NAME=pull_request

check_event true true full true 'tag push' GITHUB_EVENT_NAME=push GITHUB_REF=refs/tags/v1.0.0
check_event false true advisories false 'schedule' GITHUB_EVENT_NAME=schedule
check_event true true full true 'workflow dispatch' GITHUB_EVENT_NAME=workflow_dispatch
git checkout -q -b empty
git -c user.name=ci -c user.email=ci@example.invalid commit -q --allow-empty -m empty
git checkout -q main
git -c user.name=ci -c user.email=ci@example.invalid merge -q --no-ff -m merge empty
check_event true true full true 'empty diff' GITHUB_EVENT_NAME=pull_request
git rev-parse HEAD >.git/shallow
check_event true true full true 'missing parent' GITHUB_EVENT_NAME=pull_request 2>"$scratch/missing-parent.log"
rm .git/shallow

# The guard reads `cargo tree`, so a stub prints each fixture graph.
vrepo=$scratch/vendored
mkdir -p "$vrepo/scripts" "$vrepo/vendor/alpha" "$vrepo/vendor/beta" "$vrepo/bin"
cp "$here/scripts/ci.sh" "$vrepo/scripts/"
printf '[package]\nname = "alpha"\nversion = "1.2.0"\n\n[dependencies.other]\nversion = "9"\n' >"$vrepo/vendor/alpha/Cargo.toml"
printf '[package]\nedition = "2021"\nname = "beta-sys"\nversion = "0.3.0"\n' >"$vrepo/vendor/beta/Cargo.toml"
vroot=$(cd "$vrepo" && pwd -P)
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >"$VENDORED_ARGS"\ncat "$VENDORED_TREE"\n' >"$vrepo/bin/cargo"
chmod +x "$vrepo/bin/cargo"
export VENDORED_ARGS="$scratch/vendored-args" VENDORED_TREE="$scratch/vendored-tree"
vendored_case() {
    want=$1 label=$2 message=$3
    status=0
    (cd "$vrepo" && PATH="$vrepo/bin:$PATH" scripts/ci.sh vendored) >"$scratch/guard.log" 2>&1 || status=$?
    if [ "$status" -eq "$want" ] && { [ -z "$message" ] || grep -Fq "$message" "$scratch/guard.log"; } &&
        grep -Fqx 'tree --locked -q --color never -e all --workspace --target x86_64-unknown-linux-gnu --target aarch64-unknown-linux-gnu --prefix none -f {p}' "$VENDORED_ARGS"; then
        echo "ok   vendored: $label"
    else
        printf 'FAIL vendored: %s (exit %s, wanted %s)\n' "$label" "$status" "$want"
        cat "$scratch/guard.log"
        failures=$((failures + 1))
    fi
}
vendored_graph() {
    printf '%s\n' "fixture v0.1.0 ($vroot/crates/fixture)" \
        "alpha v1.2.0 ($vroot/vendor/alpha)" 'alpha feature "default"' \
        "alpha v1.2.0 ($vroot/vendor/alpha) (*)" "beta-sys v0.3.0 ($vroot/vendor/beta)" "$@" >"$VENDORED_TREE"
}
vendored_graph
vendored_case 0 'only the vendored copies' ''
vendored_graph 'alpha v1.1.0'
vendored_case 1 'registry copy of another version' 'alpha v1.1.0 is built without the patches in vendor/alpha'
vendored_graph 'beta-sys v0.3.0 (*)'
vendored_case 1 'registry copy of the vendored version' 'beta-sys v0.3.0 is built without the patches in vendor/beta'
vendored_graph 'alpha v1.2.0 (https://example.invalid/alpha?rev=1#1)'
vendored_case 1 'git copy' 'built without the patches in vendor/alpha'
# An unused patch stays in Cargo.lock as [[patch.unused]]; only the graph counts.
printf '[[patch.unused]]\nname = "alpha"\nversion = "1.2.0"\n' >"$vrepo/Cargo.lock"
printf '%s\n' "beta-sys v0.3.0 ($vroot/vendor/beta)" 'alpha v1.3.0' >"$VENDORED_TREE"
vendored_case 1 'unused patch' 'the build does not use vendor/alpha'
vendored_graph 'alpha v1.1.0' 'beta-sys v0.2.0'
vendored_case 1 'a registry copy of each crate' 'beta-sys v0.2.0 is built without the patches in vendor/beta'

mkdir "$vrepo/vendor/zbus"
printf '[package]\nname = "zbus"\nversion = "5.19.0"\n' >"$vrepo/vendor/zbus/Cargo.toml"
backport="zbus v5.19.0 ($vroot/vendor/zbus)"
vendored_graph "$backport" 'zbus v6.9.0' 'zbus v6.9.0 (*)'
vendored_case 0 'zbus backport alongside the upstream fix' ''
vendored_graph 'zbus v6.9.0'
vendored_case 1 'missing zbus backport' 'the build does not use vendor/zbus'
for other in 'zbus v5.19.0' 'zbus v6.6.0' 'zbus v6.9.0 (https://example.invalid/other)'; do
    vendored_graph "$backport" "$other"
    vendored_case 1 "unexpected $other" 'is built without the patches in vendor/zbus'
done

check_target_cache() {
    status=0
    scripts/ci.sh verify-target-cache "$1" >"$scratch/target-cache.log" 2>&1 || status=$?
    if [ "$status" -eq "$2" ] && grep -Fq "$3" "$scratch/target-cache.log"; then
        printf 'ok   target cache lookup hit=%s\n' "${1:-<unset>}"
    else
        printf 'FAIL target cache lookup hit=%s (exit %s, wanted %s)\n' "${1:-<unset>}" "$status" "$2"
        cat "$scratch/target-cache.log"
        failures=$((failures + 1))
    fi
}
check_target_cache true 0 'Saved build cache is available.'
check_target_cache false 1 'The build cache was not saved.'
check_target_cache '' 1 'The build cache was not saved.'

# The post-test wait must report every script, including a success after a
# failure, and return the first failure rather than the last script's result.
export RUNNER_TEMP="$scratch/runner"
check_background_scripts() {
    scripts/ci.sh start python-types sh -c "echo types fixture; exit $1"
    scripts/ci.sh start linux-notices sh -c 'echo notices fixture'
    status=0
    timeout 15s scripts/ci.sh wait python-types linux-notices >"$scratch/wait.log" 2>&1 || status=$?
    if [ "$status" -eq "$1" ] &&
        grep -Fxq 'types fixture' "$scratch/wait.log" && grep -q "^ci.sh: python-types .*exit status $1\$" "$scratch/wait.log" &&
        grep -Fxq 'notices fixture' "$scratch/wait.log" && grep -q '^ci.sh: linux-notices .*exit status 0$' "$scratch/wait.log"; then
        printf 'ok   background scripts: exit %s\n' "$1"
    else
        printf 'FAIL background scripts (exit %s, wanted %s)\n' "$status" "$1"
        failures=$((failures + 1))
    fi
    cat "$scratch/wait.log"
}
check_background_scripts 0
check_background_scripts 23

# The summary lists every started job, including one with no status yet.
: >"$RUNNER_TEMP/ci-jobs/stalled.log"
scripts/ci.sh summary | sed 's/| [0-9][0-9]* |$/| N |/' >"$scratch/summary.md"
# shellcheck disable=SC2016
if [ "$(cat "$scratch/summary.md")" = '| Check | Result | Seconds |
| --- | --- | ---: |
| `linux-notices` | passed | N |
| `python-types` | failed (exit 23) | N |
| `stalled` | did not finish |  |' ]; then
    echo 'ok   background summary'
else
    echo 'FAIL background summary'
    cat "$scratch/summary.md"
    failures=$((failures + 1))
fi

# Keep the non-libtest harness, doctests, and the vendored clipboard tests
# alongside nextest. A failing runner must not be masked by a later command.
test_bin=$scratch/test-bin
mkdir "$test_bin"
export CARGO_LOG="$scratch/cargo.log"
cat >"$test_bin/cargo" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >>"$CARGO_LOG"
case "$1:$2" in nextest:run) exit "${NEXTEST_STATUS:-0}" ;; esac
EOF
chmod +x "$test_bin/cargo"
nextest_call="nextest run --config .github/ci-test.toml --locked --workspace -j 24 -E !binary(startup)"
cargo_calls="$nextest_call
test --config .github/ci-test.toml --locked --workspace --test startup
test --config .github/ci-test.toml --locked --doc --workspace
test --config .github/ci-test.toml --locked -p gpui_platform_linux --lib pane_clipboard"
check_test_commands() {
    expected_status=$1 expected_calls=$2
    shift 2
    : >"$CARGO_LOG"
    status=0
    PATH="$test_bin:$PATH" NEXTEST_STATUS=$expected_status scripts/check.sh "$@" >"$scratch/test.log" 2>&1 || status=$?
    if [ "$status" -eq "$expected_status" ] && [ "$(cat "$CARGO_LOG")" = "$expected_calls" ]; then
        printf 'ok   CI commands (%s): exit %s\n' "$*" "$status"
    else
        printf 'FAIL CI commands (%s): exit %s, wanted %s\n' "$*" "$status" "$expected_status"
        cat "$CARGO_LOG" "$scratch/test.log"
        failures=$((failures + 1))
    fi
}
tui_nextest='nextest run --config .github/ci-test.toml --locked -p rex-core -p rex-tui -j 24'
check_test_commands 0 "$cargo_calls" test full
check_test_commands 23 "$nextest_call" test full
for shard in 1 2 3 4; do
    gui_call="$nextest_call --config profile.test.package.rex-gui.codegen-units=512 --bin rex-gui --partition hash:$shard/4"
    check_test_commands 0 "$gui_call" "gui-$shard"
    check_test_commands 23 "$gui_call" "gui-$shard"
done
other_call="$nextest_call --lib --bin rex-tui --test *"
check_test_commands 0 "$other_call${cargo_calls#"$nextest_call"}" test-other
check_test_commands 23 "$other_call" test-other
check_test_commands 0 "$tui_nextest
test --config .github/ci-test.toml --locked --doc -p rex-core -p rex-tui" test tui
check_test_commands 23 "$tui_nextest" test tui
check_test_commands 0 "$tui_nextest --no-run" test-build tui
check_test_commands 0 'check --locked -p rex-tui --bin rex-tui' tui-check
check_test_commands 0 'clippy --locked -p rex-core -p rex-tui --all-targets -- -D warnings' clippy tui

check_target_build_jobs() {
    got=$(scripts/ci.sh target-build-jobs "$1") || got=failed
    want="test=$2"
    if [ "$got" = "$want" ]; then
        printf 'ok   build jobs for cache key %s: test=%s\n' "${1:-<unset>}" "$2"
    else
        printf 'FAIL build jobs for cache key %s (got %s, wanted %s)\n' "${1:-<unset>}" "$got" "$want"
        failures=$((failures + 1))
    fi
}
RUNNER_ENVIRONMENT=github-hosted check_target_build_jobs '' 4
RUNNER_ENVIRONMENT=repository check_target_build_jobs '' 1
check_target_build_jobs rex-ox-lab-target-v1-primary 4
check_target_build_jobs rex-ox-lab-target-v1-fallback 4

# Count the old key format and fallback restores against the same budget.
allowed=$(scripts/ci.sh cache-budget <<'JSON'
{"total_count":4,"actions_caches":[
    {"key":"rex-ox-github-hosted-target-v2-one","size_in_bytes":1700000000},
    {"key":"rex-ox-github-hosted-target-v3-two","size_in_bytes":1700000000},
    {"key":"rex-ox-github-hosted-vt-v1-one","size_in_bytes":5000000},
    {"key":"other-cache","size_in_bytes":1000}]}
JSON
)
[ "$allowed" = 'vt=true' ]
allowed=$(echo '{"total_count":1,"actions_caches":[{"key":"rex-ox-x-vt-v1-one","size_in_bytes":50000001}]}' |
    scripts/ci.sh cache-budget)
[ "$allowed" = 'target=true' ]
allowed=$(echo '{"total_count":0,"actions_caches":[]}' | scripts/ci.sh cache-budget)
[ "$allowed" = 'target=true
vt=true' ]
[ -z "$(echo '{"total_count":101,"actions_caches":[]}' | scripts/ci.sh cache-budget)" ]
echo 'ok   cache budget limits size and generation count and rejects a partial inventory'

# A client release does not replace the dependency cache. A dependency update does.
write_graph() {
    printf '[workspace.package]\nversion = "%s"\n' "$1" >Cargo.toml
    printf '[[package]]\nname = "rex-core"\nversion = "%s"\n' "$1" >Cargo.lock
    printf '[[package]]\nname = "example"\nversion = "%s"\nsource = "registry"\n' "$2" >>Cargo.lock
}
write_graph 1 2
first=$(scripts/ci.sh target-key)
write_graph 2 2
[ "$(scripts/ci.sh target-key)" = "$first" ]
write_graph 2 3
[ "$(scripts/ci.sh target-key)" != "$first" ]
echo 'ok   dependency cache ignores only workspace version changes'

# The hosted image keeps Ubuntu's sources in a deb822 file that takes its
# mirrors from a list beside them, next to its own third-party sources. The
# fixture mirrors that: Ubuntu's hosts answer, the third-party host does not.
apt=$scratch/apt
reset_apt() {
    rm -rf "$apt"
    mkdir -p "$apt/sources.list.d"
    printf '# Ubuntu sources live in sources.list.d on this image.\n' >"$apt/sources.list"
    printf 'http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\nhttp://archive.ubuntu.com/ubuntu/\tpriority:2\nhttp://security.ubuntu.com/ubuntu/\tpriority:3\n' \
        >"$apt/apt-mirrors.txt"
    cat >"$apt/sources.list.d/ubuntu.sources" <<EOF
Types: deb
URIs: mirror+file:$apt/apt-mirrors.txt
Suites: noble noble-updates
Components: main
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
    cat >"$apt/sources.list.d/microsoft.list" <<'EOF'
deb [arch=amd64,arm64,armhf] https://packages.microsoft.com/ubuntu/24.04/prod noble main
EOF
}
reset_apt

mkdir "$scratch/bin"
export MISSING_PACKAGE=cmake
export APT_LOG="$scratch/apt.log"
cat >"$scratch/bin/dpkg-query" <<'EOF'
#!/bin/sh
case $* in *"$MISSING_PACKAGE") exit 1 ;; esac
printf 'install ok installed\n'
EOF
cat >"$scratch/bin/sudo" <<'EOF'
#!/bin/sh
set -eu

# An update fails the way APT::Update::Error-Mode=any does when one of the
# files it reads names a host that does not answer.
update_sources() {
    for option in Acquire::Languages=none \
        Acquire::IndexTargets::deb::DEP-11::DefaultEnabled=false \
        Acquire::IndexTargets::deb::CNF::DefaultEnabled=false; do
        case " $* " in *" -o $option "*) ;; *) exit 2 ;; esac
    done
    list= parts= error_mode=
    while [ $# -gt 0 ]; do
        case $1 in
            -o)
                shift
                case $1 in
                    APT::Update::Error-Mode=any) error_mode=1 ;;
                    Dir::Etc::sourcelist=*) list=${1#*=} ;;
                    Dir::Etc::sourceparts=*) parts=${1#*=} ;;
                    Acquire::*) ;;
                    *) exit 2 ;;
                esac
                ;;
            update) ;;
            *) exit 2 ;;
        esac
        shift
    done
    # Without the restriction, apt reads the configuration directory itself.
    [ -n "$error_mode" ] || exit 2
    [ -n "$list" ] || list=$APT_DIR/sources.list
    [ -n "$parts" ] || parts=$APT_DIR/sources.list.d
    hosts=$(fetch_hosts "$list" "$parts"/* | sort -u | paste -sd+)
    echo "update:$hosts" >>"$APT_LOG"
    case $hosts in *packages.microsoft.com*) exit 100 ;; esac
}

urls() {
    [ -f "$1" ] || return 0
    grep -oE 'https?://[^/ ]+' "$1" | sed -e 's#^https\?://##'
}

# The hosts an update reads, including the ones a mirror list provides.
fetch_hosts() {
    for file in "$@"; do
        urls "$file"
        for mirrors in $(grep -oE 'mirror\+file:[^[:space:]]+' "$file" 2>/dev/null | sed -e 's#^mirror+file:##'); do
            urls "$mirrors"
        done
    done
}

case $1 in
    sed)
        # The fixture stands in for the image's files; the host's are never
        # edited.
        [ "$2" = -i ] && [ "$3" = -E ] || exit 2
        shift 3
        expression=$1
        shift
        for file in "$@"; do
            case $file in "$APT_DIR"/*) ;; *) exit 2 ;; esac
        done
        sed -i -E "$expression" "$@"
        echo rewrite >>"$APT_LOG"
        ;;
    timeout)
        [ "$2" = --kill-after=15s ] || exit 2
        limit=$3
        shift 3
        [ "$1" = apt-get ] || exit 2
        shift
        case " $* " in
            *' Acquire::http::Timeout=15 '*' Acquire::https::Timeout=15 '*' Acquire::Retries=0 '*) ;;
            *) exit 2 ;;
        esac
        case " $* " in
            *" --download-only $MISSING_PACKAGE ")
                [ "$limit" = 8m ] || exit 2
                echo download >>"$APT_LOG"
                [ "${STALL:-}" != always ] || exit 124
                [ "${STALL:-}" != once ] || [ "$(grep -c '^download$' "$APT_LOG")" -gt 1 ] || exit 124
                ;;
            *)
                [ "$limit" = 2m ] || exit 2
                update_sources "$@"
                ;;
        esac
        ;;
    apt-get)
        [ "$*" = "apt-get install -y --no-install-recommends --no-download $MISSING_PACKAGE" ] || exit 2
        echo install >>"$APT_LOG"
        ;;
    *) exit 2 ;;
esac
EOF
chmod +x "$scratch/bin/"*
check_packages() {
    : >"$APT_LOG"
    reset_apt
    status=0
    PATH="$scratch/bin:$PATH" APT_DIR=$apt STALL="$1" scripts/ci.sh packages "${4:-}" >"$scratch/packages.log" 2>&1 || status=$?
    # The retry rewrites each source file in its own call.
    if [ "$status" -eq "$2" ] && [ "$(uniq "$APT_LOG" | paste -sd ' ')" = "$3" ]; then
        echo "ok   hosted package setup: $1 ($MISSING_PACKAGE)"
    else
        printf 'FAIL hosted package setup: %s (exit %s, calls: %s)\n' "$1" "$status" "$(uniq "$APT_LOG" | paste -sd ' ')"
        cat "$scratch/packages.log"
        failures=$((failures + 1))
    fi
}
ubuntu_fetch='update:archive.ubuntu.com+azure.archive.ubuntu.com+security.ubuntu.com'
retried_fetch='update:us.archive.ubuntu.com'
check_packages never 0 "$ubuntu_fetch download install"
MISSING_PACKAGE=bubblewrap check_packages never 0 "$ubuntu_fetch download install" scripts
check_packages once 0 "$ubuntu_fetch download rewrite $retried_fetch download install"
check_packages always 124 "$ubuntu_fetch download rewrite $retried_fetch download"

# The script suites' smaller set leaves out the GPUI build packages, so the
# missing cmake is not fetched.
: >"$APT_LOG"
reset_apt
status=0
PATH="$scratch/bin:$PATH" APT_DIR=$apt scripts/ci.sh packages scripts >"$scratch/packages.log" 2>&1 || status=$?
other=0
PATH="$scratch/bin:$PATH" APT_DIR=$apt scripts/ci.sh packages gpui >/dev/null 2>&1 || other=$?
if [ "$status" -eq 0 ] && [ "$other" -eq 2 ] && [ ! -s "$APT_LOG" ] &&
    grep -Fxq 'every build package is already installed' "$scratch/packages.log"; then
    echo 'ok   hosted package setup: script suites'
else
    printf 'FAIL hosted package setup: script suites (exit %s, unknown set exit %s, calls: %s)\n' \
        "$status" "$other" "$(uniq "$APT_LOG" | paste -sd ' ')"
    cat "$scratch/packages.log"
    failures=$((failures + 1))
fi

# A configuration directory whose Ubuntu sources this script cannot find
# fails before apt reads the third-party files in it.
empty=$scratch/apt-empty
mkdir -p "$empty/sources.list.d"
cp "$apt/sources.list.d/microsoft.list" "$empty/sources.list.d/"
: >"$APT_LOG"
status=0
PATH="$scratch/bin:$PATH" APT_DIR=$empty scripts/ci.sh packages >"$scratch/packages.log" 2>&1 || status=$?
if [ "$status" -eq 1 ] && ! grep -q '^update:' "$APT_LOG" && grep -Fq 'no Ubuntu apt sources' "$scratch/packages.log"; then
    echo 'ok   hosted package setup: no Ubuntu sources'
else
    printf 'FAIL hosted package setup: no Ubuntu sources (exit %s, calls: %s)\n' "$status" "$(uniq "$APT_LOG" | paste -sd ' ')"
    cat "$scratch/packages.log"
    failures=$((failures + 1))
fi

if [ "$failures" -gt 0 ]; then
    echo "$failures failed"
    exit 1
fi
echo "all passed"
