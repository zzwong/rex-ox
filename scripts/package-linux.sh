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
zig_out_file=
usage() {
    echo 'usage: package-linux.sh [--tar-only | --compile-only] [--timings] [--ghostty-zig-out FILE] | --version' >&2
    exit 2
}
while [ "$#" -gt 0 ]; do
    case $1 in
        --tar-only) rpm=0 ;;
        --timings) timings=--timings ;;
        --compile-only) compile_only=1 ;;
        --ghostty-zig-out)
            [ "$#" -gt 1 ] && [ -n "$2" ] || usage
            zig_out_file=$2
            shift
            ;;
        *) usage ;;
    esac
    shift
done
target=${CARGO_BUILD_TARGET:-$(rustc -vV | awk '/^host: / {print $2}')}
case $target in
    x86_64-unknown-linux-gnu) arch=x86_64; machine='Advanced Micro Devices X86-64'; loader=/lib64/ld-linux-x86-64.so.2 ;;
    aarch64-unknown-linux-gnu) arch=aarch64; machine=AArch64; loader=/lib/ld-linux-aarch64.so.1 ;;
    *) echo "package-linux: unsupported Rust target $target" >&2; exit 2 ;;
esac
export LC_ALL=C AWS_LC_SYS_USE_SYSTEM=0 AWS_LC_SYS_STATIC=1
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

build_clients() {
    cargo build --config "$here/packaging/linux/cargo-release.toml" --locked --release "$@" \
        -p rex-gui -p rex-tui ${timings:+"$timings"}
}
started=$(date +%s)
if [ "$arch" = aarch64 ] || [ -n "$zig_out_file" ]; then
    # Cargo identifies the linked archive even with a split build directory
    # or a cached library. A directory glob could pick up an older build.
    command -v python3 >/dev/null || { echo 'package-linux: Python 3 is required to locate the linked libghostty-vt archive' >&2; exit 1; }
    messages=$(mktemp "${TMPDIR:-/var/tmp}/rex-ox-cargo.XXXXXX")
    trap 'rm -f -- "$messages"' EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    build_clients "$@" --message-format=json-render-diagnostics > "$messages"
    printf 'release build seconds: %s\n' "$(($(date +%s) - started))"
    lib_dir=$(python3 -I -B - "$messages" <<'PY'
import json
import sys
from pathlib import Path

archives = []
with open(sys.argv[1], encoding="utf-8", errors="replace") as stream:
    for line in stream:
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            msg = None
        if not isinstance(msg, dict) or "reason" not in msg:
            sys.stderr.write(line)
        elif (msg["reason"] == "build-script-executed"
              and "#ghostty-vt-sys@" in msg["package_id"]
              and "static=ghostty-vt" in msg["linked_libs"]):
            archives.extend(Path(path.removeprefix("native="))
                            for path in msg["linked_paths"] if path.startswith("native="))
if len(archives) != 1 or not (archives[0] / "libghostty-vt.a").is_file():
    sys.exit("package-linux: expected one linked libghostty-vt archive from Cargo")
print(archives[0])
PY
    )
else
    build_clients "$@"
    printf 'release build seconds: %s\n' "$(($(date +%s) - started))"
fi

if [ "$arch" = aarch64 ]; then
    # readelf understands foreign archives without an architecture-specific objdump.
    vt=$(readelf -h "$lib_dir/libghostty-vt.a")
    printf '%s\n' "$vt" | awk -v machine="$machine" '
        /^File:/ { members++ }
        /Machine:/ { seen++; if ($NF != machine) wrong++ }
        END {
            if (!seen || wrong || seen != members) exit 1
            printf "libghostty-vt.a: %d %s ELF members\n", seen, machine
        }' || { echo "package-linux: wrong architecture in libghostty-vt.a" >&2; exit 1; }
fi
if [ -n "$zig_out_file" ]; then
    zig_out=${lib_dir%/lib}
    case $lib_dir in
        */zig-out/lib) [ -f "$zig_out/include/ghostty/vt.h" ] || zig_out= ;;
        *) zig_out= ;;
    esac
    [ -n "$zig_out" ] || { echo 'package-linux: expected libghostty-vt and headers from Zig' >&2; exit 1; }
    printf '%s\n' "$zig_out" > "$zig_out_file"
    echo 'libghostty-vt: built with Zig in the release build'
fi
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
