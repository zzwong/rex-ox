#!/bin/sh
set -eu
lab_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec python3 -I -B - "$lab_dir" "$@" <<'PY'
import sys

sys.path.insert(0, sys.argv.pop(1))
from installed_prompts import main

raise SystemExit(main())
PY
