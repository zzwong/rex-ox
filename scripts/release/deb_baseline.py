#!/usr/bin/env python3
"""Fetch the pinned signed Debian upgrade inputs for an offline guest."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
PIN_FILE = HERE / "deb-baseline-v1.json"
PROVENANCE = "published signed release"
VERSION = r"(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})"


def load_pins():
    pins = json.loads(PIN_FILE.read_bytes())
    if not isinstance(pins, dict) or pins.keys() != {"tag", "commit", "deb", "deb_sha256", "tar", "tar_sha256"}:
        raise ValueError("Invalid Debian upgrade baseline pins.")
    if (not all(isinstance(value, str) for value in pins.values())
            or not re.fullmatch(rf"v{VERSION}", pins["tag"])
            or not re.fullmatch(r"[0-9a-f]{40}", pins["commit"])
            or not all(re.fullmatch(r"[0-9a-f]{64}", pins[f"{kind}_sha256"]) for kind in ("deb", "tar"))):
        raise ValueError("Invalid Debian upgrade baseline pins.")
    version = pins["tag"][1:]
    if pins["deb"] != f"rex-ox_{version}-1_amd64.deb" or pins["tar"] != f"rex-ox-{version}-linux-x86_64.tar.gz":
        raise ValueError("The Debian upgrade baseline asset names must match its tag.")
    return pins


def download(name, url, output, limit):
    result = subprocess.run(["curl", "--disable", "--fail", "--silent", "--show-error", "--location",
                             "--proto", "=https", "--proto-redir", "=https", "--max-time", "90",
                             "--max-filesize", str(limit), "--output", output, "--", f"{url}/{name}"], check=False)
    if result.returncode:
        raise ValueError(f"Could not download {name}.")


def fetch_cosign(output):
    subprocess.run([sys.executable, "-I", "-B", HERE / "fetch-cosign.py", output], check=True)


def fetch_tag(pins):
    ref = f'refs/tags/{pins["tag"]}'
    subprocess.run(["git", "-c", "credential.helper=", "fetch", "--no-tags", "--depth=1",
                    "https://github.com/zzwong/rex-ox.git", f"{ref}:{ref}"], check=True)
    commit = subprocess.check_output(["git", "--no-replace-objects", "rev-parse", "--verify", f"{ref}^{{commit}}"],
                                     text=True).strip()
    if commit != pins["commit"]:
        raise ValueError("The source tag does not match the pinned commit.")


def fetch(pins, output):
    sys.path.insert(0, str(HERE.parent))
    import release_verify as verify
    from release_manifest import deb_manifest_name, manifest_name

    tag, commit = pins["tag"], pins["commit"]
    version = tag[1:]
    url = f"https://github.com/zzwong/rex-ox/releases/download/{tag}"
    with tempfile.TemporaryDirectory(prefix="deb-baseline-", dir=output) as directory:
        scratch = Path(directory)
        documents = {"deb": deb_manifest_name(version), "tar": manifest_name(version, "x86_64")}
        for kind in documents:
            name = pins[kind]
            download(name, url, scratch / name, verify.MAX_ARCHIVE_BYTES)
            with verify.open_regular(scratch / name) as stream:
                if hashlib.file_digest(stream, "sha256").hexdigest() != pins[f"{kind}_sha256"]:
                    raise ValueError(f"{name} SHA-256 does not match the pin.")
        for name in documents.values():
            download(name, url, scratch / name, verify.MAX_BYTES)
            bundle = f"{name}.sigstore.json"
            download(bundle, url, scratch / bundle, verify.MAX_BUNDLE_BYTES)
        fetch_cosign(scratch / "cosign")
        root = verify._read_bounded(HERE / "sigstore-trusted-root.json", verify.MAX_TRUSTED_ROOT_BYTES, "trusted root")
        policy = verify.sigstore_policy(verify.production_policy(tag, commit), root)
        with verify.pinned_cosign(search_path=str(scratch), scratch_parent=scratch) as cosign:
            for kind, name in documents.items():
                manifest = verify.verify_sigstore_bytes(
                    verify._read_bounded(scratch / name, verify.MAX_BYTES, "manifest"),
                    verify._read_bounded(scratch / f"{name}.sigstore.json", verify.MAX_BUNDLE_BYTES, "proof"),
                    policy, root, cosign, version=version, arch="x86_64", kind=kind, scratch_parent=scratch,
                )
                if manifest["commit"] != commit:
                    raise ValueError("The signed manifest does not match the pinned commit.")
                if kind == "deb" and manifest["tar_sha256"] != pins["tar_sha256"]:
                    raise ValueError("The signed Debian manifest does not match the pinned tarball SHA-256.")
                with verify.open_regular(scratch / pins[kind]) as stream:
                    verify.verify_asset(stream, pins[kind], verify.asset_record(manifest, kind))
        # Qualification compares the installed AppStream XML with the producing commit.
        fetch_tag(pins)
        for kind in documents:
            (output / pins[kind]).hardlink_to(scratch / pins[kind])
    print(f"Verified the Debian upgrade baseline {tag} at {commit}.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="command", required=True)
    subcommands.add_parser("pins", help="print the baseline tag and commit as TSV")
    fetch_parser = subcommands.add_parser("fetch", help="fetch into an existing private directory")
    fetch_parser.add_argument("version", help="candidate workspace version")
    fetch_parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        pins = load_pins()
        if args.command == "pins":
            print(pins["tag"], pins["commit"], sep="\t")
        else:
            if (not re.fullmatch(VERSION, args.version)
                    or tuple(map(int, args.version.split("."))) <= tuple(map(int, pins["tag"][1:].split(".")))):
                raise ValueError(f'The candidate version must sort after the pinned Debian upgrade baseline ({pins["tag"]}).')
            fetch(pins, args.output)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Debian upgrade baseline: {error}")


if __name__ == "__main__":
    main()
