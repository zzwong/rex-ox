#!/usr/bin/env python3
"""Render a standalone signed-release installer from trusted local inputs."""

import argparse
from pathlib import Path
import sys


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
from recovery_release import recovery_bytes, render
from release_discovery_trust import DiscoveryTrust, discovery_policy_identity
from release_ownership import receipt_bytes
from release_status_bundle import status_program, status_sources
from release_verify import read_sigstore_trust, sigstore_policy


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("allowed_signers", nargs="?", type=Path, help="trusted OpenSSH signer list to embed")
    parser.add_argument("output", type=Path, help="path for a new standalone shell script")
    parser.add_argument("--sigstore-policy", type=Path, help="independently trusted Sigstore policy to embed")
    parser.add_argument("--trusted-root", type=Path, help="local Sigstore trusted root pinned by the policy")
    parser.add_argument("--enroll-test-tarball", action="store_true", help="enroll a fresh exact-tag Sigstore fixture")
    parser.add_argument("--discovery-policy", type=Path, help="reviewed fixture discovery policy to embed")
    parser.add_argument("--discovery-trusted-root", type=Path, help="local root pinned by the fixture discovery policy")
    parser.add_argument("--approved-discovery-sha256", help="independently approved fixture discovery policy digest")
    parser.add_argument("--test-status-helper", type=Path, help="render the same fixture inputs for a private GUI build")
    args = parser.parse_args()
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
    try:
        if args.sigstore_policy:
            policy, root = read_sigstore_trust(args.sigstore_policy, args.trusted_root)
            parsed = sigstore_policy(policy, root)
            sources = {"sigstore-policy-v1.json": policy, "sigstore-root.json": root,
                       "sigstore-profile": parsed["profile"].encode("ascii")}
            if args.enroll_test_tarball:
                if parsed["profile"] != "test":
                    raise ValueError("Only test tarballs can be enrolled.")
                sources["recovery-v1.sh"] = recovery_bytes()
                if all(discovery):
                    discovery_policy, discovery_root = read_sigstore_trust(*discovery[:2])
                    identity = discovery_policy_identity(DiscoveryTrust("test", discovery_policy, discovery_root,
                                                                       args.approved_discovery_sha256))
                    sources.update({"discovery-identity.json": receipt_bytes(vars(identity)),
                                    "discovery-policy.json": discovery_policy, "discovery-root.json": discovery_root})
        else:
            signers = args.allowed_signers.read_bytes()
            if not signers.strip():
                raise ValueError("Supply a nonempty trusted signer list.")
            sources = {"allowed-signers-v1": signers}
        sources.update(status_sources(sources))
        installer = render((SCRIPTS / "install-release.in.sh").read_bytes(), sources)
        with args.output.open("xb") as output:
            output.write(installer)
        if args.test_status_helper:
            with args.test_status_helper.open("xb") as output:
                output.write(status_program(sources))
    except (OSError, ValueError) as error:
        sys.exit(f"make-release-installer: {error}")


if __name__ == "__main__":
    main()
