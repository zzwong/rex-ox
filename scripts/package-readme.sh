#!/bin/sh
# Run from the source root so CI can check the package text without a build.
set -eu
export LC_ALL=C
version=$1
readme=$2

# Docs outside the package link to this version's tag on GitHub.
# Contribution and security links use sections in this packaged README.
# The changelog and licence link to the installed copies.
grep -Fxq -- '- [Contributing](CONTRIBUTING.md)' README.md
grep -Fxq -- '- [Security policy](SECURITY.md)' README.md
source_url="https://github.com/zzwong/rex-ox/blob/v$version"
# The installed README fetches nothing: blocks between omit markers hold
# the screenshots, clips and remote badges.
test "$(grep -c '^<!-- package: omit -->$' README.md)" = \
    "$(grep -c '^<!-- /package: omit -->$' README.md)"
sed -e '/^<!-- package: omit -->$/,/^<!-- \/package: omit -->$/d' \
    -e 's|src="packaging/linux/\(icons/hicolor/256x256/apps/io\.github\.zzwong\.RexOx\.png\)"|src="../../\1"|' \
    -e "s|](docs/|]($source_url/docs/|g" \
    -e "s|](packaging/|]($source_url/packaging/|g" \
    -e 's|](CONTRIBUTING\.md)|](#packaged-contribution-notes)|g' \
    -e 's|](SECURITY\.md)|](#packaged-security-policy)|g' \
    -e 's|](LICENSE)|](../../licenses/rex-ox/LICENSE)|g' \
    README.md | cat -s > "$readme"
cat >> "$readme" <<'EOF'

## Packaged contribution notes

This package contains the clients, not a source checkout. See the
[changelog](CHANGELOG.md) for changes and the
[security policy](#packaged-security-policy) for confidential reporting guidance.

## Packaged security policy

EOF
# Preserve the reviewed Markdown bytes rather than maintaining a second policy.
grep -Fxq -- '# Security policy' SECURITY.md
cat SECURITY.md >> "$readme"
grep -Fxq -- '- [Contributing](#packaged-contribution-notes)' "$readme"
grep -Fxq -- '- [Security policy](#packaged-security-policy)' "$readme"
grep -Fxq -- '## Packaged contribution notes' "$readme"
grep -Fxq -- '## Packaged security policy' "$readme"
if grep -Eq '\]\([^)]*(CONTRIBUTING|SECURITY)\.md\)' "$readme"; then
    echo "Unexpected source policy link in packaged README" >&2
    exit 1
fi
