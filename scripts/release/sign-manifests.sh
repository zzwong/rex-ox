#!/usr/bin/env bash
set +x
set -euo pipefail
umask 077

refuse() { printf 'Sign manifests: %s\n' "$*" >&2; exit 1; }
scripts=$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")
api() { gh api --hostname github.com --method GET "$@"; }

check_environment() {
    : "${GH_TOKEN:?Pass a read-only GitHub token to this step.}"
    local environment pattern config id reviewer repo=repos/zzwong/rex-ox
    case $1 in
        release) environment=release-sign pattern='v*' ;;
        rehearse) environment=rehearsal-sign pattern='rehearsal-linux-*' ;;
        draft) environment=release-draft pattern='v*' ;;
        *) refuse 'Choose rehearsal signing, release signing or release drafting.' ;;
    esac
    # A named environment alone is not an approval gate. GitHub can create
    # a missing one with no protection rules when the deployment starts.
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
            [$id, .reviewer.id] | @tsv') || refuse "Configure $environment with one required reviewer (user), no admin bypass, and custom tag policies."
    IFS=$'\t' read -r id reviewer <<< "$config"
    api "$repo/environments/$environment/deployment-branch-policies" |
        jq -es --arg pattern "$pattern" '
            length == 1 and (.[0] | .total_count == 1 and (.branch_policies | length) == 1 and
                .branch_policies[0].type == "tag" and .branch_policies[0].name == $pattern)' >/dev/null ||
        refuse "Restrict $environment to only the $pattern tag pattern."
    if [[ ${2:-} == approved ]]; then
        # GitHub enforces approval on this deployment. The history endpoint
        # confirms a review exists, but does not bind it to an attempt.
        api "$repo/actions/runs/$GITHUB_RUN_ID/approvals" |
            jq -es --arg name "$environment" --arg id "$id" --arg reviewer "$reviewer" '
                length == 1 and (.[0] | any(.[]; .state == "approved" and (.user.id | tostring) == $reviewer and
                    any(.environments[]; .name == $name and (.id | tostring) == $id)))' >/dev/null ||
            refuse 'The run has no approval for this environment from its required reviewer.'
    fi
    if [[ $1 == draft ]]; then
        printf '%s:%s\n' "$id" "$reviewer"
    fi
}

if [[ $# == 2 && $1 == environment || $# == 3 && $1 == environment && $2 == draft && $3 == approved ]]; then
    check_environment "$2" "${3:-}"
    exit
fi
[[ $# == 1 && $1 == preflight || $# == 2 && ( $1 == sign || $1 == verify ) ]] ||
    refuse 'Usage: sign-manifests.sh environment MODE | preflight | sign PRIVATE_DIR | verify PRIVATE_DIR'

admit() {
    local number='(0|[1-9][0-9]{0,9})' positive='^[1-9][0-9]{0,19}$' digest
    [[ ${GITHUB_SERVER_URL:-} == https://github.com && ${GITHUB_REPOSITORY:-} == zzwong/rex-ox &&
       ${GITHUB_EVENT_NAME:-} == workflow_dispatch && ${GITHUB_REF_TYPE:-} == tag &&
       ${GITHUB_REF_PROTECTED:-} == true ]] || refuse 'Use a protected tag dispatch in zzwong/rex-ox.'
    [[ ${SOURCE_SHA:-} =~ ^[0-9a-f]{40}$ && $SOURCE_SHA == "${GITHUB_SHA:-}" &&
       $SOURCE_SHA == "${GITHUB_WORKFLOW_SHA:-}" && ${VERSION:-} =~ ^$number\.$number\.$number$ &&
       ${GITHUB_REF:-} == "refs/tags/${TAG:-}" &&
       ${GITHUB_WORKFLOW_REF:-} == "zzwong/rex-ox/.github/workflows/release-linux.yml@$GITHUB_REF" ]] ||
        refuse 'The tag, workflow and source must match the admitted commit.'
    case ${MODE:-} in
        release) [[ ${ENABLE_RELEASE_SIGNING:-} == true && $TAG == "v$VERSION" && $TAG != v1.0.0 ]] ||
            refuse 'Release signing requires ENABLE_RELEASE_SIGNING=true and the exact version tag other than v1.0.0.' ;;
        rehearse) [[ ${ENABLE_REHEARSAL_SIGNING:-} == true && $TAG =~ ^rehearsal-linux-[0-9]{1,64}$ ]] ||
            refuse 'Rehearsal signing requires ENABLE_REHEARSAL_SIGNING=true and a rehearsal-linux-<digits> tag.' ;;
        *) refuse 'Choose rehearse or release.' ;;
    esac
    [[ ${CLEARED_SOURCE:-} == "$GITHUB_REF@$SOURCE_SHA" ]] ||
        refuse 'Review redistribution and privacy for this tag and commit before setting LINUX_CANDIDATE_PUBLIC_REF.'
    [[ ${GITHUB_RUN_ID:-} =~ $positive && ${GITHUB_RUN_ATTEMPT:-} =~ $positive &&
       ${CI_RUN:-} =~ $positive && ${CI_ATTEMPT:-} =~ $positive && ${MANIFEST_ID:-} =~ $positive &&
       ${SOURCE_ATTEMPT:-} == "$GITHUB_RUN_ATTEMPT" ]] ||
        refuse 'The approval must cover the current candidate attempt and its recorded CI and manifest artifact.'
    for digest in "${MANIFEST_DIGEST:-}" "${X86_MANIFEST_SHA:-}" "${ARM_MANIFEST_SHA:-}" "${DEB_MANIFEST_SHA:-}"; do
        [[ $digest =~ ^[0-9a-f]{64}$ ]] || refuse 'Expected a SHA-256 for the archive and each approved manifest.'
    done
    # Require the signing capability separately from deployment approval.
    # It is not passed to the API checks or offline verifier.
    [[ -n ${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-} && ${ACTIONS_ID_TOKEN_REQUEST_URL:-} == https://* ]] ||
        refuse 'GitHub Actions must provide OIDC token credentials (id-token: write) to the signing job.'
}

current_attempt() {
    local runs="repos/zzwong/rex-ox/actions/runs/$GITHUB_RUN_ID"
    api "$runs/attempts/$GITHUB_RUN_ATTEMPT/jobs?per_page=100" |
        jq -es --arg run "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" --arg sha "$SOURCE_SHA" '
            length == 1 and (.[0] | .total_count == (.jobs | length) and
                ([.jobs[] | select(.name == "Verify packages and prepare unsigned manifests")] |
                 length == 1 and (.[0] | (.run_id | tostring) == $run and .head_sha == $sha and
                    ((has("run_attempt") | not) or (.run_attempt | tostring) == $attempt) and
                    .status == "completed" and .conclusion == "success")))' >/dev/null &&
    api "$runs" |
        jq -es --arg run "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" --arg sha "$SOURCE_SHA" '
            length == 1 and (.[0] | (.id | tostring) == $run and (.run_attempt | tostring) == $attempt and
                .head_sha == $sha and .event == "workflow_dispatch" and .status == "in_progress")' >/dev/null ||
        refuse 'Package verification did not pass on the current candidate attempt. Rerun all jobs and review again.'
}

check_manifest_artifact() {
    api "repos/zzwong/rex-ox/actions/artifacts/$MANIFEST_ID" |
        jq -es --arg id "$MANIFEST_ID" --arg digest "sha256:$MANIFEST_DIGEST" --arg run "$GITHUB_RUN_ID" \
            --arg sha "$SOURCE_SHA" --arg name "linux-manifests-$SOURCE_SHA-attempt-$GITHUB_RUN_ATTEMPT" '
            length == 1 and (.[0] | (.id | tostring) == $id and .name == $name and .digest == $digest and
                .expired == false and (.workflow_run.id | tostring) == $run and .workflow_run.head_sha == $sha and
                (.size_in_bytes | type) == "number" and .size_in_bytes > 0 and .size_in_bytes <= 114688)' >/dev/null ||
        refuse 'The approved manifest artifact is missing, stale, oversized or has a different digest.'
}

recheck_source_and_ci() {
    # Use the original admission checks so changes on GitHub cannot be hidden
    # by an older checkout or a successful job carried over from another attempt.
    GITHUB_OUTPUT=/dev/null bash "$scripts/approved-source.sh" "$MODE" "$SOURCE_SHA"
    GITHUB_OUTPUT=/dev/null GITHUB_STEP_SUMMARY=/dev/null \
        bash "$scripts/require-tag-ci.sh" "$TAG" "$SOURCE_SHA" "$CI_RUN" "$CI_ATTEMPT"
    current_attempt
}

admit
# Keep ambient credentials out of the admission checks and offline verifier.
oidc_url=$ACTIONS_ID_TOKEN_REQUEST_URL oidc_token=$ACTIONS_ID_TOKEN_REQUEST_TOKEN
unset ACTIONS_ID_TOKEN_REQUEST_URL ACTIONS_ID_TOKEN_REQUEST_TOKEN
: "${RUNNER_TEMP:?Use the private GitHub runner directory.}"
: "${GH_TOKEN:?Pass the read-only GitHub token to this step.}"
case $1 in
    preflight)
        current_attempt
        check_environment "$MODE" approved
        check_manifest_artifact
        scratch=$(mktemp -d -- "$RUNNER_TEMP/release-sign.XXXXXXXX")
        printf 'scratch=%s\n' "$scratch" >> "$GITHUB_OUTPUT"
        ;;
    sign|verify)
        scratch=$2
        [[ $(dirname -- "$scratch") == "$RUNNER_TEMP" && $(basename -- "$scratch") == release-sign.???????? &&
           -d $scratch && ! -L $scratch && -O $scratch && $(stat -c %a -- "$scratch") == 700 ]] ||
            refuse 'Use the new private directory created by the signing job.'
        if [[ $1 == sign ]]; then
            /usr/bin/python3 -I -B "$scripts/fetch-cosign.py" "$scratch/cosign"
            recheck_source_and_ci
            check_environment "$MODE" approved
            check_manifest_artifact
            names=$(/usr/bin/python3 -I -B "$scripts/check-proofs.py" stage "$scratch")
            mapfile -t documents <<< "$names"
            [[ ${#documents[@]} == 3 ]] || refuse 'Expected exactly three staged manifests.'
            (
                cd -- "$scratch/documents"
                for doc in "${documents[@]}"; do
                    # Start with empty Cosign state and use only GitHub's ambient OIDC.
                    # Never print service responses, which may contain credentials.
                    if ! (
                        export LC_ALL=C HOME=$scratch XDG_CACHE_HOME=$scratch XDG_CONFIG_HOME=$scratch TMPDIR=$scratch
                        export ACTIONS_ID_TOKEN_REQUEST_URL=$oidc_url ACTIONS_ID_TOKEN_REQUEST_TOKEN=$oidc_token
                        unset GH_TOKEN GITHUB_TOKEN
                        exec /usr/bin/python3 -I -B -c '
import os, sys
keep = ("LC_ALL", "HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "TMPDIR",
        "ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_ID_TOKEN_REQUEST_TOKEN")
os.execve(sys.argv[1], sys.argv[1:], {key: os.environ[key] for key in keep})
' "$scratch/cosign" sign-blob --yes --signing-config "$scratch/sigstore-signing-config.json" \
                            --trusted-root "$scratch/sigstore-trusted-root.json" --bundle "$doc.sigstore.json" -- "$doc"
                    ) </dev/null >/dev/null 2>&1; then
                        refuse "Cosign did not produce a bundle for $doc. Check OIDC and Sigstore status, then review and approve a new candidate."
                    fi
                    /usr/bin/python3 -I -B "$scripts/check-proofs.py" log-index "$doc.sigstore.json"
                done
            )
        else
            recheck_source_and_ci
            /usr/bin/python3 -I -B "$scripts/check-proofs.py" publish "$scratch"
        fi
        ;;
esac
