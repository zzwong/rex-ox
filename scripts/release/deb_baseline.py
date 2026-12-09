#!/usr/bin/env python3
"""Fetch the pinned signed Debian upgrade inputs for an offline guest."""

import argparse
import hashlib
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from release_manifest import DEB_ARCH, deb_manifest_name, manifest_name
import release_verify as verify


PIN_FILE = HERE / "deb-baseline-v2.json"
TAR_ARCH = {deb: tar for tar, deb in DEB_ARCH.items()}
PROVENANCE = "published signed release"
VERSION = r"(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})"


def load_baseline(raw):
    invalid = "Invalid Debian upgrade baseline pins."
    baseline = verify._json_object(raw, invalid)

    def matches(pattern, value):
        return isinstance(value, str) and re.fullmatch(pattern, value) is not None

    if (baseline.keys() != {"tag", "commit", *TAR_ARCH}
            or not matches(rf"v{VERSION}", baseline["tag"])
            or not matches(r"[0-9a-f]{40}", baseline["commit"])):
        raise ValueError(invalid)
    version = baseline["tag"][1:]
    for deb_arch, tar_arch in TAR_ARCH.items():
        pins = baseline[deb_arch]
        if (not isinstance(pins, dict) or pins.keys() != {"deb", "deb_sha256", "tar", "tar_sha256"}
                or not all(matches(r"[0-9a-f]{64}", pins[f"{kind}_sha256"]) for kind in ("deb", "tar"))):
            raise ValueError(invalid)
        if pins["deb"] != f"rex-ox_{version}-1_{deb_arch}.deb" or pins["tar"] != f"rex-ox-{version}-linux-{tar_arch}.tar.gz":
            raise ValueError("The Debian upgrade baseline asset names must match its tag and architecture.")
    return baseline


def load_pins(arch):
    baseline = load_baseline(PIN_FILE.read_bytes())
    return {"tag": baseline["tag"], "commit": baseline["commit"], **baseline[arch]}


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


def fetch(pins, output, arch):
    tag, commit = pins["tag"], pins["commit"]
    tar_arch = TAR_ARCH[arch]
    version = tag[1:]
    url = f"https://github.com/zzwong/rex-ox/releases/download/{tag}"
    with tempfile.TemporaryDirectory(prefix="deb-baseline-", dir=output) as directory:
        scratch = Path(directory)
        documents = {"deb": deb_manifest_name(version, arch), "tar": manifest_name(version, tar_arch)}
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
                    policy, root, cosign, version=version, arch=tar_arch, kind=kind, scratch_parent=scratch,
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
    print(f"Verified the {arch} Debian upgrade baseline {tag} at {commit}.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="command", required=True)
    pins_parser = subcommands.add_parser("pins", help="print the baseline tag and commit as TSV")
    fetch_parser = subcommands.add_parser("fetch", help="fetch into an existing private directory")
    for command in (pins_parser, fetch_parser):
        command.add_argument("--arch", required=True, choices=TAR_ARCH)
    fetch_parser.add_argument("version", help="candidate workspace version")
    fetch_parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        pins = load_pins(args.arch)
        if args.command == "pins":
            print(pins["tag"], pins["commit"], sep="\t")
        else:
            if (not re.fullmatch(VERSION, args.version)
                    or tuple(map(int, args.version.split("."))) <= tuple(map(int, pins["tag"][1:].split(".")))):
                raise ValueError(f'The candidate version must sort after the pinned Debian upgrade baseline ({pins["tag"]}).')
            fetch(pins, args.output, args.arch)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Debian upgrade baseline: {error}")


if __name__ == "__main__":
    main()
