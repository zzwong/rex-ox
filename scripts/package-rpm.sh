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
arch=$(uname -m)
case $arch in
    x86_64|aarch64) ;;
    *) echo 'package-rpm: use a native x86-64 or AArch64 builder' >&2; exit 1 ;;
esac
if [ "$(rpm --eval '%{_arch}')" != "$arch" ]; then
    echo "package-rpm: the RPM build architecture must match the host ($arch)" >&2
    exit 1
fi
name=${archive##*/}
version=${name#rex-ox-}
version=${version%-linux-"$arch".tar.gz}
if [ "$name" != "rex-ox-$version-linux-$arch.tar.gz" ] ||
   ! printf '%s\n' "$version" | grep -Exq '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)'; then
    echo "package-rpm: expected rex-ox-X.Y.Z-linux-$arch.tar.gz" >&2
    exit 1
fi
build=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-rpmbuild.XXXXXX")
trap 'rm -rf -- "$build"' EXIT
mkdir -p "$build/SOURCES"
cp -- "$archive" "$build/SOURCES/$name"
cp -- "$here/packaging/linux/io.github.zzwong.RexOx.metainfo.xml" "$build/SOURCES/"
rpmbuild -bb --target "$arch" \
    --define "_topdir $build" --define "_tmppath $build" \
    --define "version $version" "$here/packaging/linux/rex-ox.spec"
rpm="rex-ox-$version-1.$arch.rpm"
install -Dm644 "$build/RPMS/$arch/$rpm" "$out/$rpm"
echo "rpm: $out/$rpm"
