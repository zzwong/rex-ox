#!/usr/bin/env bash
set -euo pipefail

refuse() { echo "$*" >&2; exit 1; }
[[ $# == 2 || $# == 4 ]] || refuse 'Usage: require-tag-ci.sh TAG SHA [ADMITTED_RUN ADMITTED_ATTEMPT]'
tag=$1 sha=$2
admitted_run=${3:-} admitted_attempt=${4:-}
if [[ $# == 4 && (! $admitted_run =~ ^[1-9][0-9]{0,19}$ || ! $admitted_attempt =~ ^[1-9][0-9]{0,19}$) ]]; then
    refuse 'Pass the originally admitted CI run and attempt.'
fi
repo=zzwong/rex-ox
number='(0|[1-9][0-9]{0,9})'
[[ ($tag =~ ^rehearsal-linux-[0-9]{1,64}$ || $tag =~ ^v$number\.$number\.$number$) && $tag != v1.0.0 &&
   $sha =~ ^[0-9a-f]{40}$ ]] || refuse 'Use an admitted tag and its full lowercase commit SHA.'
: "${GH_TOKEN:?Pass an Actions read token to this step.}"

actions="repos/$repo/actions"
api() { gh api --hostname github.com --method GET "$@"; }

# A full rerun can rebuild the packages, but it cannot admit newer tag CI.
# created_at is the original dispatch time and does not move on a rerun.
[[ ${GITHUB_RUN_ID:-} =~ ^[1-9][0-9]{0,19}$ ]] || refuse 'Run this check from the release candidate workflow.'
dispatched=$(api "$actions/runs/$GITHUB_RUN_ID" |
    jq -ers --arg id "$GITHUB_RUN_ID" --arg sha "$sha" '
        select(length == 1) | .[0] |
        select((.id | tostring) == $id and .head_sha == $sha and .event == "workflow_dispatch") |
        .created_at | fromdateiso8601') || refuse 'Could not verify when the release candidate was dispatched.'

# The API can shorten a tag ref to its name. Require approved-source.sh first
# to rule out live collisions; ci.yml allows branch pushes only on main.
select_run() {
    jq -ers --arg repo "$repo" --arg tag "$tag" --arg sha "$sha" --arg expected "${1:-}" '
        def positive_int: type == "number" and . > 0 and floor == . and . <= 9007199254740991;
        def matches:
            (.path | ltrimstr($repo + "/")) as $path |
            ".github/workflows/ci.yml" as $workflow |
            .head_sha == $sha and .event == "push" and .repository.full_name == $repo and
            .head_repository.full_name == $repo and (.head_branch == $tag or .head_branch == "refs/tags/" + $tag) and
            ($path == $workflow or $path == $workflow + "@" + $tag or $path == $workflow + "@refs/tags/" + $tag);
        if length != 1 then error("Expected one API response") else .[0] end |
        if $expected == "" then
            . as $pages | $pages[0].total_count as $count |
            if type != "array" or length == 0 or
               any(.[]; .total_count != $count or (.workflow_runs | type) != "array") or
               ($count | type) != "number" or $count >= 1000 then error("Incomplete CI run list")
            else map(.workflow_runs[]) end |
            if length != $count or any(.[]; (.id | positive_int | not) or
               (.head_branch | type) != "string" or (.path | type) != "string" or
               (.head_sha | type) != "string" or (.event | type) != "string" or
               (.repository.full_name | type) != "string" or (.head_repository.full_name | type) != "string") or
               (unique_by(.id) | length) != length then error("Incomplete CI run list") end |
            map(select(matches)) |
            if any(.[]; .run_number | positive_int | not) or (unique_by(.run_number) | length) != length
            then error("Invalid CI run order") else max_by(.run_number) end
        else select(matches and (.id | tostring) == $expected) end |
        select((.id | positive_int) and (.run_attempt | positive_int) and (.run_number | positive_int) and
               .status == "completed" and .conclusion == "success") |
        [.id, .run_attempt, .run_number] | @tsv'
}

latest() {
    api --paginate --slurp "$actions/workflows/ci.yml/runs?per_page=100&event=push&head_sha=$sha" | select_run
}
binding=$(latest) || refuse 'The latest CI push run for this tag and commit must finish successfully.'
IFS=$'\t' read -r run attempt _ <<< "$binding"
if [[ $# == 4 && ($run != "$admitted_run" || $attempt != "$admitted_attempt") ]]; then
    refuse 'Tag CI changed after admission. Dispatch a new candidate.'
fi

# The endpoint binds jobs without run_attempt. A job that reports a different
# attempt cannot qualify this one, even if GitHub carried over its success.
jobs=$(api --paginate --slurp "$actions/runs/$run/attempts/$attempt/jobs?per_page=100" |
    jq -ecs --argjson run "$run" --argjson attempt "$attempt" --arg sha "$sha" '
        if length != 1 then error("Expected one API response") else .[0] end |
        .[0].total_count as $count |
        if type != "array" or length == 0 or
           any(.[]; .total_count != $count or (.jobs | type) != "array") then empty
        else map(.jobs[]) | select(length == $count) |
            [.[] | select(.name == "checks" or .name == "dependencies")] |
            select((map(.name) | sort) == ["checks", "dependencies"] and
                all(.[]; .run_id == $run and .head_sha == $sha and
                    ((has("run_attempt") | not) or .run_attempt == $attempt) and
                    .status == "completed" and .conclusion == "success"))
        end') || refuse 'The CI attempt must pass both checks and dependencies. A success carried over from an earlier attempt does not count.'
if ! jq -e --argjson dispatched "$dispatched" 'all(.[]; (.completed_at | fromdateiso8601) < $dispatched)' \
    <<< "$jobs" >/dev/null; then
    refuse 'Both tag CI jobs must pass before dispatch. Dispatch a new candidate for this CI attempt.'
fi

# The run endpoint describes its current attempt, not the attempt we inspected.
current=$(api "$actions/runs/$run" | select_run "$run") || refuse 'The CI run or attempt changed. Check CI and dispatch again.'
[[ $current == "$binding" ]] || refuse 'The CI attempt changed. Check CI and dispatch again.'
current=$(latest) || refuse 'The latest CI run or attempt changed. Check CI and dispatch again.'
[[ $current == "$binding" ]] || refuse 'The latest CI run or attempt changed. Check CI and dispatch again.'
printf 'ci_run=%s\nci_attempt=%s\n' "$run" "$attempt" >> "$GITHUB_OUTPUT"
printf 'Tag CI passed: [run %s, attempt %s](https://github.com/%s/actions/runs/%s/attempts/%s).\n\n' \
    "$run" "$attempt" "$repo" "$run" "$attempt" >> "$GITHUB_STEP_SUMMARY"
