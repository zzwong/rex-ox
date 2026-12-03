#!/bin/sh
# Wrap the exact release archive without rebuilding either executable.
set -eu
if [ "$#" -ne 2 ]; then
    echo 'usage: package-rpm.sh ARCHIVE OUTPUT_DIRECTORY' >&2
    exit 2
fi
here=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
archive=$1
out=$2
name=${archive##*/}
version=${name#rex-ox-}
version=${version%-linux-x86_64.tar.gz}
if [ "$name" != "rex-ox-$version-linux-x86_64.tar.gz" ] ||
   ! printf '%s\n' "$version" | grep -Exq '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)'; then
    echo 'package-rpm: expected rex-ox-X.Y.Z-linux-x86_64.tar.gz' >&2
    exit 1
fi
build=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-rpmbuild.XXXXXX")
trap 'rm -rf -- "$build"' EXIT
mkdir -p "$build/SOURCES"
cp -- "$archive" "$build/SOURCES/$name"
cp -- "$here/packaging/linux/io.github.zzwong.RexOx.metainfo.xml" "$build/SOURCES/"
rpmbuild -bb --target x86_64 \
    --define "_topdir $build" --define "_tmppath $build" \
    --define "version $version" "$here/packaging/linux/rex-ox.spec"
rpm="rex-ox-$version-1.x86_64.rpm"
install -Dm644 "$build/RPMS/x86_64/$rpm" "$out/$rpm"
echo "rpm: $out/$rpm"
