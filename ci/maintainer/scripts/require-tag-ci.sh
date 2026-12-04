#!/usr/bin/env bash
# Tag CI is unscoped, unlike a main push that may only have changed docs.
set -euo pipefail
sha=$1 tag=$2 run_id=${3:-}
api=https://api.github.com/repos/zzwong/rex-ox/actions
if [[ -n $run_id ]]; then
    [[ $run_id =~ ^[1-9][0-9]*$ ]] || { echo 'Invalid tag CI run ID.' >&2; exit 1; }
    # The run endpoint describes the current attempt, not the one we first saw.
    query=("$api/runs/$run_id")
else
    query=(--get --data-urlencode "head_sha=$sha" --data-urlencode "branch=$tag"
           --data-urlencode event=push "$api/workflows/ci.yml/runs")
fi
curl -q --proto '=https' -fsS --max-time 30 --retry 2 "${query[@]}" |
    jq -er --arg sha "$sha" --arg tag "$tag" --arg run_id "$run_id" '
        def matches:
            .head_sha == $sha and .head_branch == $tag and .event == "push" and
            .path == ".github/workflows/ci.yml" and .head_repository.full_name == "zzwong/rex-ox";
        if $run_id == "" then
            [.workflow_runs[] | select(matches)] | max_by(.id)
        else
            select(matches and (.id | tostring) == $run_id)
        end |
        select((.id | type) == "number" and .status == "completed" and .conclusion == "success") | .id' || {
    echo 'The tag needs a successful contributor check run. Check the tag on the Actions page and run again.' >&2
    exit 1
}
