#!/bin/sh
# Build and install rex-gui and rex-tui for this user.
set -eu
exec python3 -I -B "$(dirname "$0")/install_local.py" "$@"
