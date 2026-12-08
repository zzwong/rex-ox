#!/usr/bin/env bash
# Build in a disposable native job. Keep all test inputs outside the handoff.
set -euo pipefail
umask 022
export LC_ALL=C

fail() { printf 'Linux candidate: %s\n' "$*" >&2; exit 1; }

case ${ARCH:-} in
    x86_64) guest=amd64; manifest=SHA256SUMS ;;
    aarch64) guest=arm64; manifest=SHA256SUMS-aarch64 ;;
    *) fail 'Expected x86_64 or aarch64.' ;;
esac
number='(0|[1-9][0-9]{0,9})'
[[ ${VERSION:-} =~ ^$number\.$number\.$number$ ]] || fail 'Expected a numeric workspace version.'
: "${RUNNER_TEMP:?Set the hosted runner scratch directory.}"
root=$RUNNER_TEMP/rex-ox-candidate
work=$root/work
handoff=$root/handoff
baseline=$work/baseline
baseline_tag=v1.0.0
old=${baseline_tag#v}
old_sha=ad9f78ac9eac94176e8522a954ba1880a4fe69b3
packages=$work/debian
evidence=$work/debian-evidence
scripts_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
triple=$ARCH-unknown-linux-gnu
asset=rex-ox-$VERSION-linux-$ARCH.tar.gz
tarball=$handoff/$asset
rpm=rex-ox-$VERSION-1.x86_64.rpm
deb=rex-ox_${VERSION}-1_amd64.deb
fedora=docker.io/library/fedora@sha256:b189269dfee735c54ebcd3b4e43ff2dc0d4a4b07855468970217c9df57968eb0
ubuntu=docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486
debian=docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9
jobs=$work/jobs
job_runner=(python3 -I -B "$scripts_dir/release/hosted-jobs.py" "$jobs" "${BASH_SOURCE[0]}")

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
    ZIG="$zig" scripts/build-cache.sh run --ensure -- scripts/package-linux.sh --tar-only --timings | tee "$log"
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

build_deb_baseline() {
    local baseline_ref=refs/tags/$baseline_tag baseline_digest
    dpkg --compare-versions "$old" lt "$VERSION" || fail "The candidate must be newer than the Debian upgrade baseline ($old)."
    mkdir -- "$packages"

    # Build the upgrade input from the pinned source-only tag, never from a prior binary.
    git -c credential.helper= fetch --no-tags --depth=1 https://github.com/zzwong/rex-ox.git \
        "$baseline_ref:$baseline_ref"
    [[ $(git --no-replace-objects rev-parse --verify "$baseline_ref^{commit}") == "$old_sha" ]] ||
        fail 'The source tag for the Debian upgrade baseline does not match the pinned commit.'
    git -c core.hooksPath=/dev/null worktree add --detach "$baseline" "$old_sha"
    trap 'git worktree remove --force "$baseline"' EXIT
    (
        cd "$baseline"
        export CARGO_HOME=$work/baseline-cargo XDG_CACHE_HOME=$work/baseline-cache
        scripts/ci.sh rust
        rustup component add rust-docs
        mise trust mise.toml
        mise install zig
        build_tar "$work/baseline.log"
    )
    local old_asset=rex-ox-$old-linux-x86_64.tar.gz
    install -m644 -- "$baseline/target/package/$old_asset" "$packages/$old_asset"
    baseline_digest=$(sha256sum -- "$packages/$old_asset")
    wrap_deb "$baseline" "$old_sha" "${baseline_digest%% *}" "$(<"$work/baseline.log.floor")" "$old" "$packages/$old_asset" "$packages"
    # Keep the wrapped baseline and tag, but free its build and cache space before compiling the candidate.
    git worktree remove --force "$baseline"
    trap - EXIT
    rm -rf -- "$work/baseline-cargo" "$work/baseline-cache"
}

build_deb() {
    (cd "$handoff" && sha256sum --strict -c "$manifest")
    local tar_digest deb_digest
    read -r tar_digest _ < "$handoff/$manifest"
    install -m644 -- "$tarball" "$packages/$asset"
    wrap_deb "$PWD" "$PACKAGE_SHA" "$tar_digest" "$(<"$work/build.log.floor")" "$VERSION" "$packages/$asset" "$packages"
    (cd "$packages" && sha256sum -- "$deb" > "$work/deb.sha256")
    read -r deb_digest _ < "$work/deb.sha256"

    mkdir -m700 -- "$evidence"
    scripts/qualify-linux-deb.sh --reuse-images "$packages" "$baseline_tag" "$old_sha" "$VERSION" "$PACKAGE_SHA" \
        "$work/fixtures" "$evidence"
    jq -es --arg sha "$PACKAGE_SHA" --arg run "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" \
        --arg baseline "$baseline_tag" --arg old_sha "$old_sha" --arg tar "$tar_digest" --arg deb "$deb_digest" '
        length == 1 and (.[0] |
            .commit == $sha and .execution == "native" and .platform == "linux/amd64" and
            .baseline.tag == $baseline and .baseline.commit == $old_sha and
            (.github_run_id | tostring) == $run and (.github_run_attempt | tostring) == $attempt and
            .candidate.deb_sha256 == $deb and .candidate.tar_sha256 == $tar and .regression.status == "pass" and
            (all(.rows[]; .status == "pass" and .deb_sha256 == $deb and .tar_sha256 == $tar)) and
            ([.rows[] | [.suite, .release, .mode]] | sort) == [
                ["debian", "13", "fresh"], ["debian", "13", "upgrade"],
                ["ubuntu", "24.04", "fresh"], ["ubuntu", "24.04", "upgrade"]])
    ' "$evidence/qualification.json" >/dev/null ||
        fail 'Expected all four Ubuntu 24.04 and Debian 13 qualification rows and the regression check to pass for this attempt and these files.'
    (cd "$packages" && sha256sum --strict -c "$work/deb.sha256")
    install -m644 -- "$packages/$deb" "$handoff/$deb"
    install -m644 -- "$work/deb.sha256" "$handoff/$deb.sha256"
    install -m644 -- "$evidence/qualification.json" "$handoff/qualification.json"
}

dry_run=false
if [[ -v HOSTED_RELEASE_DRY_RUN ]]; then
    [[ $HOSTED_RELEASE_DRY_RUN == true && -z ${MODE:-} && -z ${TAG:-} &&
        ${GITHUB_EVENT_NAME:-} == workflow_dispatch && ${GITHUB_REF_TYPE:-} == branch &&
        ${GITHUB_REF:-} == refs/heads/?* && ${PACKAGE_SHA:-} =~ ^[0-9a-f]{40}$ &&
        $PACKAGE_SHA == "${GITHUB_SHA:-}" ]] ||
        fail 'The hosted release build dry run requires a branch dispatch at its exact commit.'
    case ${1:-} in
        check|setup-start|setup-wait|tar|rpm|notices|finish-jobs|cancel-jobs|\
        worker-packages|worker-rust|worker-smoke-image|worker-rpm-image|worker-tar|worker-rpm)
            dry_run=true ;;
        *) fail 'The hosted release build dry run only supports local build and smoke checks.' ;;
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
    setup-start) exec "${job_runner[@]}" start packages rust ;;
    setup-wait) exec "${job_runner[@]}" wait packages rust ;;
    finish-jobs) exec "${job_runner[@]}" finish ;;
    cancel-jobs) exec "${job_runner[@]}" cancel ;;
    worker-rust)
        scripts/ci.sh rust
        rustup component add rust-docs
        cargo fetch --locked
        ;;
    worker-packages)
        scripts/native-release-cache.sh packages
        if [[ $ARCH == x86_64 ]]; then
            # Ubuntu 24.04 ships rpm2archive in rpm2cpio.
            sudo apt-get install -y --no-install-recommends rpm rpm2cpio podman uidmap slirp4netns \
                binutils dpkg-dev desktop-file-utils appstream openssh-client zlib1g-dev
            command -v rpm2archive >/dev/null || fail 'Install rpm2archive before checking the Fedora package.'
        fi
        ;;
    worker-smoke-image)
        CONTAINER_ENGINE=docker DOCKER_BUILDKIT=1 \
            scripts/test-linux-package-runtime.sh --native --prepare "$triple" > "$work/smoke-image"
        ;;
    worker-rpm-image)
        docker pull --platform linux/amd64 "$fedora"
        DOCKER_BUILDKIT=1 docker build --force-rm --quiet --platform linux/amd64 --build-arg "BASE_IMAGE=$fedora" \
            -f packaging/linux/Dockerfile.rpm packaging/linux > "$work/rpm-image"
        ;;
    worker-ubuntu-image) podman pull --platform linux/amd64 "$ubuntu" ;;
    worker-debian-image) podman pull --platform linux/amd64 "$debian" ;;
    tar)
        check_source
        images=(smoke-image)
        if [[ $ARCH == x86_64 ]]; then
            images+=(rpm-image)
            if ! $dry_run; then images+=(ubuntu-image debian-image); fi
        fi
        exec "${job_runner[@]}" overlap tar "${images[@]}"
        ;;
    worker-tar)
        if $dry_run; then start_memory_sampler; fi
        scripts/fetch-linux-smoke-fixture.sh "$guest" "$work/fixtures/rex"
        build_tar "$work/build.log"
        if $dry_run; then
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
        "${job_runner[@]}" require smoke-image
        smoke=(--native --image "$(<"$work/smoke-image")" --rex "$work/fixtures/rex"
            "$tarball" "$VERSION" "$commit" "$triple")
        export CONTAINER_ENGINE=docker
        env -u REX_OX_API_REVISION SMOKE_API_REVISION=31 scripts/test-linux-package-runtime.sh "${smoke[@]}"
        if [[ $ARCH == aarch64 ]]; then
            SMOKE_API_REVISION=20 REX_OX_API_REVISION=20 scripts/test-linux-package-runtime.sh "${smoke[@]}"
        else
            zig=$(mise which zig)
            ZIG="$zig" scripts/build-cache.sh run --ensure -- \
                cargo build --release --locked -p rex-tui --example lab_grid
            install -m755 -- target/release/examples/lab_grid "$work/fixtures/lab_grid"
            if ! $dry_run; then "${job_runner[@]}" require ubuntu-image debian-image; fi
        fi
        ;;
    rpm)
        [[ $ARCH == x86_64 ]] || fail 'The Fedora package is x86-64 only.'
        exec "${job_runner[@]}" overlap rpm
        ;;
    worker-rpm)
        "${job_runner[@]}" require rpm-image
        builder=$(<"$work/rpm-image")
        [[ $builder =~ ^sha256:[0-9a-f]{64}$ ]] || fail 'Expected a full sha256 ID for the RPM builder image.'
        # shellcheck source=scripts/release/hosted-docker.sh
        source "$scripts_dir/release/hosted-docker.sh"
        mkdir -- "$work/rpms"
        hosted_docker_run no-stdin --platform linux/amd64 --network=none -v "$PWD:/src:ro" \
            -v "$tarball:/in/$asset:ro" -v "$work/rpms:/rpms" "$builder" \
            /src/scripts/package-rpm.sh "/in/$asset" /rpms
        install -m644 -- "$work/rpms/$rpm" "$handoff/$rpm"
        (cd "$handoff" && sha256sum -- "$rpm" > "$rpm.sha256")
        hosted_docker_run no-stdin --platform linux/amd64 -v "$PWD:/src:ro" -v "$work/fixtures:/fixtures:ro" \
            -v "$handoff:/in:ro" "$fedora" /src/scripts/smoke-linux-rpm.sh --installed-smoke \
            /fixtures/rex /fixtures/lab_grid "/in/$asset" "$VERSION" "$(<"$work/short-commit")" "/in/$rpm"
        ;;
    deb-baseline|deb)
        [[ $ARCH == x86_64 ]] || fail 'The Debian package is amd64 only.'
        if [[ $1 == deb-baseline ]]; then build_deb_baseline; else build_deb; fi
        ;;
    notices)
        if [[ $ARCH == x86_64 ]]; then
            python3 -I -B scripts/check-linux-package-notices.py "$tarball" --rpm "$handoff/$rpm"
        else
            python3 -I -B scripts/check-linux-package-notices.py "$tarball"
        fi
        ;;
    receipt)
        export GLIBC
        GLIBC=$(<"$work/build.log.floor")
        python3 -I -B scripts/release/package-receipt.py record "$handoff"
        ;;
    *) fail 'Use check, setup-start, setup-wait, deb-baseline, tar, rpm, deb, notices, receipt, finish-jobs or cancel-jobs.' ;;
esac
