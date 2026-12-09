#!/usr/bin/env bash
set -euo pipefail

refuse() { echo "$*" >&2; exit 1; }
[[ $# == 2 ]] || refuse 'Usage: approved-source.sh MODE SHA'
mode=$1 sha=$2
repo=zzwong/rex-ox
ref=${GITHUB_REF:-}
number='(0|[1-9][0-9]{0,9})'

[[ ${GITHUB_SERVER_URL:-} == https://github.com && ${GITHUB_REPOSITORY:-} == "$repo" &&
   ${GITHUB_EVENT_NAME:-} == workflow_dispatch && ${GITHUB_REF_PROTECTED:-} == true ]] ||
    refuse 'Dispatch this workflow on a protected tag in zzwong/rex-ox.'
case $mode in
    rehearse) [[ $ref =~ ^refs/tags/rehearsal-linux-[0-9]{1,64}$ ]] ||
        refuse 'Rehearse on a rehearsal-linux-<digits> tag.' ;;
    release) [[ $ref =~ ^refs/tags/v$number\.$number\.$number$ && $ref != refs/tags/v1.0.0 ]] ||
        refuse 'Release on a canonical version tag other than v1.0.0.' ;;
    *) refuse 'Choose rehearse or release.' ;;
esac
[[ ${GITHUB_WORKFLOW_REF:-} == "$repo/.github/workflows/release-linux.yml@$ref" ]] ||
    refuse 'The release workflow must run from the selected tag.'
[[ $sha =~ ^[0-9a-f]{40}$ && $sha == "${GITHUB_SHA:-}" && $sha == "${GITHUB_WORKFLOW_SHA:-}" ]] ||
    refuse 'Enter the full lowercase commit SHA of the selected tag. The dispatch and workflow SHAs must match it.'

export GIT_NO_REPLACE_OBJECTS=1 GIT_NO_LAZY_FETCH=1
if git symbolic-ref --quiet HEAD >/dev/null || [[ $? != 1 ]]; then
    refuse 'Check out the selected commit with a detached HEAD.'
fi
[[ $(git rev-parse --verify HEAD) == "$sha" && $(git rev-parse --is-shallow-repository) == false ]] ||
    refuse 'Check out the selected commit with full history.'

# Query the public remote outside the checkout so local Git configuration cannot supply credentials or rewrite the URL.
tag=${ref#refs/tags/}
refs=$(
    unset GIT_DIR GIT_WORK_TREE GIT_COMMON_DIR GIT_CONFIG GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS
    export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 GIT_ASKPASS=/bin/false
    git -C / -c credential.helper= -c http.followRedirects=false ls-remote "https://github.com/$repo.git" \
        refs/heads/main refs/tags/main "refs/heads/$tag" "$ref" "$ref^{}"
) || refuse 'Could not read live refs from zzwong/rex-ox.'
main='' tag_oid='' peeled=''
while IFS=$'\t' read -r oid name extra; do
    [[ $oid =~ ^[0-9a-f]{40}$ && -z $extra ]] || refuse 'Unexpected ref data from zzwong/rex-ox.'
    case $name in
        "refs/heads/$tag"|refs/tags/main) refuse 'A tag and a branch share a name.' ;;
        refs/heads/main) [[ -z $main ]] || refuse 'More than one live main ref was returned.'; main=$oid ;;
        "$ref") [[ -z $tag_oid ]] || refuse 'More than one live tag ref was returned.'; tag_oid=$oid ;;
        "$ref^{}") [[ -z $peeled ]] || refuse 'More than one peeled tag ref was returned.'; peeled=$oid ;;
        *) refuse 'Unexpected ref data from zzwong/rex-ox.' ;;
    esac
done <<< "$refs"
[[ -n $tag_oid && ${peeled:-$tag_oid} == "$sha" ]] ||
    refuse 'The live tag does not resolve to the selected commit.'
[[ -n $main ]] || refuse 'Could not find the live main branch.'

# Match protection metadata to the same main tip used for the ancestry check.
: "${GH_TOKEN:?Pass a read-only GitHub token to this step.}"
gh api --hostname github.com --method GET "repos/$repo/branches/main" |
    jq -es --arg main "$main" 'length == 1 and (.[0] | .name == "main" and .protected == true and .commit.sha == $main)' >/dev/null ||
    refuse 'Could not verify protection for the current main branch.'
git merge-base --is-ancestor "$sha" "$main" ||
    refuse 'Could not verify that the selected commit is on current main. Check the tag and refresh the checkout.'

version=$(git show "$sha:Cargo.toml" | python3 -I -c '
import re, sys, tomllib
version = tomllib.load(sys.stdin.buffer)["workspace"]["package"]["version"]
number = r"(?:0|[1-9][0-9]{0,9})"
if not isinstance(version, str) or not re.fullmatch(rf"{number}\.{number}\.{number}", version):
    sys.exit(1)
print(version)
') || refuse 'The selected commit has no canonical workspace version in Cargo.toml.'
[[ $mode == rehearse || $tag == "v$version" ]] || refuse 'The workspace version does not match the release tag.'
source_dir=$(dirname -- "${BASH_SOURCE[0]}")
baseline=$(git show "$sha:scripts/release/deb-baseline-v2.json" | python3 -I -B -c '
import sys
sys.path.insert(0, sys.argv[1])
from deb_baseline import load_baseline

try:
    print(load_baseline(sys.stdin.buffer.read())["tag"])
except ValueError as error:
    sys.exit(str(error))
' "$source_dir") || refuse 'The selected commit has no valid Debian upgrade baseline pins.'
dpkg --compare-versions "$version" gt "${baseline#v}" ||
    refuse "The candidate version must sort after the pinned Debian upgrade baseline ($baseline)."
python3 -I -B "$source_dir/release_changelog.py" "$version" "$sha"
printf 'tag=%s\nversion=%s\nsha=%s\n' "$tag" "$version" "$sha" >> "$GITHUB_OUTPUT"
