#!/usr/bin/env python3
"""Prepare verified published inputs for the NixOS guest without unpacking them."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from release_manifest import MAX_BYTES, VERSION, manifest_name, parse_manifest
from release_payload import MAX_ARCHIVE_BYTES
from release_verify import MAX_BUNDLE_BYTES, _trusted_snapshot_dir

REPOSITORY = "https://github.com/zzwong/rex-ox"
ARCH = "x86_64"


def source_git_env():
    # Do not let a local repository override or URL rewrite select the unsigned verifier.
    return {"PATH": os.environ["PATH"], "LC_ALL": "C", "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull, "GIT_TERMINAL_PROMPT": "0"}


def checkout_tag(source, tag):
    git = ["git", "-C", source, "-c", "protocol.allow=never", "-c", "protocol.https.allow=always",
           "-c", "http.sslVerify=true", "-c", "http.followRedirects=false"]
    env = source_git_env()
    subprocess.run([*git, "init", "--quiet", "--template="], env=env, check=True)
    subprocess.run([*git, "fetch", "--quiet", "--no-tags", "--depth=1",
                    f"{REPOSITORY}.git", f"refs/tags/{tag}"], env=env, check=True)
    subprocess.run([*git, "checkout", "--quiet", "--detach", "FETCH_HEAD"], env=env, check=True)
    return subprocess.check_output([*git, "rev-parse", "HEAD^{commit}"], env=env, text=True).strip()


def prepare(tag, work):
    if not re.fullmatch(f"v{VERSION}", tag):
        raise ValueError("Use a published release tag in the form vX.Y.Z.")
    work = _trusted_snapshot_dir(work, private_leaf=True)
    if os.pathsep in str(work):
        raise ValueError("The working directory must not contain a PATH separator.")
    source, inputs = work / "release-source", work / "inputs"
    source.mkdir(mode=0o700)
    inputs.mkdir(mode=0o700)
    commit = checkout_tag(source, tag)

    version = tag[1:]
    archive = f"rex-ox-{version}-linux-{ARCH}.tar.gz"
    manifest = manifest_name(version, ARCH)
    bundle = f"{manifest}.sigstore.json"
    for name, limit in ((manifest, MAX_BYTES), (bundle, MAX_BUNDLE_BYTES), (archive, MAX_ARCHIVE_BYTES)):
        subprocess.run(["curl", "--disable", "--fail", "--silent", "--show-error", "--location",
                        "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "15",
                        "--max-time", "300", "--max-filesize", str(limit), "--output", inputs / name,
                        "--", f"{REPOSITORY}/releases/download/{tag}/{name}"], check=True)

    subprocess.run([sys.executable, "-I", "-B", source / "scripts/release/fetch-cosign.py", inputs / "cosign"],
                   check=True)
    snapshots = work / "snapshots"
    snapshots.mkdir(mode=0o700)
    subprocess.run(["sh", source / "scripts/install-release.sh", "--verify-only", tag, inputs, "tar",
                    "--snapshot-dir", snapshots], env=os.environ | {"PATH": f"{inputs}:{Path(sys.executable).parent}:{os.environ['PATH']}"},
                   check=True)

    # Use the verified metadata, and bind the recipe checkout to the signed commit.
    checked = parse_manifest((inputs / manifest).read_bytes(), version=version, arch=ARCH, commit=commit)
    tar = checked["assets"][0]
    pins = {"version": version, "arch": ARCH, "sha256": tar["sha256"]}
    (inputs / "release-pins.json").write_text(json.dumps(pins) + "\n")
    print(f"Published release: {tag}, {archive}, commit {commit}, SHA-256 {tar['sha256']}, glibc {tar['min_glibc']}.")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("Usage: prepare-nixos-release.py vX.Y.Z PRIVATE_DIR")
    os.umask(0o077)
    try:
        prepare(sys.argv[1], Path(sys.argv[2]))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"prepare-nixos-release: {error}")
