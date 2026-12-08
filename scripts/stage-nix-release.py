#!/usr/bin/env python3
"""Verify a local release tarball with Sigstore and stage it for the Nix recipe."""

import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
from release_manifest import VERSION, manifest_name
from release_payload import CHUNK_BYTES, stage_payload
from release_verify import _trusted_snapshot_dir, open_regular


ARCH = "x86_64"


def copy(source, destination, mode):
    with open_regular(source) as stream, destination.open("xb") as output:
        shutil.copyfileobj(stream, output, CHUNK_BYTES)
    destination.chmod(mode)


def stage(version, work, archive, manifest, bundle, cosign):
    if not re.fullmatch(VERSION, version):
        raise ValueError("Use a numeric X.Y.Z release version without a leading v.")
    # Protect the parent before creating files or adding any directory to PATH.
    work = _trusted_snapshot_dir(work, private_leaf=True)
    if os.pathsep in str(work):
        raise ValueError("The build directory must not contain a PATH separator.")
    downloads, snapshots, tools = (work / name for name in ("downloads", "snapshots", "verifier-bin"))
    for directory in (downloads, snapshots, tools):
        directory.mkdir(mode=0o700)
    checked_archive = downloads / f"rex-ox-{version}-linux-{ARCH}.tar.gz"
    metadata = manifest_name(version, ARCH)
    copy(archive, checked_archive, 0o400)
    copy(manifest, downloads / metadata, 0o400)
    copy(bundle, downloads / f"{metadata}.sigstore.json", 0o400)
    copy(cosign, tools / "cosign", 0o500)

    subprocess.run(
        ["bash", "--posix", SCRIPTS / "install-release.sh", "--verify-only", f"v{version}", downloads,
         "tar", "--snapshot-dir", snapshots],
        env=os.environ | {"PATH": f"{tools}:{os.environ['PATH']}"}, stdout=sys.stderr, check=True,
    )
    # Keep the same archive under exclusive control through extraction.
    staging = work / "staged"
    staging.mkdir(mode=0o700)
    with open_regular(checked_archive, protected=True) as stream:
        return stage_payload(stream, staging, version=version, arch=ARCH)


if __name__ == "__main__":
    if len(sys.argv) != 7:
        sys.exit("Usage: stage-nix-release.py VERSION BUILD_DIR ARCHIVE MANIFEST BUNDLE COSIGN_BINARY")
    os.umask(0o077)
    try:
        print(stage(sys.argv[1], *(Path(path) for path in sys.argv[2:])))
    except subprocess.CalledProcessError:
        sys.exit(1)
    except (OSError, ValueError) as error:
        sys.exit(f"stage-nix-release: {error}")
