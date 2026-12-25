#!/usr/bin/env bash
# Build in a disposable native job. Keep all test inputs outside the handoff.
set -euo pipefail
umask 022
export LC_ALL=C

fail() { printf 'Linux candidate: %s\n' "$*" >&2; exit 1; }

case ${ARCH:-} in
    x86_64)
        guest=amd64; manifest=SHA256SUMS
        fedora=docker.io/library/fedora@sha256:b189269dfee735c54ebcd3b4e43ff2dc0d4a4b07855468970217c9df57968eb0 ;;
    aarch64)
        guest=arm64; manifest=SHA256SUMS-aarch64
        fedora=docker.io/library/fedora@sha256:4388ba9b8c96a9c1af4026220ac17ea7a577c1352cc8855409e4615b9f1843f9 ;;
    *) fail 'Expected x86_64 or aarch64.' ;;
esac
number='(0|[1-9][0-9]{0,9})'
[[ ${VERSION:-} =~ ^$number\.$number\.$number$ ]] || fail 'Expected a numeric workspace version.'
: "${RUNNER_TEMP:?Set the hosted runner scratch directory.}"
root=$RUNNER_TEMP/rex-ox-candidate
work=$root/work
handoff=$root/handoff
packages=$work/debian
evidence=$work/debian-evidence
scripts_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
triple=$ARCH-unknown-linux-gnu
asset=rex-ox-$VERSION-linux-$ARCH.tar.gz
tarball=$handoff/$asset
rpm=rex-ox-$VERSION-1.$ARCH.rpm
deb=rex-ox_${VERSION}-1_$guest.deb
platform=linux/$guest

# Each job starts without a saved Cargo registry, compiler output or libghostty-vt.
export CARGO_HOME=$work/cargo XDG_CACHE_HOME=$work/cache TMPDIR=$work/tmp
# Hosted runners have four CPUs and 16 GB, so give Cargo every core. Repository CI runners
# have 4 GiB and keep their own limit in ci.yml.
cargo_jobs=$(nproc)
export PATH="$HOME/.cargo/bin:$PATH" CARGO_BUILD_JOBS=$cargo_jobs CARGO_INCREMENTAL=0

check_source() {
    [[ ${PACKAGE_SHA:-} =~ ^[0-9a-f]{40}$ && $(git rev-parse HEAD) == "$PACKAGE_SHA" ]] ||
        fail 'The checkout does not match the admitted commit.'
    local status
    status=$(git status --porcelain --untracked-files=all --ignored=matching)
    if git symbolic-ref -q HEAD >/dev/null || [[ -n $status ]]; then
        fail 'Use a clean detached checkout of the admitted commit.'
    fi
}

check_runner() {
    [[ $(uname -m) == "$ARCH" && $(dpkg --print-architecture) == "$guest" ]] ||
        fail "This build needs a native $ARCH runner."
    # shellcheck disable=SC1091
    . /etc/os-release
    [[ $ID == ubuntu && $VERSION_ID == 24.04 && -z ${CARGO_BUILD_TARGET:-} ]] ||
        fail 'Use Ubuntu 24.04 without a Cargo target override.'
}

build_tar() {
    local log=$1 floor zig
    [[ $(rustc -vV | awk '/^host: / {print $2}') == "$triple" ]] || fail "Rust must target $triple natively."
    zig=$(mise which zig)
    # The packager checks both client ELF machines and interpreters and measures their glibc floor.
    ZIG="$zig" scripts/release/compile.sh | tee "$log"
    floor=$(sh "$scripts_dir/linux-glibc-floor.sh" "$log")
    printf '%s\n' "$floor" > "$log.floor"
}

start_memory_sampler() {
    # One process owns the five-second loop, so stopping it cannot leave a sleep child behind.
    python3 -I -B -u - > "$work/memory-samples" <<'PY' &
import time

while True:
    with open("/proc/meminfo") as stream:
        memory = {fields[0]: int(fields[1]) for fields in map(str.split, stream)
                  if fields and fields[0] in ("MemAvailable:", "SwapTotal:", "SwapFree:")}
    print(memory["MemAvailable:"], memory["SwapTotal:"] - memory["SwapFree:"])
    time.sleep(5)
PY
    sampler=$!
    trap stop_memory_sampler EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
}

stop_memory_sampler() {
    kill "$sampler" 2>/dev/null || true
    wait "$sampler" 2>/dev/null || true
    awk '
        NR == 1 || $1 < available { available = $1 }
        NR == 1 || $2 > swap { swap = $2 }
        END {
            print "\n### Tar step memory (sampled every 5 seconds)\n"
            if (!NR) { print "No memory samples recorded."; exit }
            printf "Lowest MemAvailable: %d KiB\n\nHighest swap use: %d KiB\n", available, swap
        }
    ' "$work/memory-samples" | tee -a "$GITHUB_STEP_SUMMARY"
}

wrap_deb() {
    local source=$1 sha=$2 digest=$3 floor=$4 version=$5 archive=$6 output=$7
    python3 -I -B scripts/wrap-linux-deb-candidate.py --source "$source" \
        --commit "$sha" --sha256 "$digest" --min-glibc "$floor" "$version" "$archive" "$output"
}

prepare_rpm() {
    docker build --quiet --platform "$platform" --build-arg "BASE_IMAGE=$fedora" \
        -f packaging/linux/Dockerfile.rpm packaging/linux > "$work/rpm-builder"
}

build_deb_baseline() {
    mkdir -m700 -- "$packages"
    /usr/bin/python3 -I -B "$scripts_dir/release/deb_baseline.py" fetch --arch "$guest" "$VERSION" "$packages"
}

build_deb() {
    (cd "$handoff" && sha256sum --strict -c "$manifest")
    local tar_digest
    if [[ ! -d $packages ]]; then mkdir -m700 -- "$packages"; fi
    read -r tar_digest _ < "$handoff/$manifest"
    install -m644 -- "$tarball" "$packages/$asset"
    wrap_deb "$PWD" "$PACKAGE_SHA" "$tar_digest" "$(<"$work/build.log.floor")" "$VERSION" "$packages/$asset" "$packages"
    (cd "$packages" && sha256sum -- "$deb" > "$work/deb.sha256")

    install -m644 -- "$packages/$deb" "$handoff/$deb"
    install -m644 -- "$work/deb.sha256" "$handoff/$deb.sha256"
}

smoke_deb() {
    local baseline_pins baseline_tag old_sha
    baseline_pins=$(/usr/bin/python3 -I -B "$scripts_dir/release/deb_baseline.py" pins --arch "$guest")
    IFS=$'\t' read -r baseline_tag old_sha <<< "$baseline_pins"
    install -m644 -- "$tarball" "$handoff/$deb" "$packages/"
    mkdir -m700 -- "$evidence"
    scripts/qualify-linux-deb.sh "$@" "$packages" "$baseline_tag" "$old_sha" \
        "$VERSION" "$PACKAGE_SHA" "$work/fixtures" "$evidence"
}

check_packages() {
    python3 -I -B scripts/release/package-receipt.py check-qualification "$handoff"
}

smoke_tar() {
    local commit=$1
    (cd "$handoff" && sha256sum --strict -c "$manifest")
    env -u REX_OX_API_REVISION SMOKE_API_REVISION=31 scripts/test-linux-package-runtime.sh \
        --native --rex "$work/fixtures/rex" "$tarball" "$VERSION" "$commit" "$triple"
    if [[ $ARCH == aarch64 ]]; then
        SMOKE_API_REVISION=20 REX_OX_API_REVISION=20 scripts/test-linux-package-runtime.sh \
            --native --rex "$work/fixtures/rex" "$tarball" "$VERSION" "$commit" "$triple"
    fi
}

wrap_rpm() {
    local builder
    builder=$(<"$work/rpm-builder")
    mkdir -- "$work/rpms"
    (cd "$handoff" && sha256sum --strict -c "$manifest")
    docker run --rm --platform "$platform" --network=none -v "$PWD:/src:ro" \
        -v "$tarball:/in/$asset:ro" -v "$work/rpms:/rpms" "$builder" \
        /src/scripts/package-rpm.sh "/in/$asset" /rpms
    install -m644 -- "$work/rpms/$rpm" "$handoff/$rpm"
    (cd "$handoff" && sha256sum -- "$rpm" > "$rpm.sha256")
}

smoke_rpm() {
    (cd "$handoff" && sha256sum --strict -c "$manifest" "$rpm.sha256")
    docker run --rm --platform "$platform" -v "$PWD:/src:ro" -v "$work/fixtures:/fixtures:ro" \
        -v "$handoff:/in:ro" "$fedora" /src/scripts/smoke-linux-rpm.sh --installed-smoke \
        /fixtures/rex /fixtures/lab_grid "/in/$asset" "$VERSION" "$(<"$work/short-commit")" "/in/$rpm"
}

check_notices() {
    python3 -I -B scripts/check-linux-package-notices.py "$tarball" --rpm "$handoff/$rpm"
}

# Each child runs with errexit; wait for every status even if an earlier check failed.
join_checks() {
    local pid status=0
    for pid do wait "$pid" || status=$?; done
    return "$status"
}

dry_run=false
if [[ -v HOSTED_RELEASE_DRY_RUN ]]; then
    [[ $HOSTED_RELEASE_DRY_RUN == true && -z ${TAG:-} &&
        ${GITHUB_EVENT_NAME:-} == workflow_dispatch && ${GITHUB_REF_TYPE:-} == branch &&
        ${GITHUB_REF:-} == refs/heads/?* && ${PACKAGE_SHA:-} =~ ^[0-9a-f]{40}$ &&
        $PACKAGE_SHA == "${GITHUB_SHA:-}" ]] ||
        fail 'The hosted release build dry run requires a branch dispatch at its exact commit.'
    case ${1:-} in
        check|start-setup|finish-setup|setup|packages|deb-baseline|tar|rpm|deb|notices|build|prepare|smoke) dry_run=true ;;
        *) fail 'The hosted release build dry run only supports build and test steps.' ;;
    esac
fi

case ${1:-} in
    check)
        check_runner
        [[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || fail 'Use a GitHub-hosted runner.'
        check_source
        if ! $dry_run; then
            [[ ${GITHUB_REF_TYPE:-} == tag ]] || fail 'Use an admitted tag or explicitly opt in to a branch dry run.'
            [[ ${SOURCE_ATTEMPT:-} == "${GITHUB_RUN_ATTEMPT:?}" ]] ||
                fail 'Admit the source on this build attempt. Rerun all jobs or dispatch again.'
        fi
        mkdir -- "$root" "$work" "$handoff" "$TMPDIR" "$work/fixtures"
        # shellcheck disable=SC2016  # The Markdown backticks are literal.
        printf '### Native %s builder\n\nUbuntu 24.04 (%s), detached checkout `%s`.\n\n' \
            "$ARCH" "$guest" "$PACKAGE_SHA" >> "$GITHUB_STEP_SUMMARY"
        ;;
    start-setup)
        scripts/ci.sh start release-deps bash "$0" packages
        scripts/ci.sh start release-rust scripts/ci.sh rust
        ;;
    finish-setup)
        scripts/ci.sh wait release-rust
        scripts/ci.sh start release-docs rustup component add rust-docs
        scripts/ci.sh wait release-deps
        ;;
    setup|packages)
        if [[ $1 == setup ]]; then
            scripts/ci.sh rust
            rustup component add rust-docs
        fi
        scripts/native-release-cache.sh packages
        # Ubuntu 24.04 ships rpm2archive in rpm2cpio.
        sudo apt-get install -y --no-install-recommends rpm rpm2cpio podman uidmap slirp4netns \
            binutils dpkg-dev desktop-file-utils appstream openssh-client zlib1g-dev
        command -v rpm2archive >/dev/null || fail 'Install rpm2archive before checking the Fedora package.'
        ;;
    tar|build)
        check_source
        if [[ $1 == build ]]; then
            prepare_rpm & rpm_image=$!
            scripts/ci.sh wait release-docs
        else
            if $dry_run; then start_memory_sampler; fi
            scripts/fetch-linux-smoke-fixture.sh "$guest" "$work/fixtures/rex"
        fi
        build_tar "$work/build.log"
        if [[ $1 == tar ]] && $dry_run; then
            {
                printf '\n### Release build\n\n'
                grep -Ex 'release build seconds: [0-9]+' "$work/build.log"
                printf '\n- Logical CPUs (nproc): '
                nproc
                lscpu | awk '/^Model name:/ { sub(/^Model name:[[:space:]]*/, ""); print "- CPU model: " $0 }'
                awk '$1 == "MemTotal:" { printf "- MemTotal: %s KiB\n\n", $2 }' /proc/meminfo
                python3 -I -B "$scripts_dir/summarize-cargo-timings.py" \
                    "${CARGO_TARGET_DIR:-target}/cargo-timings/cargo-timing.html"
            } | tee -a "$GITHUB_STEP_SUMMARY"
        fi
        install -m644 -- "target/package/$asset" "$tarball"
        (cd "$handoff" && sha256sum -- "$asset" > "$manifest" && sha256sum --strict -c "$manifest")
        stage=$(mktemp -d "$work/tar-inspection.XXXXXX")
        python3 -I -B scripts/release_payload.py "$VERSION" "$ARCH" "$tarball" "$stage"
        rm -rf -- "$stage"
        commit=$(git rev-parse --short=7 HEAD)
        printf '%s\n' "$commit" > "$work/short-commit"
        if [[ $1 == build ]]; then
            wait "$rpm_image"
            wrap_rpm & rpm_wrap=$!
            build_deb & deb_wrap=$!
            join_checks "$rpm_wrap" "$deb_wrap"
            check_notices
            install -m755 -- "$TMPDIR/grid/release/examples/lab_grid" "$handoff/lab_grid"
            printf 'glibc=%s\n' "$(<"$work/build.log.floor")" >> "$GITHUB_OUTPUT"
            python3 -I -B scripts/release/package_checks.py stage
        else
            smoke_tar "$commit"
            install -m755 -- "$TMPDIR/grid/release/examples/lab_grid" "$work/fixtures/lab_grid"
        fi
        ;;
    prepare)
        scripts/fetch-linux-smoke-fixture.sh "$guest" "$work/fixtures/rex"
        case $SUITE in
            tar) scripts/test-linux-package-runtime.sh --prepare "$triple" ;;
            rpm) docker pull --platform "$platform" "$fedora" ;;
            ubuntu|debian)
                scripts/qualify-linux-deb.sh --prepare "$SUITE"
                build_deb_baseline
                ;;
            *) fail 'Unknown smoke suite.' ;;
        esac
        ;;
    smoke)
        install -m755 -- "$handoff/lab_grid" "$work/fixtures/lab_grid"
        commit=$(git rev-parse --short=7 HEAD)
        printf '%s\n' "$commit" > "$work/short-commit"
        case $SUITE in
            tar) smoke_tar "$commit" ;;
            rpm) smoke_rpm ;;
            ubuntu|debian) smoke_deb --suite "$SUITE" ;;
            *) fail 'Unknown smoke suite.' ;;
        esac
        ;;
    rpm)
        prepare_rpm
        wrap_rpm
        smoke_rpm
        ;;
    deb-baseline)
        build_deb_baseline
        ;;
    deb)
        build_deb
        smoke_deb
        install -m644 -- "$evidence/qualification.json" "$handoff/qualification.json"
        check_packages
        ;;
    notices)
        check_notices
        ;;
    receipt)
        python3 -I -B scripts/release/package-receipt.py record "$handoff"
        ;;
    *) fail 'Unknown hosted release phase.' ;;
esac
