#!/usr/bin/env python3
"""Build a local Flatpak bundle from a checksum-verified release tarball."""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
import tempfile
from pathlib import Path


MANIFEST = Path(__file__).resolve().parents[1] / "packaging/flatpak/io.github.zzwong.RexOx.json"
BRANCH = "local"


def flatpak(*args):
    subprocess.run(["flatpak", *args], check=True)


def bundle(archive: Path, expected: str, output: Path):
    # Use the same sources, install commands and permissions as Flatpak Builder,
    # without requiring a remote or letting the tool fetch runtimes or sources.
    manifest = json.loads(MANIFEST.read_text())
    (module,) = manifest["modules"]
    (arch,) = module["only-arches"]
    if not re.fullmatch(rf"rex-ox-\d+\.\d+\.\d+-linux-{arch}\.tar\.gz", archive.name, re.ASCII):
        raise SystemExit(f"Use the release tarball named rex-ox-X.Y.Z-linux-{arch}.tar.gz.")
    if not archive.is_file():
        raise SystemExit("Release tarball not found. Check the path to the archive.")
    tarball, metainfo = module["sources"]
    app_id = manifest["id"]
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".flatpak-", dir=output) as work:
        work = Path(work)
        local = work / tarball["path"]
        shutil.copyfile(archive, local)
        with local.open("rb") as stream:
            actual = hashlib.file_digest(stream, "sha256").hexdigest()
        if actual != expected.lower():
            raise SystemExit("The archive checksum does not match. Check the file and its expected SHA-256.")

        source = work / "source"
        source.mkdir()
        subprocess.run(["tar", "-xf", local, "-C", source, f"--strip-components={tarball['strip-components']}"], check=True)
        shutil.copy2(MANIFEST.parent / metainfo["path"], source)

        app, repo = work / "app", work / "repo"
        build_dir = f"/run/build/{module['name']}"
        flatpak("build-init", f"--arch={arch}", app, app_id, manifest["sdk"], manifest["runtime"], manifest["runtime-version"])
        flatpak("build", "--unshare=network", f"--bind-mount={build_dir}={source}", f"--build-dir={build_dir}", app,
                "sh", "-ec", "\n".join(module["build-commands"]))
        flatpak("build-finish", "--no-inherit-permissions", f"--command={manifest['command']}", *manifest["finish-args"], app)
        flatpak("build-export", f"--arch={arch}", repo, app, BRANCH)
        filename = f"{app_id}-{arch}.flatpak"
        flatpak("build-bundle", f"--arch={arch}", repo, work / filename, app_id, BRANCH)
        (work / filename).replace(output / filename)
    print(output / filename)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="x86-64 release tarball")
    parser.add_argument("sha256", help="expected SHA-256 from the trusted build or release")
    parser.add_argument("output", type=Path, help="directory for the local bundle")
    args = parser.parse_args()
    if len(args.sha256) != 64 or any(c not in "0123456789abcdefABCDEF" for c in args.sha256):
        parser.error("give the expected SHA-256 as 64 hexadecimal digits")
    if not shutil.which("flatpak"):
        parser.error("Flatpak is not installed. Install Flatpak and the required Platform and SDK first.")
    try:
        bundle(args.archive, args.sha256, args.output.resolve())
    except subprocess.CalledProcessError:
        raise SystemExit("Could not build the Flatpak. Check the message above before trying again.") from None
    except OSError:
        raise SystemExit("Could not read the archive or write the bundle. Check the paths and permissions.") from None


if __name__ == "__main__":
    main()
