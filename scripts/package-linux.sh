#!/bin/sh
# Builds release binaries and packs them as a tarball and an RPM under
# target/package/. The RPM is built from the binaries already compiled here,
# not from source, so it needs no Rust or Zig to build.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
if ! printf '%s\n' "$version" | grep -Exq '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)'; then
    echo 'package-linux: expected a numeric workspace version X.Y.Z' >&2
    exit 1
fi
rpm=1
if [ "$#" -eq 1 ] && [ "$1" = --version ]; then
    printf '%s\n' "$version"
    exit 0
fi
timings=
compile_only=0
for arg do
    case $arg in
        --tar-only) rpm=0 ;;
        --timings) timings=--timings ;;
        --compile-only) compile_only=1 ;;
        *) echo 'usage: package-linux.sh [--tar-only | --compile-only] [--timings] | --version' >&2; exit 2 ;;
    esac
done
target=${CARGO_BUILD_TARGET:-$(rustc -vV | awk '/^host: / {print $2}')}
case $target in
    x86_64-unknown-linux-gnu)
        arch=x86_64; machine='Advanced Micro Devices X86-64'; loader=/lib64/ld-linux-x86-64.so.2
        export AWS_LC_SYS_USE_SYSTEM_x86_64_unknown_linux_gnu=0 ;;
    aarch64-unknown-linux-gnu)
        arch=aarch64; machine=AArch64; loader=/lib/ld-linux-aarch64.so.1
        export AWS_LC_SYS_USE_SYSTEM_aarch64_unknown_linux_gnu=0 ;;
    *) echo "package-linux: unsupported Rust target $target" >&2; exit 2 ;;
esac
# Ship the pinned AWS-LC sources. The target-specific setting above takes precedence.
export LC_ALL=C AWS_LC_SYS_USE_SYSTEM=0
build_dir=${CARGO_TARGET_DIR:-target}
# Keep implicit native builds in Cargo's native cache layout.
if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
    set -- --target "$target"
    build_dir="$build_dir/$target"
else
    set --
fi
out="$here/target/package"
name="rex-ox-$version-linux-$arch"
stage="$out/$name"

if [ "$arch" = aarch64 ]; then
    # readelf understands foreign archives without an architecture-specific objdump.
    vt=$(readelf -h "${GHOSTTY_VT_LIB_DIR:?build ARM packages through scripts/build-cache.sh}/libghostty-vt.a")
    printf '%s\n' "$vt" | awk -v machine="$machine" '
        /^File:/ { members++ }
        /Machine:/ { seen++; if ($NF != machine) wrong++ }
        END {
            if (!seen || wrong || seen != members) exit 1
            printf "libghostty-vt.a: %d %s ELF members\n", seen, machine
        }' || { echo "package-linux: wrong architecture in libghostty-vt.a" >&2; exit 1; }
fi
started=$(date +%s)
cargo build --locked --release "$@" -p rex-gui -p rex-tui ${timings:+"$timings"}
printf 'release build seconds: %s\n' "$(($(date +%s) - started))"
[ "$compile_only" -eq 0 ] || exit 0

rm -rf "$stage"
for bin in rex-gui rex-tui; do
    binary="$build_dir/release/$bin"
    actual_machine=$(readelf -h "$binary" | awk -F ': *' '/Machine:/ {print $2}')
    actual_loader=$(readelf -l "$binary" | awk '/Requesting program interpreter:/ {sub(/]$/, "", $NF); print $NF}')
    if [ "$actual_machine" != "$machine" ] || [ "$actual_loader" != "$loader" ]; then
        echo "package-linux: unexpected ELF machine or interpreter for $binary: $actual_machine / $actual_loader" >&2
        exit 1
    fi
    printf '%s: %s; interpreter: %s\n' "$bin" "$machine" "$loader"
    sh scripts/check-linux-needed.sh "$binary"
    install -Dm755 "$binary" "$stage/bin/$bin"
done
install -Dm644 packaging/linux/io.github.zzwong.RexOx.desktop "$stage/share/applications/io.github.zzwong.RexOx.desktop"
for size in 16 24 32 48 64 128 256 512; do
    icon="icons/hicolor/${size}x${size}/apps/io.github.zzwong.RexOx.png"
    install -Dm644 "packaging/linux/$icon" "$stage/share/$icon"
done
readme="$stage/share/doc/rex-ox/README.md"
install -d "$(dirname "$readme")"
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
chmod 644 "$readme"
install -Dm644 CHANGELOG.md "$stage/share/doc/rex-ox/CHANGELOG.md"
install -Dm644 LICENSE "$stage/share/licenses/rex-ox/LICENSE"
python3 -I -B scripts/generate-linux-notices.py "$target" > "$stage/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
chmod 644 "$stage/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
# Root owns the entries, so unpacking as root doesn't hand the files to
# whichever account has the builder's numeric ID on that machine.
tar -C "$out" --sort=name --owner=0 --group=0 --numeric-owner -czf "$out/$name.tar.gz" "$name"
echo "tarball: $out/$name.tar.gz"
# The symbol versions are the floor, not necessarily the sysroot's version.
versions=$(readelf --version-info "$stage/bin/rex-gui" "$stage/bin/rex-tui")
glibc=$(printf '%s\n' "$versions" | grep -Eo 'GLIBC_[0-9]+(\.[0-9]+)+' | sort -uV | tail -n1)
[ -n "$glibc" ] || { echo 'package-linux: no glibc symbol versions found' >&2; exit 1; }
echo "requires: glibc ${glibc#GLIBC_} or newer"

if [ "$rpm" -eq 1 ] && [ "$arch" = x86_64 ] && command -v rpmbuild >/dev/null; then
    if rpm -q --quiet redhat-rpm-config appstream desktop-file-utils; then
        scripts/package-rpm.sh "$out/$name.tar.gz" "$out/rpmbuild/RPMS/$arch"
    else
        echo 'package-linux: skipping optional RPM; install redhat-rpm-config, appstream and desktop-file-utils' >&2
    fi
fi
