#!/usr/bin/env bash
# Check that the repo-sign environment is an approval gate.
#
#   check-environment.sh            before the signing job asks for approval
#   check-environment.sh approved   in the signing job, after approval
#
# Needs a read-only token with actions: read in GH_TOKEN.
set +x
set -euo pipefail

refuse() { printf 'Check repo-sign: %s\n' "$*" >&2; exit 1; }
api() { gh api --hostname github.com --method GET "$@"; }

[[ $# == 0 || $# == 1 && $1 == approved ]] || refuse 'Usage: check-environment.sh [approved]'
: "${GH_TOKEN:?Pass a read-only GitHub token to this step.}"
repo=repos/zzwong/rex-ox environment=repo-sign

# A named environment alone is not an approval gate. GitHub creates a
# missing one with no protection rules when a job that names it starts.
config=$(api "$repo/environments/$environment" |
    jq -ers --arg name "$environment" '
        def positive: type == "number" and . > 0 and floor == . and . <= 9007199254740991;
        select(length == 1) | .[0] |
        select(.name == $name and (.id | positive) and .can_admins_bypass == false and
            .deployment_branch_policy.custom_branch_policies == true and
            .deployment_branch_policy.protected_branches == false) |
        .id as $id | [.protection_rules[] | select(.type == "required_reviewers")] |
        select(length == 1) | .[0].reviewers | select(length == 1) | .[0] |
        select(.type == "User" and (.reviewer.id | positive)) |
        [$id, .reviewer.id] | @tsv') ||
    refuse "Configure $environment with one required reviewer (a user), no administrator bypass, and selected branches and tags."
IFS=$'\t' read -r id reviewer <<< "$config"

api "$repo/environments/$environment/deployment-branch-policies" |
    jq -es '
        length == 1 and (.[0] | .total_count == 2 and (.branch_policies | length) == 2 and
            ([.branch_policies[] | [.type, .name]] | sort) == [["branch", "main"], ["tag", "v*"]])' >/dev/null ||
    refuse "Limit $environment to the branch main and the tag pattern v*."

if [[ $# == 1 ]]; then
    [[ ${GITHUB_RUN_ID:-} =~ ^[1-9][0-9]{0,19}$ ]] || refuse 'Run this check inside the signing job.'
    # GitHub enforces the approval. The history confirms a review by the
    # required reviewer exists, but does not bind it to one attempt.
    api "$repo/actions/runs/$GITHUB_RUN_ID/approvals" |
        jq -es --arg name "$environment" --arg id "$id" --arg reviewer "$reviewer" '
            length == 1 and (.[0] | any(.[]; .state == "approved" and (.user.id | tostring) == $reviewer and
                any(.environments[]; .name == $name and (.id | tostring) == $id)))' >/dev/null ||
        refuse 'The run has no approval for this environment from its required reviewer.'
fi
echo "$environment requires approval from one reviewer and admits only main and v* tags."
