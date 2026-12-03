#!/bin/sh
# Tests scope against scratch commits and the vendored crate lock guard.
#
#   sh scripts/test-ci.sh
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
failures=0

repo=$scratch/repo
mkdir -p "$repo/scripts" "$repo/crates/gui/assets/glyphs" "$repo/crates/core/src" "$repo/docs" "$repo/vendor/a"
cp "$here/scripts/ci.sh" "$repo/scripts/"
cd "$repo"
echo glyphs >crates/gui/assets/glyphs/SOURCES.md
echo code >crates/core/src/lib.rs
echo readme >README.md
echo lab >docs/lab.md
echo vendored >vendor/a/README.md
git init -q -b main
git -c user.name=ci -c user.email=ci@example.invalid commit -q --allow-empty -m empty
git add -A
git -c user.name=ci -c user.email=ci@example.invalid commit -q -m base
base=$(git rev-parse HEAD)

# Runs the shell commands in $2 on a branch, merges it into main the way a
# pull request's merge commit does, and compares scope's answer with $1.
case_() {
    want="code=$1
deps=$2"
    change=$3
    git checkout -q main
    git reset -q --hard "$base"
    git checkout -q -B pr
    sh -c "$change"
    git add -A
    git -c user.name=ci -c user.email=ci@example.invalid commit -q -m pr
    git checkout -q main
    git -c user.name=ci -c user.email=ci@example.invalid merge -q --no-ff -m merge pr
    got=$(GITHUB_EVENT_NAME=pull_request scripts/ci.sh scope)
    if [ "$got" = "$want" ]; then
        printf 'ok   %s: %s\n' "$want" "$change"
    else
        printf 'FAIL %s: %s (got %s)\n' "$want" "$change" "$got"
        failures=$((failures + 1))
    fi
}

case_ false false 'echo more >>README.md'
case_ false false 'echo more >>docs/lab.md; echo new >docs/new.md'
case_ false false 'git mv README.md docs/README.md'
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
case_ true true 'mkdir -p .github/workflows; echo workflow >.github/workflows/ci.yml'
case_ true true 'echo more >>scripts/ci.sh'

check_event() {
    want="code=$1
deps=$2"
    label=$3
    shift 3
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
check_event false false 'docs push' GITHUB_EVENT_NAME=push GITHUB_REF=refs/heads/main CI_BEFORE="$base"
check_event true true 'push without before' -u CI_BEFORE GITHUB_EVENT_NAME=push GITHUB_REF=refs/heads/main
check_event true true 'push with zero before' GITHUB_EVENT_NAME=push CI_BEFORE=0000000000000000000000000000000000000000
check_event true true 'push with unknown before' GITHUB_EVENT_NAME=push CI_BEFORE=1111111111111111111111111111111111111111
check_event true true 'tag push' GITHUB_EVENT_NAME=push GITHUB_REF=refs/tags/v1.0.0 CI_BEFORE="$base"
check_event true true 'empty diff' GITHUB_EVENT_NAME=push GITHUB_REF=refs/heads/main CI_BEFORE="$(git rev-parse HEAD)"
check_event false true 'schedule' GITHUB_EVENT_NAME=schedule
check_event true true 'workflow dispatch' GITHUB_EVENT_NAME=workflow_dispatch

cp "$here/Cargo.lock" Cargo.lock
scripts/ci.sh vendored
printf 'ok   locked patched crates\n'
awk '{ print } /^name = "accesskit_atspi_common"$/ { print "source = \"registry+https://example.invalid\"" }' \
    "$here/Cargo.lock" >Cargo.lock
if scripts/ci.sh vendored >"$scratch/guard.log" 2>&1; then
    echo 'FAIL registry AT-SPI crate accepted' >&2
    exit 1
fi
grep -Fq 'accesskit_atspi_common comes from' "$scratch/guard.log"
echo 'ok   registry AT-SPI crate rejected'

if [ "$failures" -gt 0 ]; then
    echo "$failures failed"
    exit 1
fi
echo "all passed"
