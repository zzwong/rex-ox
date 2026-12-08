#!/usr/bin/env bash
set +x
set -euo pipefail
umask 077

if [[ $# != 1 || ${MODE:-} != release || ${ENABLE_BINARY_DRAFTS:-} != true || ${TAG:-} == v1.0.0 ]]; then
    echo 'Create draft: Use the approved release job on a version tag other than v1.0.0 with ENABLE_BINARY_DRAFTS=true.' >&2
    exit 1
fi
: "${GH_TOKEN:?Create draft: Pass the release job token to this step.}"
scripts=$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")
exec /usr/bin/python3 -I -B "$scripts/assemble-draft.py" create --scratch "$1"
