#!/usr/bin/env bash
set -euo pipefail

refuse() { echo "$*" >&2; exit 1; }
[[ $# == 1 ]] || refuse 'Usage: refuse-existing-release.sh TAG'
tag=$1
number='(0|[1-9][0-9]*)'
[[ ($tag =~ ^rehearsal-linux-[0-9]+$ || $tag =~ ^v$number\.$number\.$number$) && $tag != v1.0.0 ]] ||
    refuse 'Use an admitted tag.'
: "${GH_TOKEN:?Pass a token that can list draft and published releases.}"

# A lookup by tag can miss drafts. List all releases with a credential that can see drafts.
state=$(gh api --hostname github.com --method GET --paginate --slurp 'repos/zzwong/rex-ox/releases?per_page=100' |
    jq -ers --arg tag "$tag" '
        if length != 1 then error("Expected one API response") else .[0] end |
        if type != "array" or length == 0 or any(.[]; type != "array") then error("Invalid release list") end |
        [.[][]] |
        if any(.[]; (.tag_name | type) != "string" or .tag_name == "") then error("Missing release tag")
        elif any(.[]; .tag_name == $tag) then "exists" else "absent" end') ||
    refuse 'Could not verify that there is no release for this tag.'
[[ $state == absent ]] || refuse 'A release already exists for this tag. No release was changed.'
