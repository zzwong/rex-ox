#!/usr/bin/env bash
# Run after the protected write approval, with only the checked package files.
set -euo pipefail
: "${GH_TOKEN:?Configure the public release credential in the draft environment.}"
repo=zzwong/rex-ox
builds="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs"
x86="$RUNNER_TEMP/packages/x86_64"
arm="$RUNNER_TEMP/packages/aarch64"
tar_name=rex-ox-$VERSION-linux-x86_64.tar.gz
rpm_name=rex-ox-$VERSION-1.x86_64.rpm
assets=("$x86/$tar_name" "$x86/SHA256SUMS" "$x86/$rpm_name" "$x86/$rpm_name.sha256")

# Private workflow URLs belong in the run summary, not in public release notes.
printf -v notes 'These packages contain rex-gui and rex-tui, not a Rex server.\n\nSource commit: %s.\n\n' "$SHA"
notes+=$(jq -r '"- Linux x86-64: tarball and Fedora 44 RPM. Requires glibc \(.glibc) or newer."' "$x86/package-receipt.json")
if [[ $ARM_RESULT == success ]]; then
    assets+=("$arm/rex-ox-$VERSION-linux-aarch64.tar.gz" "$arm/SHA256SUMS-aarch64")
    notes+=$'\n'
    notes+=$(jq -r '"- Linux AArch64: tarball. Requires glibc \(.glibc) or newer."' "$arm/package-receipt.json")
else
    notes+=$'\n- Linux AArch64: not included. The build did not pass.'
fi
printf 'Verified packages for %s: [controller run](%s/%s).\n' "$SHA" "$builds" "$GITHUB_RUN_ID" >> "$GITHUB_STEP_SUMMARY"

tags=$(gh api --paginate "repos/$repo/releases?per_page=100" --jq '.[].tag_name')
if grep -Fxq -- "$TAG" <<< "$tags"; then
    echo 'A release already exists for this tag. No files or notes were changed.' >> "$GITHUB_STEP_SUMMARY"
    exit 0
fi
# Recheck the pinned run's current attempt after approval, before writing.
bash "$(dirname "$0")/require-tag-ci.sh" "$SHA" "$TAG" "${TAG_CI_RUN_ID:?Missing tag CI run ID}" >/dev/null
gh release create "$TAG" "${assets[@]}" --repo "$repo" --verify-tag --draft \
    --title "Rex Ox $TAG" --notes "$notes"
