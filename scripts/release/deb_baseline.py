#!/usr/bin/env python3
"""Fetch the pinned signed baseline release inputs for offline upgrade and update tests."""

import argparse
import ast
from datetime import date, datetime, timezone
import hashlib
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from release_manifest import DEB_ARCH, deb_manifest_name, manifest_name
import release_verify as verify


PIN_FILE = HERE / "deb-baseline-v2.json"
INSTALLER = "install-release.sh"
# The baseline installer finds Cosign on PATH. Keep it apart from the other inputs.
BASELINE_COSIGN = Path("tools") / "cosign"
COSIGN_ARCH = {"x86_64": "amd64", "aarch64": "arm64"}
TAR_ARCH = {deb: tar for tar, deb in DEB_ARCH.items()}
PROVENANCE = "published signed release"
# Warn in the job summary this many days before the baseline installer expires.
EXPIRY_WARNING_DAYS = 60
TAG_FETCH_ATTEMPTS = 3
TAG_FETCH_DELAY = 10
VERSION = r"(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})"


def load_baseline(raw):
    invalid = "Invalid Debian upgrade baseline pins."
    baseline = verify._json_object(raw, invalid)

    def matches(pattern, value):
        return isinstance(value, str) and re.fullmatch(pattern, value) is not None

    if (baseline.keys() != {"tag", "commit", "installer_sha256", *TAR_ARCH}
            or not matches(rf"v{VERSION}", baseline["tag"])
            or not matches(r"[0-9a-f]{40}", baseline["commit"])
            or not matches(r"[0-9a-f]{64}", baseline["installer_sha256"])):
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


def load_installer_pin():
    return load_baseline(PIN_FILE.read_bytes())["installer_sha256"]


def download(name, url, output, limit):
    result = subprocess.run(["curl", "--disable", "--fail", "--silent", "--show-error", "--location",
                             "--proto", "=https", "--proto-redir", "=https", "--max-time", "90",
                             "--retry", "3", "--retry-all-errors",
                             "--max-filesize", str(limit), "--output", output, "--", f"{url}/{name}"], check=False)
    if result.returncode:
        raise ValueError(f"Could not download {name}.")


def fetch_cosign(output):
    subprocess.run([sys.executable, "-I", "-B", HERE / "fetch-cosign.py", output], check=True)


def fetch_tag(pins):
    ref = f'refs/tags/{pins["tag"]}'
    for attempt in range(TAG_FETCH_ATTEMPTS):
        if attempt:
            time.sleep(TAG_FETCH_DELAY * attempt)
        result = subprocess.run(["git", "-c", "credential.helper=", "fetch", "--no-tags", "--depth=1",
                                 "https://github.com/zzwong/rex-ox.git", f"{ref}:{ref}"], check=False)
        if result.returncode == 0:
            break
    else:
        raise ValueError(f"Could not fetch {ref}.")
    commit = subprocess.check_output(["git", "--no-replace-objects", "rev-parse", "--verify", f"{ref}^{{commit}}"],
                                     text=True).strip()
    if commit != pins["commit"]:
        raise ValueError("The source tag does not match the pinned commit.")


def verify_assets(pins, scratch, arch, kinds, cosign=None):
    """Download the pinned assets, their manifests and proofs into scratch, and verify them.

    A caller that already holds the pinned Cosign passes its path to avoid a second download.
    """
    if cosign is None:
        cosign = scratch / "cosign"
        fetch_cosign(cosign)
    elif cosign.name != "cosign":
        raise ValueError("The pinned Cosign path must be named cosign.")
    else:
        verify._check_cosign(search_path=str(cosign.parent))
    tag, commit = pins["tag"], pins["commit"]
    tar_arch = TAR_ARCH[arch]
    version = tag[1:]
    url = f"https://github.com/zzwong/rex-ox/releases/download/{tag}"
    documents = {kind: deb_manifest_name(version, arch) if kind == "deb" else manifest_name(version, tar_arch)
                 for kind in kinds}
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
    root = verify._read_bounded(HERE / "sigstore-trusted-root.json", verify.MAX_TRUSTED_ROOT_BYTES, "trusted root")
    policy = verify.sigstore_policy(verify.production_policy(tag, commit), root)
    with verify.pinned_cosign(search_path=str(cosign.parent), scratch_parent=scratch) as snapshot:
        for kind, name in documents.items():
            manifest = verify.verify_sigstore_bytes(
                verify._read_bounded(scratch / name, verify.MAX_BYTES, "manifest"),
                verify._read_bounded(scratch / f"{name}.sigstore.json", verify.MAX_BUNDLE_BYTES, "proof"),
                policy, root, snapshot, version=version, arch=tar_arch, kind=kind, scratch_parent=scratch,
            )
            if manifest["commit"] != commit:
                raise ValueError("The signed manifest does not match the pinned commit.")
            if kind == "deb" and manifest["tar_sha256"] != pins["tar_sha256"]:
                raise ValueError("The signed Debian manifest does not match the pinned tarball SHA-256.")
            with verify.open_regular(scratch / pins[kind]) as stream:
                verify.verify_asset(stream, pins[kind], verify.asset_record(manifest, kind))
    return documents


def fetch(pins, output, arch):
    with tempfile.TemporaryDirectory(prefix="deb-baseline-", dir=output) as directory:
        scratch = Path(directory)
        verify_assets(pins, scratch, arch, ("deb", "tar"))
        # Qualification compares the installed AppStream XML with the producing commit.
        fetch_tag(pins)
        for kind in ("deb", "tar"):
            (output / pins[kind]).hardlink_to(scratch / pins[kind])
    print(f"Verified the {arch} Debian upgrade baseline {pins['tag']} at {pins['commit']}.")


def baseline_verifier(commit):
    """Read the Cosign and trust pins that the baseline installer embeds from its tagged source."""
    source = subprocess.check_output(["git", "--no-replace-objects", "cat-file", "blob",
                                      f"{commit}:scripts/release_verify.py"])
    pins = {}
    for node in ast.parse(source).body:
        if (isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name)
                and node.targets[0].id in ("COSIGN_VERSION", "COSIGN_SHA256", "PRODUCTION_EXPIRES")):
            pins[node.targets[0].id] = ast.literal_eval(node.value)
    if (pins.keys() != {"COSIGN_VERSION", "COSIGN_SHA256", "PRODUCTION_EXPIRES"}
            or not re.fullmatch(VERSION, pins["COSIGN_VERSION"]) or not isinstance(pins["COSIGN_SHA256"], dict)):
        raise ValueError("Could not read the baseline installer's verifier pins.")
    return pins["COSIGN_VERSION"], pins["COSIGN_SHA256"], date.fromisoformat(pins["PRODUCTION_EXPIRES"])


def warn_before_expiry(pins, expires, today):
    days = (expires - today).days
    if days > EXPIRY_WARNING_DAYS:
        return
    text = (f"The {pins['tag']} baseline installer stops verifying releases on {expires.isoformat()} UTC, "
            f"in {days} days. Move the baseline to a newer release before then, or the release recipients fail.")
    print(f"::warning title=Baseline expires in {days} days::{text}", flush=True)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as stream:
            print(f"> [!WARNING]\n> {text}\n", file=stream)


def baseline_cosign(pins, scratch, cosign):
    """Place the Cosign build that the baseline installer pins for this host in scratch/tools."""
    version, digests, expires = baseline_verifier(pins["commit"])
    # The baseline installer refuses to verify on or after its own expiry date.
    today = datetime.now(timezone.utc).date()
    if today >= expires:
        raise ValueError(f"The {pins['tag']} installer stopped verifying releases on {expires.isoformat()} UTC. "
                         "Move the baseline to a newer release.")
    warn_before_expiry(pins, expires, today)
    machine = platform.machine()
    if machine not in COSIGN_ARCH or not re.fullmatch(r"[0-9a-f]{64}", digests.get(machine, "")):
        raise ValueError(f"The {pins['tag']} installer does not pin Cosign for this host.")
    target = scratch / BASELINE_COSIGN
    target.parent.mkdir(mode=0o700)
    if (version, digests[machine]) == (verify.COSIGN_VERSION, verify.COSIGN_SHA256[machine]):
        target.hardlink_to(cosign)
        return target
    name = f"cosign-linux-{COSIGN_ARCH[machine]}"
    download(name, f"https://github.com/sigstore/cosign/releases/download/v{version}", target.parent / name,
             verify.MAX_COSIGN_BYTES)
    with verify.open_regular(target.parent / name) as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != digests[machine]:
            raise ValueError(f"The Cosign {version} SHA-256 does not match the {pins['tag']} pin.")
    os.chmod(target.parent / name, 0o500)
    (target.parent / name).rename(target)
    return target


def fetch_tarball(pins, installer_sha256, output, arch, cosign=None):
    """Keep the tarball with its signed manifest and proof, the baseline tag's own installer, and its Cosign."""
    with tempfile.TemporaryDirectory(prefix="tar-baseline-", dir=output) as directory:
        scratch = Path(directory)
        if cosign is None:
            cosign = scratch / "cosign"
            fetch_cosign(cosign)
        manifest = verify_assets(pins, scratch, arch, ("tar",), cosign)["tar"]
        fetch_tag(pins)
        installer = subprocess.check_output(["git", "--no-replace-objects", "cat-file", "blob",
                                             f'{pins["commit"]}:scripts/{INSTALLER}'])
        if hashlib.sha256(installer).hexdigest() != installer_sha256:
            raise ValueError(f"The {pins['tag']} {INSTALLER} SHA-256 does not match the pin.")
        (scratch / INSTALLER).write_bytes(installer)
        baseline_cosign(pins, scratch, cosign)
        for name in (pins["tar"], manifest, f"{manifest}.sigstore.json", INSTALLER):
            (output / name).hardlink_to(scratch / name)
        (output / BASELINE_COSIGN.parent).mkdir(mode=0o700)
        (output / BASELINE_COSIGN).hardlink_to(scratch / BASELINE_COSIGN)
    print(f"Verified the {arch} tarball baseline {pins['tag']} at {pins['commit']} and its installer.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="command", required=True)
    pins_parser = subcommands.add_parser("pins", help="print the baseline tag and commit as TSV")
    fetch_parser = subcommands.add_parser("fetch", help="fetch into an existing private directory")
    tarball_parser = subcommands.add_parser(
        "fetch-tarball",
        help="fetch the tarball, its signed manifest and the tag's installer into an existing private directory")
    for command in (pins_parser, fetch_parser, tarball_parser):
        command.add_argument("--arch", required=True, choices=TAR_ARCH)
    tarball_parser.add_argument("--cosign", type=Path,
                                help="a pinned Cosign already on this host, checked again instead of downloaded")
    for command in (fetch_parser, tarball_parser):
        command.add_argument("version", help="candidate workspace version")
        command.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        pins = load_pins(args.arch)
        if args.command == "pins":
            print(pins["tag"], pins["commit"], sep="\t")
        else:
            if (not re.fullmatch(VERSION, args.version)
                    or tuple(map(int, args.version.split("."))) <= tuple(map(int, pins["tag"][1:].split(".")))):
                raise ValueError(f'The candidate version must sort after the pinned Debian upgrade baseline ({pins["tag"]}).')
            if args.command == "fetch":
                fetch(pins, args.output, args.arch)
            else:
                fetch_tarball(pins, load_installer_pin(), args.output, args.arch, args.cosign)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Debian upgrade baseline: {error}")


if __name__ == "__main__":
    main()
