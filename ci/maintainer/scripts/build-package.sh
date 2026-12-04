#!/usr/bin/env bash
# Runs only on a disposable runner, from the already checked release source.
set -euo pipefail
arch=$1 version=$2 sha=$3 out=$4
: "${REX_FIXTURE:?Set the approved Rex runtime fixture path in the controller.}"
[[ $(git rev-parse HEAD) == "$sha" && $(uname -m) == x86_64 ]]
commit=$(git rev-parse --short=7 HEAD)
target=$arch-unknown-linux-gnu
asset=rex-ox-$version-linux-$arch.tar.gz
mkdir "$out"

build=(scripts/build-cache.sh run --ensure -- scripts/package-linux.sh --tar-only --timings)
case $arch in
    x86_64)
        scripts/native-release-cache.sh packages
        manifest=SHA256SUMS
        ;;
    aarch64)
        build=(scripts/build-linux-aarch64.sh "${build[@]}")
        manifest=SHA256SUMS-aarch64
        ;;
    *) exit 2 ;;
esac
scripts/ci.sh start smoke-runtime scripts/test-linux-package-runtime.sh --prepare "$target"
"${build[@]}" | tee "$RUNNER_TEMP/package.log"
glibc=$(awk '/^requires: glibc [0-9.]+ or newer$/ { print $3 }' "$RUNNER_TEMP/package.log")
install -m 644 "target/package/$asset" "$out/$asset"
(cd "$out" && sha256sum -- "$asset" > "$manifest")

scripts/ci.sh wait smoke-runtime
SMOKE_API_REVISION=24 scripts/test-linux-package-runtime.sh --rex "$REX_FIXTURE" "$out/$asset" "$version" "$commit" "$target"
if [[ $arch == aarch64 ]]; then
    SMOKE_API_REVISION=20 scripts/test-linux-package-runtime.sh --rex "$REX_FIXTURE" "$out/$asset" "$version" "$commit" "$target"
else
    rpm=rex-ox-$version-1.x86_64.rpm
    image=$(docker build --quiet -f packaging/linux/Dockerfile.rpm packaging/linux)
    docker run --rm --env TMPDIR=/var/tmp \
        --volume "$PWD/scripts/package-rpm.sh:/src/scripts/package-rpm.sh:ro" \
        --volume "$PWD/packaging/linux:/src/packaging/linux:ro" \
        --volume "$out:/package" "$image" /src/scripts/package-rpm.sh "/package/$asset" /package
    (cd "$out" && sha256sum -- "$rpm" > "$rpm.sha256")
    docker run --rm --env TMPDIR=/var/tmp \
        --volume "$out:/package:ro" \
        --volume "$PWD/scripts/smoke-linux-rpm.sh:/smoke-linux-rpm.sh:ro" \
        fedora:44 /smoke-linux-rpm.sh "/package/$asset" "$version" "$commit" "/package/$rpm"
fi
printf 'glibc=%s\n' "$glibc" >> "$GITHUB_OUTPUT"
