#!/bin/sh
# Verify a client-only kit, then copy it only when explicitly requested.
set -eu
umask 077

usage() {
    echo "Usage: $0 [--local-only | --copy-to [USER@]HOST --remote-rex /path/to/lab/rex]"
    echo 'Without options, stage and verify the kit on this computer. No server is included.'
}

bad_args() {
    usage >&2
    exit 2
}

ssh_target=
remote_rex=
case $# in
    0) ;;
    1) case $1 in --help|-h) usage; exit 0;; --local-only) ;; *) bad_args;; esac ;;
    4)
        [ "$1" = --copy-to ] && [ "$3" = --remote-rex ] || bad_args
        case $2 in ''|-*|@*|*@|*@*@*|*[!a-zA-Z0-9._@-]*) bad_args;; esac
        case $4 in *'
'*) bad_args;; /*) ;; *) bad_args;; esac
        ssh_target=$2
        remote_rex=$4
        ;;
    *) bad_args ;;
esac

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo=$(CDPATH='' cd -- "$here/../../.." && pwd -P)
release=${CARGO_TARGET_DIR:-$repo/target}/release
for client in rex-gui rex-tui; do
    if [ ! -f "$release/$client" ] || [ ! -x "$release/$client" ]; then
        echo 'Release clients not found. Build rex-gui and rex-tui in release mode, then stage again.' >&2
        exit 1
    fi
done
kit_template=rex-ox-kit-XXXXXXXXXXXX
scratch=$(python3 -I -B -c 'from pathlib import Path; import sys
sys.path[:0] = sys.argv[1:3]
from core import prepare_private_directory, scratch_root
from paths import DEFAULT_SCRATCH, require_socket_room
root = scratch_root().parent / "rex-hw"
try:
    require_socket_room(root / sys.argv[3] / DEFAULT_SCRATCH)
except ValueError:
    sys.exit("The staging path is too long. Set TMPDIR to a shorter directory outside /tmp, then stage again.")
try:
    prepare_private_directory(root)
except (OSError, ValueError):
    sys.exit("Cannot use the staging directory. Set TMPDIR to a private directory outside /tmp.")
print(root)' "$repo/tools/lab" "$here" "$kit_template")

bundle=
verified=false
stop_code=0
copy_pending=false
cleanup() {
    status=$?
    trap '' INT TERM HUP
    if "$copy_pending"; then
        echo 'Copy not confirmed. Check the SSH target and its known host key.' >&2
        printf 'Check for a partial %s under ~/.local/share/ on the destination before staging again.\n' "$kit" >&2
    fi
    if ! "$verified" && [ -n "$bundle" ]; then
        rm -rf -- "$bundle"
    fi
    exit "$status"
}

checkpoint() {
    if [ "$stop_code" -ne 0 ]; then
        exit "$stop_code"
    fi
}

# Keep the bundle name short enough for the lab's Unix sockets.
trap cleanup EXIT
trap 'stop_code=130' INT
trap 'stop_code=143' TERM
trap 'stop_code=129' HUP
bundle=$(mktemp -d "$scratch/$kit_template")
kit=${bundle##*/}
checkpoint
mkdir -p "$bundle/bin" "$bundle/lab"
for tool in close_gate core ffmpeg_time_base fonts frame_changes gnome lab ownership_audit recording relay resume_audit xtest; do
    install -m 600 "$repo/tools/lab/$tool.py" "$bundle/lab/$tool.py"
done
for tool in cancel desktop pane paths results run swipe theme; do
    install -m 600 "$here/$tool.py" "$bundle/$tool.py"
done
install -m 700 "$here/run.sh" "$bundle/run.sh"
install -m 700 "$release/rex-gui" "$release/rex-tui" "$bundle/bin/"
# A missing build dependency leaves native Xorg scroll evidence unobserved.
if ! cc -O2 -Wall -Wextra -Werror "$here/xi2-scroll.c" -o "$bundle/bin/xi2-scroll" -lXi -lX11 2>/dev/null; then
    rm -f -- "$bundle/bin/xi2-scroll"
    echo 'The kit cannot verify X11 input. Install the libXi and libX11 development files and stage again.' >&2
fi
(
    cd "$bundle"
    sha256sum ./*.py run.sh bin/* lab/*.py >SHA256SUMS
    sha256sum --status -c SHA256SUMS
    python3 -I -B lab/relay.py --help >/dev/null
    ./run.sh --help >/dev/null
)
checkpoint
verified=true
printf 'Local kit verified: %s\n' "$bundle"
if [ -z "$ssh_target" ]; then
    echo 'Nothing copied. Run the kit with --rex and the path to your dedicated lab server.'
    exit 0
fi

# Reserve and unpack in the same SSH operation so the copy lands where we checked.
# The two input lines are data, not shell code, and the fixture is never run.
# shellcheck disable=SC2016
receiver='IFS= read -r fixture && IFS= read -r kit || exit 2
    reject_fixture() { echo "fixture unavailable"; exit 3; }
    reject_directory() { echo "directory unavailable"; exit 4; }
    test -f "$fixture" && test -x "$fixture" || reject_fixture
    for installed in /usr/bin/rex /usr/local/bin/rex "$HOME/.local/bin/rex" "$(command -v rex)"; do
        if test -n "$installed" && test "$fixture" -ef "$installed"; then reject_fixture; fi
    done
    umask 077
    unset TAR_OPTIONS
    test ! -L "$HOME/.local" && test ! -L "$HOME/.local/share" &&
        cd -P -- "$HOME/.local/share" && mkdir -- "$kit" || reject_directory
    cd -P -- "./$kit" && tar -xf - && sha256sum --status -c SHA256SUMS || exit 1
    echo "kit received"'
set -- -o BatchMode=yes -o ConnectTimeout=3 -o ConnectionAttempts=1 -o ClearAllForwardings=yes \
    -o ControlPath=none -o StrictHostKeyChecking=yes -o UpdateHostKeys=no \
    -o ForwardAgent=no -o ForwardX11=no -o PermitLocalCommand=no -o RequestTTY=no -o RemoteCommand=none
copy_pending=true
status=0
reply=$({ unset TAR_OPTIONS; printf '%s\n' "$remote_rex" "$kit" && tar -cf - -C "$bundle" .; } 2>/dev/null |
    timeout 600 ssh "$@" -- "$ssh_target" "sh -c '$receiver'" 2>/dev/null) || status=$?
case $status:$reply in
    '0:kit received') copy_pending=false ;;
    '3:fixture unavailable')
        copy_pending=false
        echo 'No dedicated lab server at that path. Set up a separate fixture on the destination, then stage again.' >&2
        exit 1 ;;
    '4:directory unavailable')
        copy_pending=false
        echo 'No fresh kit directory under ~/.local/share on the destination. Check that directory before staging again.' >&2
        exit 1 ;;
    *) exit 1 ;;
esac
printf 'Kit copied to ~/.local/share/%s on the destination.\n' "$kit"
echo 'There, run the kit with --rex and the path to your dedicated lab server.'
checkpoint
