# shellcheck shell=bash
# Sourced by the hosted release workers. The supervisor owns container cleanup.
hosted_docker_run() {
    local input=$1 owner=${HOSTED_DOCKER_OWNER:?} jobs key cid state
    local -a interactive=()
    shift
    if [[ $input == stdin ]]; then interactive=(--interactive); fi

    jobs=${owner%/*}
    key=${owner##*/}
    key=${key%.docker}
    # Keep the create request separate from attach. Docker create must not read
    # the smoke script that docker start will send to the container's stdin.
    cid=$(
        {
            flock -x -w 30 9 || { echo 'Timed out waiting to create a Docker container.' >&2; exit 124; }
            [[ ! -e $jobs/cancelled && ! -e $jobs/foreground-failed ]] || exit 143
            state=$(<"$owner") || exit
            [[ $state == unused || $state == created ]] || exit 1
            printf 'creating\n' > "$owner" || exit
            cid=$(timeout --foreground --kill-after=1s 30s docker create --pull=never \
                --label "io.rex-ox.release-job=$key" "${interactive[@]}" "$@" </dev/null) || exit
            if [[ ! $cid =~ ^[0-9a-f]{64}$ ]]; then
                echo 'Docker did not return a full container ID.' >&2
                exit 1
            fi
            printf 'created\n' > "$owner" || exit
            printf '%s\n' "$cid"
        } 9>>"$owner.lock"
    ) || return
    [[ ! -e $jobs/cancelled && ! -e $jobs/foreground-failed ]] || return 143
    docker start --attach "${interactive[@]}" "$cid"
}
