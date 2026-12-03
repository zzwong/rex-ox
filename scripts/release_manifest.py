#!/usr/bin/env python3
"""Produce and read the v1 manifest for a qualified Linux release target."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


NUMBER = r"(?:0|[1-9][0-9]*)"
POSITIVE = r"[1-9][0-9]*"
VERSION = rf"{NUMBER}\.{NUMBER}\.{NUMBER}"
GLIBC = rf"{NUMBER}\.{NUMBER}(?:\.{NUMBER})?"
COMMIT = r"[a-f0-9]{40}"
SHA256 = r"[a-f0-9]{64}"
KINDS = {"x86_64": ("tar", "rpm"), "aarch64": ("tar",)}
MAX_BYTES = 16 * 1024


def _matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def manifest_name(version, arch):
    return f"rex-ox-{version}-linux-{arch}.manifest-v1.json"


def _asset_name(kind, version, arch):
    if kind == "tar":
        return f"rex-ox-{version}-linux-{arch}.tar.gz"
    if kind == "rpm":
        return f"rex-ox-{version}-1.{arch}.rpm"
    raise ValueError("The package type is not supported.")


def _unique_object(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError("The manifest repeats a JSON key.")
        obj[key] = value
    return obj


def parse_manifest(data, *, version, arch, commit=None, digests=None, min_glibc=None):
    """Check raw JSON against the requested version/arch and any other trusted values.

    If provided, digests is the complete mapping of asset kind to expected SHA-256.
    This checks the document, not its origin or the bytes of any package.
    """
    if not _matches(VERSION, version) or not isinstance(arch, str) or arch not in KINDS:
        raise ValueError("Choose a numeric release version and a supported Linux architecture.")
    if len(data) > MAX_BYTES:
        raise ValueError("The release manifest is too large.")
    try:
        manifest = json.loads(data.decode("utf-8"), object_pairs_hook=_unique_object)
    except (UnicodeError, json.JSONDecodeError, RecursionError):
        raise ValueError("The release manifest is not valid UTF-8 JSON.") from None
    if not isinstance(manifest, dict) or manifest.keys() != {"schema", "product", "version", "commit", "arch", "assets"}:
        raise ValueError("The release manifest has missing or unexpected fields.")
    if type(manifest["schema"]) is not int or manifest["schema"] != 1:
        raise ValueError("The release manifest version is not supported.")
    if (manifest["product"] != "rex-ox" or manifest["version"] != version or manifest["arch"] != arch
            or not _matches(COMMIT, manifest["commit"]) or (commit is not None and manifest["commit"] != commit)):
        raise ValueError("The manifest does not match the requested release.")

    assets = manifest["assets"]
    kinds = KINDS[arch]
    if not isinstance(assets, list) or len(assets) != len(kinds):
        raise ValueError("The release manifest does not list the expected packages.")
    actual_digests = {}
    floor = min_glibc
    for kind, asset in zip(kinds, assets, strict=True):
        if not isinstance(asset, dict) or asset.keys() != {"kind", "name", "sha256", "min_glibc"}:
            raise ValueError("A package record has missing or unexpected fields.")
        if asset["kind"] != kind:
            raise ValueError(f"The manifest expected a {kind} record at this position.")
        if asset["name"] != _asset_name(kind, version, arch) or not _matches(SHA256, asset["sha256"]):
            raise ValueError("A package name or checksum is invalid.")
        # The RPM wraps the same clients as the tarball and inherits their floor.
        if not _matches(GLIBC, asset["min_glibc"]) or (floor is not None and asset["min_glibc"] != floor):
            raise ValueError("A package has an invalid or mismatched glibc requirement.")
        floor = asset["min_glibc"]
        actual_digests[kind] = asset["sha256"]
    if digests is not None and actual_digests != digests:
        raise ValueError("The package checksums do not match the expected values.")
    return manifest


def _produce(output_dir):
    env = os.environ
    version, commit, target = env["VERSION"], env["PACKAGE_SHA"], env["PACKAGE_TARGET"]
    arch = target.removeprefix("linux-")
    if (not _matches(VERSION, version) or not _matches(COMMIT, commit) or arch not in KINDS
            or target != f"linux-{arch}" or env["GITHUB_REF"] != f"refs/tags/v{version}"):
        raise ValueError("Use the tagged checkout's version, full commit SHA and Linux target.")
    requirement = re.fullmatch(rf"glibc ({GLIBC}) or newer", env["REQUIRES"])
    if not requirement or not all(_matches(POSITIVE, env[key]) for key in ("PRODUCER_RUN", "PRODUCER_ATTEMPT")):
        raise ValueError("Use the glibc requirement, run and attempt from the successful package job.")
    output_dir = output_dir.resolve(strict=True)
    handoffs = Path("target/release-assets").resolve()
    if not output_dir.is_dir() or output_dir.is_relative_to(handoffs):
        raise ValueError("Choose an existing output directory outside target/release-assets.")

    # Keep the cache's exact file set and trust policy in the existing verifier.
    verifier = Path(__file__).with_name("package-cache.py")
    checked = subprocess.run([sys.executable, "-I", "-B", verifier, "verify-handoff"], capture_output=True)
    if checked.returncode:
        raise ValueError("The package handoff could not be verified. Check the restored files and package job outputs.")
    assets = []
    for kind in KINDS[arch]:
        # verify-handoff matched each complete checksum line against the files.
        checksum = env["CHECKSUM" if kind == "tar" else "RPM_CHECKSUM"]
        assets.append({"kind": kind, "name": _asset_name(kind, version, arch),
                       "sha256": checksum.split("  ", 1)[0], "min_glibc": requirement[1]})
    document = {"schema": 1, "product": "rex-ox", "version": version, "commit": commit, "arch": arch, "assets": assets}
    data = (json.dumps(document, sort_keys=True, indent=2) + "\n").encode("utf-8")
    if len(data) > MAX_BYTES:
        raise ValueError("The release manifest is too large. Check the package job outputs.")
    path = output_dir / manifest_name(version, arch)
    # Linking a finished file keeps partial writes private and preserves an existing manifest.
    with tempfile.TemporaryDirectory(dir=output_dir) as staging:
        staged = Path(staging) / path.name
        staged.write_bytes(data)
        path.hardlink_to(staged)
    return path


def main():
    parser = argparse.ArgumentParser(description="Write an unsigned manifest for one verified Linux release target.")
    parser.add_argument("output_dir", type=Path, help="existing directory outside target/release-assets")
    args = parser.parse_args()
    try:
        print(_produce(args.output_dir))
    except KeyError as error:
        sys.exit(f"Set {error.args[0]} from the tag run or the successful package job.")
    except FileExistsError:
        sys.exit("The manifest already exists. Choose an empty output location.")
    except OSError:
        sys.exit("Could not write the manifest. Check that the output directory exists and is writable.")
    except ValueError as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
