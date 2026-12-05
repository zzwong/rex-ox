#!/usr/bin/env bash
# Run the CI build checks locally, or run one named step for CI.
set -eu
cd "$(dirname "$0")/.."

run_step() {
    printf '\n==> %s\n' "$1"
    case $1 in
        lab-tests) python3 -I -B -m unittest discover -s tools/lab -p 'test_*.py' ;;
        vendored) scripts/ci.sh vendored ;;
        fmt) cargo fmt --check ;;
        build-cache-test) sh scripts/test-build-cache.sh ;;
        ci-script-test) sh scripts/test-ci.sh ;;
        release-script-test)
            python3 -I -B scripts/test-package-cache.py
            python3 -I -B scripts/test-release-manifest.py
            python3 -I -B scripts/test-release-ownership.py
            python3 -I -B scripts/test-release-payload.py
            python3 -I -B scripts/test-smoke-linux-pixels.py
            sh scripts/test-install-release.sh
            python3 -I -B scripts/test-workflows.py
            python3 -I -B scripts/test-maintainer-release.py
            ;;
        native-cache-test) sh scripts/test-native-release-cache.sh ;;
        signed-install) sh scripts/test-signed-install.sh ;;
        release-generations) python3 -I -B scripts/test-release-generations.py ;;
        linux-notices) python3 -I -B scripts/test-linux-notices.py ;;
        clippy) cargo clippy --locked --workspace --all-targets -- -D warnings ;;
        atlas) cargo test --config .github/ci-test.toml --locked -p rex-gui --features terminal-bench-atlas --test atlas_stats ;;
        test) scripts/ci.sh test ;;
        *) echo 'Unknown check. Run scripts/check.sh to run all local checks.' >&2; return 2 ;;
    esac
}

start_check() {
    scripts/check.sh "$1" </dev/null >"$logs/$1.log" 2>&1 &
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
    export TMPDIR=${TMPDIR:-/var/tmp}
    export CARGO_INCREMENTAL=${CARGO_INCREMENTAL:-1}
    export CARGO_PROFILE_DEV_DEBUG=${CARGO_PROFILE_DEV_DEBUG:-0}
    export CARGO_BUILD_WARNINGS=${CARGO_BUILD_WARNINGS:-deny}
    export RUST_TEST_THREADS=${RUST_TEST_THREADS:-12}

    run_step vendored
    run_step fmt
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
    CARGO_TARGET_DIR="$clippy_target" CARGO_BUILD_BUILD_DIR="$clippy_target" start_check clippy
    for step in lab-tests build-cache-test ci-script-test release-script-test native-cache-test \
        signed-install release-generations linux-notices; do
        start_check "$step"
    done

    # Wait on the build as a job too, so a signal can interrupt the wait.
    (set +m; scripts/check.sh atlas && scripts/check.sh test) </dev/null &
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

case $# in
    0) run_local ;;
    1) run_step "$1" ;;
    *) echo 'Usage: scripts/check.sh [step]' >&2; exit 2 ;;
esac
