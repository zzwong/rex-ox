#!/usr/bin/env bash
# Smoke-test release bytes in a fresh Ubuntu 24.04 amd64 container.
set -euo pipefail

usage() {
    cat <<'HELP'
usage: test-linux-package-runtime.sh [--rex PATH] ARCHIVE VERSION COMMIT TARGET
       test-linux-package-runtime.sh --prepare TARGET
TARGET: x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu
COMMIT: exact build revision printed by --version (CI uses the short Git SHA)
CONTAINER_ENGINE: docker (default) or podman
SMOKE_REX_BIN: approved local amd64 lab fixture (equivalent to --rex; never the installed server)
SMOKE_API_REVISION: expected negotiated revision (default 24, or REX_OX_API_REVISION if set)
REX_OX_API_REVISION: optional client cap (20 by default when testing r20)

The default fixture is SHA-verified preview.25. Test r24 with no overrides
and the floor with SMOKE_API_REVISION=20 (sets REX_OX_API_REVISION=20).
For local stable 1.0.1 verification without a cap:
  SMOKE_REX_BIN="$HOME/.local/share/rex-ox/servers/1.0.1/rex" \
    SMOKE_API_REVISION=30 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
For local snapshot.2742 verification:
  SMOKE_REX_BIN="$HOME/.local/share/rex-ox/servers/0.1.0-snapshot.2742/rex" \
    SMOKE_API_REVISION=27 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
For local snapshot.2683 verification:
  export SMOKE_REX_BIN="$HOME/.local/share/rex-ox/servers/0.1.0-snapshot.2683/rex"
  SMOKE_API_REVISION=25 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
  SMOKE_API_REVISION=20 REX_OX_API_REVISION=20 scripts/test-linux-package-runtime.sh ARCHIVE VERSION COMMIT TARGET
HELP
}

rex=${SMOKE_REX_BIN:-}
case ${1:-} in
    -h|--help) usage; exit 0 ;;
    --rex)
        [[ $# -ge 2 && -n $2 ]] || { usage >&2; exit 2; }
        rex=$2
        shift 2
        ;;
esac
prepare=false
if [[ ${1:-} == --prepare && $# == 2 ]]; then
    prepare=true
    target=$2
else
    [[ $# == 4 ]] || { usage >&2; exit 2; }
    archive=$(realpath -e -- "$1")
    version=$2
    commit=$3
    target=$4
fi
case $target in
    x86_64-unknown-linux-gnu) arch=x86_64; guest=amd64 ;;
    aarch64-unknown-linux-gnu) arch=aarch64; guest=arm64 ;;
    *) printf 'Unsupported runtime target: %s\n' "$target" >&2; exit 2 ;;
esac
here=$(dirname -- "$(realpath -e -- "$0")")
engine=${CONTAINER_ENGINE:-docker}
case $engine in
    docker) engine_opts=() ;;
    # Read the bind mounts without relabeling the checkout or the local fixture.
    podman) engine_opts=(--security-opt label=disable) ;;
    *) echo 'CONTAINER_ENGINE must be docker or podman.' >&2; exit 2 ;;
esac

runtime_image() {
    "$engine" build --quiet --platform linux/amd64 --build-arg "guest=$guest" \
        -f "$here/../packaging/linux/Dockerfile.smoke" "$here/../packaging/linux"
}

if $prepare; then
    runtime_image
    exit
fi
name="rex-ox-$version-linux-$arch.tar.gz"
[[ -f $archive && ${archive##*/} == "$name" ]] || { printf 'Expected a file named %s.\n' "$name" >&2; exit 2; }
[[ $(uname -m) == x86_64 ]] || { echo 'Run the runtime harness on x86_64.' >&2; exit 2; }
cap=${REX_OX_API_REVISION:-}
revision=${SMOKE_API_REVISION:-${cap:-24}}
if [[ $revision == 20 && -z $cap ]]; then
    cap=20
fi
if [[ ! $revision =~ ^(2[0-9]|30)$ || ( -n $cap && ! $cap =~ ^(2[0-9]|30)$ ) ]]; then
    echo 'SMOKE_API_REVISION and REX_OX_API_REVISION must be between 20 and 30 when set.' >&2
    exit 2
fi

# Keep the relay's sibling imports available without a per-module mount list.
mounts=(--volume "$archive:/package/$name:ro"
    --volume "$here/smoke-linux-package.sh:/src/scripts/smoke-linux-package.sh:ro"
    --volume "$here/smoke-linux-pixels.py:/src/scripts/smoke-linux-pixels.py:ro"
    --volume "$here/../tools/lab:/src/tools/lab:ro")
fixture=
if [[ -n $rex ]]; then
    rex=$(realpath -e -- "$rex")
    if [[ ! -f $rex || ! -x $rex || $rex == /usr/bin/* || $rex == /usr/local/bin/* ||
          $rex == "$(realpath -m -- /usr/bin/rex)" || $rex == "$(realpath -m -- /usr/local/bin/rex)" ]]; then
        echo 'Use an approved executable from the lab fixtures, not an installed rex.' >&2
        exit 2
    fi
    fixture=/fixture/rex
    mounts+=(--volume "$rex:$fixture:ro")
fi
# Reuse only the runtime package layer. Each revision gets a fresh container,
# its own verified fixture and its own unprivileged smoke process.
image=$(runtime_image)
exec "$engine" run --rm -i --platform linux/amd64 --env TMPDIR=/var/tmp "${engine_opts[@]}" "${mounts[@]}" \
    "$image" bash -se -- "/package/$name" "$version" "$commit" "$target" "$guest" "$revision" "$cap" "$fixture" <<'RUNTIME'
set -euo pipefail
if [[ $5 == arm64 ]]; then
    qemu=$(qemu-aarch64 --version)
    printf 'QEMU executor: %s\n' "${qemu%%$'\n'*}"
fi
rex=$8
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
    SMOKE_API_REVISION="$6" REX_OX_API_REVISION="$7" SMOKE_REX_BIN="$rex" \
    bash /src/scripts/smoke-linux-package.sh "$1" "$2" "$3" "$4"
RUNTIME
