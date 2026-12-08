#!/usr/bin/env bash
# Smoke-test release bytes in a fresh Ubuntu 24.04 container.
set -euo pipefail

usage() {
    cat <<'HELP'
usage: test-linux-package-runtime.sh [--rex PATH] ARCHIVE VERSION COMMIT TARGET
       test-linux-package-runtime.sh --native [--image IMAGE_ID] --rex PATH ARCHIVE VERSION COMMIT TARGET
       test-linux-package-runtime.sh [--native] --prepare TARGET
TARGET: x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu
COMMIT: exact build revision printed by --version (CI uses the short Git SHA)
CONTAINER_ENGINE: docker (default) or podman
SMOKE_API_REVISION: expected revision (defaults to REX_OX_API_REVISION if set,
                    otherwise 31 in native mode or 24 in legacy mode)
REX_OX_API_REVISION: optional client cap (20 by default when testing r20)

Use --native with a local container engine on a Linux host that matches TARGET.
Native smoke runs offline. Pass --rex PATH to an approved lab fixture for TARGET
and install readelf (binutils) on the host. Never pass the installed Rex server.

Without --native, the amd64 guest runs ARM clients through QEMU. The default
server is SHA-verified preview.25. Override it with --rex PATH or SMOKE_REX_BIN
for an approved amd64 lab fixture. Test r24 with no overrides and the floor
with SMOKE_API_REVISION=20 (sets REX_OX_API_REVISION=20).
For local stable 1.0.1 verification without a cap:
  SMOKE_REX_BIN="$HOME/.local/share/rex-ox/servers/1.0.1/rex" \
    SMOKE_API_REVISION=31 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
For local snapshot.2742 verification:
  SMOKE_REX_BIN="$HOME/.local/share/rex-ox/servers/0.1.0-snapshot.2742/rex" \
    SMOKE_API_REVISION=27 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
For local snapshot.2683 verification:
  export SMOKE_REX_BIN="$HOME/.local/share/rex-ox/servers/0.1.0-snapshot.2683/rex"
  SMOKE_API_REVISION=25 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
  SMOKE_API_REVISION=20 REX_OX_API_REVISION=20 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
HELP
}

mode=legacy
prepare=false
rex=
image=
while [[ ${1:-} == -* ]]; do
    case $1 in
        -h|--help) usage; exit 0 ;;
        --native) mode=native ;;
        --prepare) prepare=true ;;
        --image)
            if [[ ! ${2:-} =~ ^(sha256:)?[0-9a-f]{64}$ ]]; then
                echo 'Use the image ID from --native --prepare.' >&2
                exit 2
            fi
            image=$2
            shift
            ;;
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
if [[ -n $image ]] && { $prepare || [[ $mode != native ]]; }; then
    echo '--image requires a native smoke run.' >&2
    exit 2
fi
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
platform=linux/amd64
base=docker.io/library/ubuntu:24.04@sha256:9a04f13b3f80ef056361e30868593b1cfd2279fe19e4081cb93a90bf56819d6a
default_revision=24
network_opts=()
if [[ $mode == native ]]; then
    if [[ $(uname -m) != "$arch" || $(dpkg --print-architecture) != "$guest" ]]; then
        printf 'Native target %s requires an %s host with dpkg architecture %s.\n' "$target" "$arch" "$guest" >&2
        exit 2
    fi
    platform=linux/$guest
    if [[ $guest == arm64 ]]; then
        base=docker.io/library/ubuntu@sha256:0441d7a15b4d567b3e581c598cea45bd2f38cb2834c3b706550c8bebf075064f
    fi
    default_revision=31
    network_opts=(--network=none)
    if ! $prepare && [[ -z $rex ]]; then
        echo 'Native smoke requires --rex PATH to an approved lab fixture.' >&2
        exit 2
    fi
else
    rex=${rex:-${SMOKE_REX_BIN:-}}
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
    local -a build_opts=()
    if [[ $engine == docker && ${DOCKER_BUILDKIT:-} == 1 ]]; then build_opts+=(--force-rm); fi
    "$engine" build "${build_opts[@]}" --quiet --platform "$platform" --build-arg "base=$base" \
        --build-arg "mode=$mode" --build-arg "guest=$guest" \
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
if [[ $mode == legacy && $(uname -m) != x86_64 ]]; then
    echo 'Run the legacy runtime harness on x86_64.' >&2
    exit 2
fi
cap=${REX_OX_API_REVISION:-}
revision=${SMOKE_API_REVISION:-${cap:-$default_revision}}
if [[ $revision == 20 && -z $cap ]]; then
    cap=20
fi
if [[ ! $revision =~ ^(2[0-9]|3[01])$ || ( -n $cap && ! $cap =~ ^(2[0-9]|3[01])$ ) ]]; then
    echo 'SMOKE_API_REVISION and REX_OX_API_REVISION must be between 20 and 31 when set.' >&2
    exit 2
fi

# Keep the relay's sibling imports available without a per-module mount list.
mounts=(--volume "$archive:/package/$name:ro"
    --volume "$here/smoke-linux-package.sh:/src/scripts/smoke-linux-package.sh:ro"
    --volume "$here/smoke-linux-pixels.py:/src/scripts/smoke-linux-pixels.py:ro"
    --volume "$here/../tools/lab:/src/tools/lab:ro")
fixture=
if [[ -n $rex ]]; then
    installed_rex=$(type -P rex || true)
    if ! rex=$(realpath -e -- "$rex") ||
       [[ ! -f $rex || ! -x $rex || $rex == /usr/bin/* || $rex == /usr/local/bin/* ||
          $rex -ef /usr/bin/rex || $rex -ef /usr/local/bin/rex || $rex -ef ${HOME:-}/.local/bin/rex ||
          $rex -ef $installed_rex ]]; then
        echo 'Use an approved executable from the lab fixtures, not an installed rex.' >&2
        exit 2
    fi
    if [[ $mode == native ]]; then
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
    fi
    fixture=/fixture/rex
    mounts+=(--volume "$rex:$fixture:ro")
fi
# Reuse only the runtime package layer. Each revision gets a fresh container,
# its own verified fixture and its own unprivileged smoke process.
if [[ -n ${HOSTED_DOCKER_OWNER:-} ]]; then
    if [[ $engine != docker || $mode != native || -z $image ]]; then
        echo 'Hosted smoke requires Docker and a prepared native image.' >&2
        exit 2
    fi
    # shellcheck source=scripts/release/hosted-docker.sh
    source "$here/release/hosted-docker.sh"
    run=(hosted_docker_run stdin)
else
    run=(exec "$engine" run --rm -i)
    if [[ -z $image ]]; then
        image=$(runtime_image)
    else
        engine_opts+=(--pull=never)
    fi
fi
"${run[@]}" --platform "$platform" "${network_opts[@]}" --env TMPDIR=/var/tmp \
    "${engine_opts[@]}" "${mounts[@]}" "$image" bash -se -- "/package/$name" "$version" "$commit" \
    "$target" "$revision" "$cap" "$fixture" "$mode" <<'RUNTIME'
set -euo pipefail
rex=$7
smoke_opts=()
if [[ $8 == native ]]; then
    [[ $rex == /fixture/rex ]] || { echo 'Mount the approved Rex fixture at /fixture/rex.' >&2; exit 2; }
    smoke_opts+=(--native)
fi
if [[ -z $rex ]]; then
    # Fetch before clearing the container environment: the lab may need its
    # configured proxy. The unprivileged clients and server do not inherit it.
    fixture=$(mktemp -d "$TMPDIR/rex-fixture.XXXXXX")
    rex="$fixture/rex"
    curl --fail --silent --show-error --location --retry 3 --max-time 90 \
        'https://blob.superlogical.com/download/rex/preview/b070aae645f5cbfac65d65d031a8b712b2ebca36/rex-linux-amd64.tar.gz' \
        -o "$fixture/archive.tar.gz"
    tar -xOzf "$fixture/archive.tar.gz" rex > "$rex"
    printf '%s  %s\n' 4b44b015adaafd5086cbc189d7232a6a4e1b404df1121c3f40409ac286886f4f "$rex" | sha256sum -c -
    chmod 755 "$fixture" "$rex"
fi
useradd --no-create-home --shell /bin/sh rex-smoke
runuser -u rex-smoke -- env -i PATH=/usr/bin:/bin TMPDIR="$TMPDIR" \
    SMOKE_API_REVISION="$5" REX_OX_API_REVISION="$6" SMOKE_REX_BIN="$rex" \
    bash /src/scripts/smoke-linux-package.sh "${smoke_opts[@]}" "$1" "$2" "$3" "$4"
RUNTIME
