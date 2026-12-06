#!/usr/bin/env python3
"""Render the in-memory status program and its independently approved inputs."""

from hashlib import sha256
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from recovery_release import RECOVERY_MODULES, module_sources, recovery_bytes, render


STATUS_MODULES = (*RECOVERY_MODULES, "release_verify", "release_discovery_trust", "release_install_status")


def status_sources(inputs):
    names = ("sigstore-policy-v1.json", "discovery-identity.json", "discovery-policy.json", "discovery-root.json")
    return (module_sources(STATUS_MODULES) | {name: inputs[name] for name in names if name in inputs}
            | {"rescue-sha256": sha256(recovery_bytes()).hexdigest().encode("ascii")})


ENTRY = b'''\
import sys
from types import ModuleType
# @EMBED_TRUSTED_FILES@


def load_embedded(name):
    module = ModuleType(name)
    module.__file__ = f"<embedded {name}>"
    sys.modules[name] = module
    exec(compile(trusted_files[f"{name}.py"], module.__file__, "exec"), module.__dict__)
    return module


for name in ("release_manifest", "release_payload", "release_ownership", "release_generations", "release_enrollment",
             "release_verify", "release_discovery_trust", "release_install_status", "release_update_feed",
             "release_apply_update"):
    load_embedded(name)
sys.modules["release_install_status"].embedded_main(sys.argv[1:], trusted_files)
'''


def status_program(inputs):
    return render(ENTRY, status_sources(inputs) | module_sources(("release_update_feed", "release_apply_update")))


if __name__ == "__main__":
    sys.stdout.buffer.write(status_program({}))
