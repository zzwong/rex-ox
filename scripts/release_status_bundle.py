#!/usr/bin/env python3
"""Render the in-memory status program and its independently approved inputs."""

from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from recovery_release import RECOVERY_MODULES, module_sources, render, reviewed_recovery_digests


STATUS_MODULES = (*RECOVERY_MODULES, "release_verify", "release_discovery_trust", "release_install_status")


REHEARSAL_MODULE = "release_rehearsal_trust"


def rehearsal(inputs):
    """Whether these test inputs verify updates against the release workflow's rehearsal tags."""
    policy = inputs.get("discovery-policy.json")
    return policy is not None and "sigstore-policy-v1.json" in inputs and json.loads(policy).get("profile") == "rehearsal"


def status_sources(inputs):
    names = ("sigstore-policy-v1.json", "discovery-identity.json", "discovery-policy.json", "discovery-root.json")
    # Only a test rendering with the rehearsal policy carries its signer.
    modules = (*STATUS_MODULES, REHEARSAL_MODULE) if rehearsal(inputs) else STATUS_MODULES
    return (module_sources(modules) | {name: inputs[name] for name in names if name in inputs}
            | {"recovery-pins-v1": "\n".join(sorted(reviewed_recovery_digests())).encode("ascii")})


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


MAIN = b'sys.modules["release_install_status"].embedded_main'


def status_program(inputs):
    entry = ENTRY
    if rehearsal(inputs):
        entry = entry.replace(MAIN, f'load_embedded("{REHEARSAL_MODULE}")\n'.encode("ascii") + MAIN)
    return render(entry, status_sources(inputs) | module_sources(("release_update_feed", "release_apply_update")))


def production_inputs():
    """Return the committed discovery policy and root that the pinned digests approve."""
    from release_enrollment import PRODUCTION_DISCOVERY_BINDING
    from release_ownership import receipt_bytes
    from release_verify import MAX_TRUSTED_ROOT_BYTES, PRODUCTION_ROOT_SHA256, _read_bounded

    release = Path(__file__).resolve().parent / "release"
    policy = (release / "sigstore-discovery-v1.json").read_bytes()
    root = _read_bounded(release / "sigstore-trusted-root.json", MAX_TRUSTED_ROOT_BYTES, "trusted root")
    # Check the pins without the expiry date, so the build does not expire with the policy.
    if (sha256(policy).hexdigest() != PRODUCTION_DISCOVERY_BINDING["policy_sha256"]
            or sha256(root).hexdigest() != PRODUCTION_ROOT_SHA256):
        raise ValueError("The discovery policy or Sigstore root does not match its pin.")
    return {"discovery-identity.json": receipt_bytes(PRODUCTION_DISCOVERY_BINDING), "discovery-policy.json": policy,
            "discovery-root.json": root}

if __name__ == "__main__":
    sys.stdout.buffer.write(status_program(production_inputs()))
