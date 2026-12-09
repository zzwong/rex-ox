#!/usr/bin/env bash
# Run the CI build checks locally, or run one named step for CI.
set -eu
cd "$(dirname "$0")/.."

select_packages() {
    case $1 in
        full) packages=(--workspace) ;;
        tui) packages=(-p rex-core -p rex-tui) ;;
        *) echo 'Choose the full or tui check scope.' >&2; return 2 ;;
    esac
}

nextest() {
    # Many tests wait for mock peers. The standalone startup harness cannot
    # be listed by nextest, so run it separately in the full scope.
    local -a filter=()
    if [[ $scope == full ]]; then filter=(-E '!binary(startup)'); fi
    cargo nextest run "${test_args[@]}" "${packages[@]}" -j 24 "${filter[@]}" "$@"
}

check_release_installer() (
    scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-installer-drift.XXXXXX")
    trap 'rm -rf -- "$scratch"' EXIT
    python3 -I -B scripts/make-release-installer.py --production "$scratch/install-release.sh"
    if ! cmp -s "$scratch/install-release.sh" scripts/install-release.sh; then
        printf '%s\n' 'Regenerate the committed installer:' \
            '  python3 -I -B scripts/make-release-installer.py --production install-release.new && mv install-release.new scripts/install-release.sh' >&2
        return 1
    fi
)

run_step() {
    local scope=${2:-full}
    local -a packages test_args=(--config .github/ci-test.toml --locked)
    select_packages "$scope"
    printf '\n==> %s\n' "$1"
    case $1 in
        lab-tests) python3 -I -B -m unittest discover -s tools/lab -p 'test_*.py' ;;
        vendored) scripts/ci.sh vendored ;;
        fmt)
            if [[ $scope == tui ]]; then cargo fmt "${packages[@]}" --check; else cargo fmt --check; fi
            ;;
        scope-inputs) python3 -I -B scripts/test-ci-inputs.py ;;
        build-cache-test) sh scripts/test-build-cache.sh ;;
        ci-script-test) sh scripts/test-ci.sh ;;
        release-script-test|release-script-test:core)
            for script in scripts/release/*.sh; do bash -n "$script"; done
            python3 -I -B scripts/test-package-cache.py
            python3 -I -B scripts/test-release-manifest.py
            python3 -I -B scripts/test-release-proof-prereqs.py
            python3 -I -B scripts/test-update-feed.py
            python3 -I -B scripts/test-release-ownership.py
            python3 -I -B scripts/test-release-payload.py
            python3 -I -B scripts/test-smoke-linux-pixels.py
            bash scripts/test-linux-runtime-inputs.sh
            if command -v dpkg >/dev/null && command -v dpkg-deb >/dev/null; then
                bash scripts/test-linux-deb-qualification.sh
            else
                echo 'Skipping Debian qualification tests: dpkg and dpkg-deb are required.'
            fi
            sh -n scripts/install-release.sh
            sh -n scripts/install-release.in.sh
            bash -n scripts/test-nix-package.sh
            bash -n scripts/qualify-nixos.sh
            python3 -I -B scripts/test-nixos-release.py
            check_release_installer
            sh scripts/test-install-release.sh
            if [[ $1 == release-script-test ]]; then python3 -I -B scripts/test-install.py; fi
            python3 -I -B scripts/test-release-bootstrap.py
            python3 -I -B scripts/test-workflows.py
            python3 -I -B scripts/test-maintainer-release.py
            ;;
        release-script-test:install) python3 -I -B scripts/test-install.py ;;
        python-types)
            # CI installs uv. Elsewhere the step is optional, like the Debian
            # qualification test, because uvx downloads the pinned checker.
            if command -v uv >/dev/null; then
                uvx ty@1.3.0 check --config-file scripts/ty.toml
            elif [[ -n ${CI:-} ]]; then
                echo 'The python-types check needs uv. Install uv and run it again.' >&2
                return 1
            else
                echo 'Skipping python-types: uv is required.'
            fi
            ;;
        package-repo-test) python3 -I -B scripts/test-package-repo.py ;;
        release-installer-drift) check_release_installer ;;
        native-cache-test) sh scripts/test-native-release-cache.sh ;;
        signed-install) sh scripts/test-signed-install.sh ;;
        release-proof-historical) python3 -I -B scripts/test-release-proof.py --historical ;;
        nix-inputs) python3 -I -B scripts/test-release-proof.py -- NixInputTests ;;
        release-generations)
            python3 -I -B scripts/test-release-generations.py
            python3 -I -B scripts/test-release-enrollment.py
            python3 -I -B scripts/test-release-update.py
            ;;
        release-generations:generations)
            python3 -I -B scripts/test-release-generations.py
            python3 -I -B scripts/test-release-update.py
            ;;
        release-generations:enrollment) python3 -I -B scripts/test-release-enrollment.py ;;
        linux-notices) python3 -I -B scripts/test-linux-notices.py ;;
        clippy) cargo clippy --locked "${packages[@]}" --all-targets -- -D warnings ;;
        atlas) cargo test "${test_args[@]}" -p rex-gui --features terminal-bench-atlas --test atlas_stats ;;
        test)
            nextest
            if [[ $scope == full ]]; then
                cargo test "${test_args[@]}" --workspace --test startup
            fi
            cargo test "${test_args[@]}" --doc "${packages[@]}"
            if [[ $scope == full ]]; then
                # The vendored reader properties need no display.
                cargo test "${test_args[@]}" -p gpui-pre-linux --lib pane_clipboard
            fi
            ;;
        test-build) nextest --no-run ;;
        *) echo 'Unknown check. Run scripts/check.sh to run all local checks.' >&2; return 2 ;;
    esac
}

start_check() {
    scripts/check.sh "$@" </dev/null >"$logs/$1.log" 2>&1 &
    pids+=("$!")
    names+=("$1")
}

cancel_checks() {
    local -a running
    mapfile -t running < <(jobs -pr)
    if ((${#running[@]})); then
        kill -- "${running[@]/#/-}" 2>/dev/null || true
        wait || true
    fi
    exit "$1"
}

run_local() {
    local scope=$1
    export TMPDIR=${TMPDIR:-/var/tmp}
    case $scope in
        lab) run_step lab-tests; return ;;
        full|tui) ;;
        *) echo 'Choose the full, tui or lab check scope.' >&2; return 2 ;;
    esac
    export CARGO_INCREMENTAL=${CARGO_INCREMENTAL:-1}
    export CARGO_PROFILE_DEV_DEBUG=${CARGO_PROFILE_DEV_DEBUG:-0}
    export CARGO_BUILD_WARNINGS=${CARGO_BUILD_WARNINGS:-deny}
    export RUST_TEST_THREADS=${RUST_TEST_THREADS:-12}

    if [[ $scope == full ]]; then run_step vendored; fi
    run_step scope-inputs
    run_step fmt "$scope"
    if ! cargo nextest --version >/dev/null 2>&1; then
        echo 'Cargo Nextest is unavailable. Install cargo-nextest and run scripts/check.sh again.' >&2
        return 1
    fi

    local result=0 status i step
    local clippy_target=${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-target}}/clippy
    logs=$(mktemp -d)
    trap 'rm -rf -- "$logs"' EXIT
    trap 'cancel_checks 129' HUP
    trap 'cancel_checks 130' INT
    trap 'cancel_checks 143' TERM
    # Separate process groups let cancellation stop the background commands
    # and their compiler/test children, not just the shell that started them.
    set -m
    pids=() names=()
    CARGO_TARGET_DIR="$clippy_target" CARGO_BUILD_BUILD_DIR="$clippy_target" start_check clippy "$scope"
    if [[ $scope == full ]]; then
        # The installer tests and the enrollment suite are the two longest
        # script programs. With spare CPUs, each runs as its own job instead
        # of after the programs it shares a CI step with.
        local -a release_steps=(release-script-test release-generations)
        if (($(nproc) >= 8)); then
            release_steps=(release-script-test:core release-script-test:install)
            # Both suites fill the one REX_TEST_DATA_MOUNT tmpfs until it is
            # full, so they must not run at the same time.
            if [[ -n ${REX_TEST_DATA_MOUNT:-} ]]; then
                release_steps+=(release-generations)
            else
                release_steps+=(release-generations:generations release-generations:enrollment)
            fi
        fi
        for step in lab-tests build-cache-test ci-script-test "${release_steps[@]}" native-cache-test \
            signed-install package-repo-test python-types linux-notices; do
            start_check "$step"
        done
    fi

    # Wait on the build as a job too, so a signal can interrupt the wait.
    (
        set +m
        if [[ $scope == full ]]; then scripts/check.sh atlas || exit "$?"; fi
        scripts/check.sh test "$scope"
    ) </dev/null &
    wait "$!" || result=$?
    # Drain every job even after a failure so its output is not lost and
    # nothing is left running once the command reports its result.
    for i in "${!pids[@]}"; do
        status=0
        wait "${pids[i]}" || status=$?
        cat "$logs/${names[i]}.log"
        if ((status != 0)); then
            printf 'Check failed: %s (exit %s).\n' "${names[i]}" "$status" >&2
            if ((result == 0)); then result=$status; fi
        fi
    done
    if ((result != 0)); then
        echo 'Fix the errors above and run scripts/check.sh again.' >&2
    fi
    return "$result"
}

if [[ ${1:-} == release-proof ]]; then
    shift
    if [[ $# -eq 1 && ( $1 == full || $1 == tui ) ]]; then
        shift
    fi
    printf '\n==> release-proof\n'
    exec python3 -I -B scripts/test-release-proof.py -- "$@"
fi

case $# in
    0) run_local full ;;
    1) run_step "$1" ;;
    2)
        if [[ $1 == --scope ]]; then run_local "$2"; else run_step "$1" "$2"; fi
        ;;
    *)
        printf '%s\n' 'Usage: scripts/check.sh [--scope full|tui|lab | step [full|tui]]' \
            '       scripts/check.sh release-proof [unittest arguments]' >&2
        exit 2
        ;;
esac
