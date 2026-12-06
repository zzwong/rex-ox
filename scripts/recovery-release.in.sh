#!/bin/sh
set -eu
umask 077

# Read the embedded program without a shell here-doc temporary or source checkout.
python3 -I -B -c '
import hashlib, os, stat, sys
fd = os.open(sys.argv[1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
with os.fdopen(fd, "rb") as script:
    info = os.fstat(script.fileno())
    if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.getuid()
            or stat.S_IMODE(info.st_mode) != 0o500):
        sys.exit("recovery-release: The embedded recovery script is not a private executable.")
    data = script.read(512 * 1024 + 1)
if len(data) > 512 * 1024:
    sys.exit("recovery-release: The embedded recovery script exceeds its size limit.")
digest = hashlib.sha256(data).hexdigest()
code = data.split(b"\n# REX_OX_RESCUE_CODE\n", 1)[1]
exec(compile(code.rsplit(b"\nREX_OX_RESCUE_PYTHON\n", 1)[0], "<offline recovery>", "exec"))
' "$0" "$@"
exit 0
# shellcheck disable=SC2317 # The embedded Python is read from the script file.
: <<'REX_OX_RESCUE_PYTHON'
# REX_OX_RESCUE_CODE
from pathlib import Path
from types import ModuleType

# @EMBED_TRUSTED_FILES@
for name in ("release_manifest", "release_payload", "release_ownership", "release_generations", "release_enrollment"):
    module = ModuleType(name)
    module.__file__ = f"<embedded {name}>"
    sys.modules[name] = module
    exec(compile(trusted_files[f"{name}.py"], module.__file__, "exec"), module.__dict__)
from release_enrollment import rescue_main

try:
    rescue_main(Path(os.path.abspath(sys.argv[1])), digest, sys.argv[2:])
except OSError:
    sys.exit("recovery-release: An install file could not be read or saved. Check the roots and available space, "
             "or use the original trusted installer offline.")
except (ValueError, RecursionError) as error:
    sys.exit(f"recovery-release: {error}")
REX_OX_RESCUE_PYTHON
