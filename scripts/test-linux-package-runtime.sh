#!/usr/bin/env bash
# Smoke-test release bytes in a fresh Ubuntu 24.04 container.
set -euo pipefail

usage() {
    cat <<'HELP'
usage: test-linux-package-runtime.sh [--native] --rex PATH ARCHIVE VERSION COMMIT TARGET
       test-linux-package-runtime.sh [--native] --prepare TARGET
TARGET: x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu
COMMIT: exact build revision printed by --version (CI uses the short Git SHA)
CONTAINER_ENGINE: docker (default) or podman
SMOKE_API_REVISION: expected revision (defaults to REX_OX_API_REVISION if set,
                    otherwise 31)
REX_OX_API_REVISION: optional client cap (20 by default when testing r20)

Run with a local container engine on a Linux host that matches TARGET. The
smoke runs offline. Pass --rex PATH to an approved lab fixture for TARGET and
install readelf (binutils) on the host. Never pass the installed Rex server.
--native is accepted and has no effect.
HELP
}

prepare=false
rex=
while [[ ${1:-} == -* ]]; do
    case $1 in
        -h|--help) usage; exit 0 ;;
        --native) ;;
        --prepare) prepare=true ;;
        --rex)
            [[ -n ${2:-} && $2 != --* ]] || { usage >&2; exit 2; }
            rex=$2
            shift
            ;;
        --) shift; break ;;
        *) usage >&2; exit 2 ;;
    esac
    shift
done
if $prepare; then
    [[ $# == 1 ]] || { usage >&2; exit 2; }
    target=$1
else
    [[ $# == 4 ]] || { usage >&2; exit 2; }
    version=$2
    commit=$3
    target=$4
fi
case $target in
    x86_64-unknown-linux-gnu) arch=x86_64; guest=amd64; machine='Advanced Micro Devices X86-64' ;;
    aarch64-unknown-linux-gnu) arch=aarch64; guest=arm64; machine=AArch64 ;;
    *) printf 'Unsupported runtime target: %s\n' "$target" >&2; exit 2 ;;
esac
if [[ $(uname -m) != "$arch" || $(dpkg --print-architecture) != "$guest" ]]; then
    printf 'Native target %s requires an %s host with dpkg architecture %s.\n' "$target" "$arch" "$guest" >&2
    exit 2
fi
platform=linux/$guest
base=docker.io/library/ubuntu:24.04@sha256:9a04f13b3f80ef056361e30868593b1cfd2279fe19e4081cb93a90bf56819d6a
if [[ $guest == arm64 ]]; then
    base=docker.io/library/ubuntu@sha256:0441d7a15b4d567b3e581c598cea45bd2f38cb2834c3b706550c8bebf075064f
fi
network_opts=(--network=none)
if ! $prepare && [[ -z $rex ]]; then
    echo 'Native smoke requires --rex PATH to an approved lab fixture.' >&2
    exit 2
fi
here=$(dirname -- "$(realpath -e -- "$0")")
engine=${CONTAINER_ENGINE:-docker}
case $engine in
    docker) engine_opts=() ;;
    # Read the bind mounts without relabeling the checkout or the local fixture.
    podman) engine_opts=(--security-opt label=disable) ;;
    *) echo 'CONTAINER_ENGINE must be docker or podman.' >&2; exit 2 ;;
esac

runtime_image() {
    "$engine" build --quiet --platform "$platform" --build-arg "base=$base" \
        --build-arg "guest=$guest" \
        -f "$here/../packaging/linux/Dockerfile.smoke" "$here/../packaging/linux"
}

if $prepare; then
    runtime_image
    exit
fi
name="rex-ox-$version-linux-$arch.tar.gz"
if ! archive=$(realpath -e -- "$1") || [[ ! -f $archive || ${archive##*/} != "$name" ]]; then
    printf 'Expected a file named %s.\n' "$name" >&2
    exit 2
fi
cap=${REX_OX_API_REVISION:-}
revision=${SMOKE_API_REVISION:-${cap:-31}}
if [[ $revision == 20 && -z $cap ]]; then
    cap=20
fi
if [[ ! $revision =~ ^(2[0-9]|3[0-9]|4[0-9]|5[0-5])$ || ( -n $cap && ! $cap =~ ^(2[0-9]|3[0-9]|4[0-9]|5[0-5])$ ) ]]; then
    echo 'SMOKE_API_REVISION and REX_OX_API_REVISION must be between 20 and 55 when set.' >&2
    exit 2
fi

# Keep the relay's sibling imports available without a per-module mount list.
mounts=(--volume "$archive:/package/$name:ro"
    --volume "$here/smoke-linux-package.sh:/src/scripts/smoke-linux-package.sh:ro"
    --volume "$here/smoke-linux-pixels.py:/src/scripts/smoke-linux-pixels.py:ro"
    --volume "$here/../tools/lab:/src/tools/lab:ro")
installed_rex=$(type -P rex || true)
if ! rex=$(realpath -e -- "$rex") ||
   [[ ! -f $rex || ! -x $rex || $rex == /usr/bin/* || $rex == /usr/local/bin/* ||
      $rex -ef /usr/bin/rex || $rex -ef /usr/local/bin/rex || $rex -ef ${HOME:-}/.local/bin/rex ||
      $rex -ef $installed_rex ]]; then
    echo 'Use an approved executable from the lab fixtures, not an installed rex.' >&2
    exit 2
fi
if ! LC_ALL=C readelf -h -- "$rex" | awk -F ': *' -v machine="$machine" '
    /^ +Class:/   { elf64 = ($2 == "ELF64") }
    /^ +Data:/    { little_endian = ($2 ~ /little endian$/) }
    /^ +Type:/    { executable = ($2 ~ /^(DYN|EXEC) /) }
    /^ +Machine:/ { native = ($2 == machine); headers++ }
    END { exit !(headers == 1 && elf64 && little_endian && executable && native) }
'; then
    printf 'Native Rex fixture must be a little-endian %s ELF64 executable.\n' "$machine" >&2
    exit 2
fi
fixture=/fixture/rex
mounts+=(--volume "$rex:$fixture:ro")
# Reuse only the runtime package layer. Each revision gets a fresh container,
# its own verified fixture and its own unprivileged smoke process.
image=$(runtime_image)
exec "$engine" run --rm -i --platform "$platform" "${network_opts[@]}" --env TMPDIR=/var/tmp \
    "${engine_opts[@]}" "${mounts[@]}" "$image" bash -se -- "/package/$name" "$version" "$commit" \
    "$target" "$revision" "$cap" "$fixture" <<'RUNTIME'
set -euo pipefail
rex=$7
[[ $rex == /fixture/rex ]] || { echo 'Mount the approved Rex fixture at /fixture/rex.' >&2; exit 2; }
useradd --no-create-home --shell /bin/sh rex-smoke
runuser -u rex-smoke -- env -i PATH=/usr/bin:/bin TMPDIR="$TMPDIR" \
    SMOKE_API_REVISION="$5" REX_OX_API_REVISION="$6" SMOKE_REX_BIN="$rex" \
    bash /src/scripts/smoke-linux-package.sh --native "$1" "$2" "$3" "$4"
RUNTIME
