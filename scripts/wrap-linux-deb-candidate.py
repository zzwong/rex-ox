#!/usr/bin/env python3
"""Wrap a same-run Linux tarball as a Debian candidate on native Ubuntu 24.04."""

import argparse
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))

from package_deb import committed_file, run, wrap
from release_manifest import COMMIT, GLIBC, SHA256, VERSION


def build(args):
    for value, pattern, message in (
        (args.version, VERSION, "Use an exact numeric version X.Y.Z without a leading v."),
        (args.commit, COMMIT, "Use the full lowercase producing commit SHA."),
        (args.sha256, SHA256, "Use the lowercase SHA-256 digest of the source tarball."),
        (args.min_glibc, GLIBC, "Use the numeric glibc floor from the producing build."),
    ):
        if not re.fullmatch(pattern, value):
            raise ValueError(message)
    if tuple(map(int, args.min_glibc.split("."))) > (2, 39):
        raise ValueError("The candidate's glibc floor must not exceed Ubuntu 24.04's glibc 2.39.")

    os_release = platform.freedesktop_os_release()
    if (os_release.get("ID"), os_release.get("VERSION_ID")) != ("ubuntu", "24.04"):
        raise ValueError("Use native Ubuntu 24.04 to wrap a Debian candidate.")

    source = args.source.resolve(strict=True)
    checkout = Path(run("git", "rev-parse", "--show-toplevel", cwd=source).rstrip("\n"))
    if checkout != source or run("git", "rev-parse", "HEAD", cwd=source).strip() != args.commit:
        raise ValueError("Use the root of the producing checkout at the expected commit.")
    metadata = tomllib.loads(committed_file(source, args.commit, "Cargo.toml").decode("utf-8"))
    try:
        version = metadata["workspace"]["package"]["version"]
    except (KeyError, TypeError):
        raise ValueError("The producing commit has no Cargo workspace package version.") from None
    if version != args.version:
        raise ValueError("The version does not match the producing commit's Cargo workspace version.")

    arch = os.uname().machine
    record = {"name": f"rex-ox-{args.version}-linux-{arch}.tar.gz", "sha256": args.sha256,
              "min_glibc": args.min_glibc}
    return wrap(source=source, commit=args.commit, version=args.version, archive=args.archive,
                record=record, output=args.output, arch=arch)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, allow_abbrev=False,
        epilog="Use only inputs from the build that produced the tarball. Matching these inputs does not "
               "authenticate a download. Keep the tarball under your exclusive control until wrapping finishes.",
    )
    parser.add_argument("--source", required=True, type=Path, metavar="CHECKOUT")
    parser.add_argument("--commit", required=True, metavar="SHA")
    parser.add_argument("--sha256", required=True, metavar="TAR_SHA256")
    parser.add_argument("--min-glibc", required=True, metavar="FLOOR")
    parser.add_argument("version", metavar="VERSION")
    parser.add_argument("archive", type=Path, metavar="TAR")
    parser.add_argument("output", type=Path, metavar="OUTPUT_DIR", help="existing output directory")
    args = parser.parse_args()
    os.umask(0o022)
    try:
        print(build(args))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"wrap-linux-deb-candidate: {error}")


if __name__ == "__main__":
    main()
