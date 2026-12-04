#!/usr/bin/env bash
# The controller fixes the source repository. Dispatchers supply no URL, ref,
# runner label, script or workflow path.
set -euo pipefail

public_repo=zzwong/rex-ox
sha=$1 tag=$2 dest=$3
number='(0|[1-9][0-9]*)'
[[ $sha =~ ^[0-9a-f]{40}$ ]] || { echo 'Enter the full commit SHA from main.' >&2; exit 1; }
[[ -z $tag || $tag =~ ^v$number\.$number\.$number$ ]] || { echo 'Use a version tag such as v1.2.3.' >&2; exit 1; }

# A public fetch needs no controller or release credential. Ignore ambient
# Git configuration, and never fetch a pull-request ref or a caller-selected branch.
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0
mkdir "$dest"
git -C "$dest" init --quiet
# --no-tags still permits an explicit version tag fetch below.
git -C "$dest" fetch --no-tags "https://github.com/$public_repo.git" refs/heads/main:refs/remotes/origin/main
git -C "$dest" merge-base --is-ancestor "$sha" refs/remotes/origin/main || {
    echo 'The selected commit is not on main. Select a reviewed commit from main.' >&2
    exit 1
}
if [[ -n $tag ]]; then
    git -C "$dest" fetch --no-tags "https://github.com/$public_repo.git" "refs/tags/$tag:refs/tags/$tag"
    [[ $(git -C "$dest" rev-parse "refs/tags/$tag^{commit}") == "$sha" ]] || {
        echo 'The tag and approved commit do not match. Check the tag and run again.' >&2
        exit 1
    }
fi
git -C "$dest" checkout --quiet --detach "$sha"
[[ $(git -C "$dest" rev-parse HEAD) == "$sha" ]]
version=$(python3 -I -c 'import sys,tomllib; print(tomllib.load(sys.stdin.buffer)["workspace"]["package"]["version"])' < "$dest/Cargo.toml")
[[ $version =~ ^$number\.$number\.$number$ && ( -z $tag || $tag == "v$version" ) ]] || {
    echo 'The workspace version does not match the release tag. Check the version and run again.' >&2
    exit 1
}
printf 'sha=%s\nversion=%s\n' "$sha" "$version" >> "$GITHUB_OUTPUT"
printf 'Source: %s@%s\n\nVersion: %s\n\nTag: %s\n' "$public_repo" "$sha" "$version" "${tag:-none (rehearsal)}" >> "$GITHUB_STEP_SUMMARY"
