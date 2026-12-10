#!/usr/bin/env python3
"""Render a standalone signed-release installer from trusted local inputs."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import sys


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
from recovery_release import MARKER, module_sources, recovery_bytes, render, reviewed_recovery_digests
from release_enrollment import MAX_RESCUE, PRODUCTION_DISCOVERY_BINDING
from release_discovery_trust import SIGNERS, DiscoveryTrust, discovery_policy_identity
import release_rehearsal_trust  # noqa: F401  # Registers the rehearsal signer for test helpers.
from release_ownership import receipt_bytes
from release_status_bundle import status_program, status_sources
from release_verify import (GITHUB_ACTIONS_ISSUER, MAX_TRUSTED_ROOT_BYTES, PRODUCTION_EXPIRES, PRODUCTION_REPOSITORY,
                            PRODUCTION_ROOT_SHA256, PRODUCTION_WORKFLOW, _read_bounded, read_sigstore_trust,
                            sigstore_policy)


# Render the helper without fixture inputs from this same checkout to review
# its code pin. The rescue pin must also be supported by current readers.
MIGRATION_COMMIT = "4b761e811b7e2ba21ee7cc936a764c3a393b465d"
MIGRATION_HELPER = "81eb2e27803d72697296a2d506e5b7f35080b8429b4b9981128d3b5dfdb94e8c"
MIGRATION_RESCUE = "e31fc857b72c6400ffff6826d466639e08df5151dc335dd7c698b4b909968e33"


def migration_sources(helper_path, rescue_path, inputs):
    with helper_path.open("rb") as stream:
        helper = stream.read(512 * 1024 + 1)
    with rescue_path.open("rb") as stream:
        rescue = stream.read(MAX_RESCUE + 1)
    if sha256(helper).hexdigest() != MIGRATION_HELPER:
        raise ValueError("Use the reviewed, unconfigured status helper from the installed build's sources.")
    if sha256(rescue).hexdigest() != MIGRATION_RESCUE or MIGRATION_RESCUE not in reviewed_recovery_digests():
        raise ValueError("Use the reviewed recovery script from the installed build's sources.")
    # The reviewed renderer writes one sorted, ASCII dictionary. Bind the
    # expected embedded program to these exact bootstrap and discovery inputs.
    names = ("sigstore-policy-v1.json", "discovery-identity.json", "discovery-policy.json", "discovery-root.json")
    start = b"\ntrusted_files = {\n"
    prefix, _, rest = helper.partition(start)
    entries, end, code = rest.partition(b"}\n")
    extra = render(MARKER, {name: inputs[name] for name in names}).splitlines(keepends=True)[1:-1]
    configured = prefix + start + b"".join(sorted(entries.splitlines(keepends=True) + extra)) + end + code
    return {"migration-commit": MIGRATION_COMMIT.encode("ascii"), "migration-helper": configured,
            "migration-rescue": rescue}


def production_installer():
    root = _read_bounded(SCRIPTS / "release/sigstore-trusted-root.json", MAX_TRUSTED_ROOT_BYTES, "trusted root")
    if sha256(root).hexdigest() != PRODUCTION_ROOT_SHA256:
        raise ValueError("The Sigstore root does not match its pin.")
    discovery = (SCRIPTS / "release/sigstore-discovery-v1.json").read_bytes()
    binding = PRODUCTION_DISCOVERY_BINDING
    policy = json.loads(discovery)
    if sha256(discovery).hexdigest() != binding["policy_sha256"] or PRODUCTION_EXPIRES != policy["expires"]:
        raise ValueError("The discovery policy does not match its pin or the installer's expiry date.")
    # Updates are verified with the exact-tag identity and admitted under the
    # discovery binding, so both must describe the same signer.
    if (policy["repository"], policy["workflow"], policy["issuer"], policy["ref_rule"], policy["trusted_root_sha256"]) != (
            PRODUCTION_REPOSITORY, PRODUCTION_WORKFLOW, GITHUB_ACTIONS_ISSUER, "refs/tags/v*", PRODUCTION_ROOT_SHA256):
        raise ValueError("The discovery policy does not name the exact-tag signing identity.")
    inputs = {"sigstore-root.json": root, "recovery-v1.sh": recovery_bytes(),
              "discovery-identity.json": receipt_bytes(binding)}
    return render((SCRIPTS / "install-release.in.sh").read_bytes(),
                  inputs | status_sources(inputs) | module_sources(("release_update_feed",)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("allowed_signers", nargs="?", type=Path, help="trusted OpenSSH signer list to embed")
    parser.add_argument("output", type=Path, help="path for a new standalone shell script")
    parser.add_argument("--sigstore-policy", type=Path, help="fixture Sigstore policy to embed")
    parser.add_argument("--trusted-root", type=Path, help="local Sigstore trusted root pinned by the policy")
    parser.add_argument("--production", action="store_true", help="render the checked-in public installer")
    parser.add_argument("--enroll-test-tarball", action="store_true", help="enroll an exact-tag Sigstore fixture")
    parser.add_argument("--discovery-policy", type=Path, help="reviewed fixture discovery policy to embed")
    parser.add_argument("--discovery-trusted-root", type=Path, help="local root pinned by the fixture discovery policy")
    parser.add_argument("--approved-discovery-sha256", help="reviewed fixture discovery policy digest")
    parser.add_argument("--test-status-helper", type=Path, help="render the same fixture inputs for a private GUI build")
    parser.add_argument("--migration-helper", type=Path, help="reviewed unconfigured helper from the installed build")
    parser.add_argument("--migration-rescue", type=Path, help="reviewed recovery script from the installed build")
    args = parser.parse_args()
    if args.production:
        if any(value for name, value in vars(args).items() if name not in ("production", "output")):
            parser.error("--production takes only the output path.")
        try:
            installer = production_installer()
            with args.output.open("xb") as output:
                output.write(installer)
                os.fchmod(output.fileno(), 0o755)
        except (OSError, ValueError) as error:
            sys.exit(f"make-release-installer: {error}")
        return
    if (bool(args.sigstore_policy) != bool(args.trusted_root)
            or bool(args.allowed_signers) == bool(args.sigstore_policy)):
        parser.error("Supply either an OpenSSH signer list or both --sigstore-policy and --trusted-root.")
    if args.enroll_test_tarball and not args.sigstore_policy:
        parser.error("Enrollment requires a test Sigstore policy.")
    discovery = (args.discovery_policy, args.discovery_trusted_root, args.approved_discovery_sha256)
    if any(value is not None for value in discovery) and (not all(discovery) or not args.enroll_test_tarball):
        parser.error("Supply all three discovery inputs, and only for test enrollment.")
    if args.test_status_helper and not all(discovery):
        parser.error("The test GUI helper requires test enrollment and all discovery inputs.")
    migration = (args.migration_helper, args.migration_rescue)
    if any(migration) and (not all(migration) or not all(discovery)):
        parser.error("Migration requires both reviewed artifacts and all test discovery inputs.")
    try:
        if args.sigstore_policy:
            policy, root = read_sigstore_trust(args.sigstore_policy, args.trusted_root)
            parsed = sigstore_policy(policy, root)
            if parsed["profile"] != "test":
                raise ValueError("Use --production to render the public installer.")
            sources = {"sigstore-policy-v1.json": policy, "sigstore-root.json": root,
                       "sigstore-profile": parsed["profile"].encode("ascii")}
            if args.enroll_test_tarball:
                sources["recovery-v1.sh"] = recovery_bytes()
                if all(discovery):
                    discovery_policy, discovery_root = read_sigstore_trust(*discovery[:2])
                    document = json.loads(discovery_policy)
                    profile = document.get("profile") if isinstance(document, dict) else None
                    if profile not in SIGNERS:
                        raise ValueError("Use a test or rehearsal discovery policy for test enrollment.")
                    identity = discovery_policy_identity(DiscoveryTrust(profile, discovery_policy, discovery_root,
                                                                       args.approved_discovery_sha256))
                    sources.update({"discovery-identity.json": receipt_bytes(vars(identity)),
                                    "discovery-policy.json": discovery_policy, "discovery-root.json": discovery_root})
                    if all(migration):
                        sources.update(migration_sources(*migration, sources))
        else:
            signers = args.allowed_signers.read_bytes()
            if not signers.strip():
                raise ValueError("Supply a nonempty trusted signer list.")
            sources = {"allowed-signers-v1": signers}
        sources.update(status_sources(sources))
        installer = render((SCRIPTS / "fixtures/install-signed-fixture.in.sh").read_bytes(), sources)
        with args.output.open("xb") as output:
            output.write(installer)
        if args.test_status_helper:
            with args.test_status_helper.open("xb") as output:
                output.write(status_program(sources))
    except (OSError, ValueError) as error:
        sys.exit(f"make-release-installer: {error}")


if __name__ == "__main__":
    main()
