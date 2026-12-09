#!/usr/bin/env python3
"""Unpack an Actions artifact that the Pages workflow downloaded as a zip.

  artifact.py unpack --sha256 HEX [--only PATH]... DOWNLOAD DIR
      DOWNLOAD must hold one file: the artifact archive, whose SHA-256 must
      be HEX. Write its files under DIR, creating DIR if needed. With
      --only, the archive must hold exactly those paths. A file that
      already exists under DIR is never replaced.

The jobs download artifacts with skip-decompress, so the bytes checked
against the digest recorded by the uploading job are the bytes unpacked.
"""

import argparse
import hashlib
from io import BytesIO
import os
from pathlib import Path, PurePosixPath
import re
import stat
import sys
from zipfile import BadZipFile, ZipFile, ZIP_DEFLATED, ZIP_STORED

SHA256 = re.compile(r"[0-9a-f]{64}")
# The Pages site may not exceed 1 GB.
MAX_ARCHIVE_BYTES = 1 << 30
MAX_MEMBERS = 10_000


def archive_bytes(download, sha256):
    if not SHA256.fullmatch(sha256 or ""):
        raise ValueError("Give the artifact digest as 64 lowercase hexadecimal digits.")
    download = Path(download)
    if download.is_symlink() or not download.is_dir():
        raise ValueError(f"{download} is not a download directory.")
    entries = list(download.iterdir())
    if len(entries) != 1 or entries[0].is_symlink() or not entries[0].is_file():
        raise ValueError(f"{download} must hold exactly one downloaded archive.")
    with open(entries[0], "rb") as stream:
        data = stream.read(MAX_ARCHIVE_BYTES + 1)
    if len(data) > MAX_ARCHIVE_BYTES:
        raise ValueError("The artifact archive is too large.")
    if hashlib.sha256(data).hexdigest() != sha256:
        raise ValueError("The artifact archive differs from the digest its job recorded.")
    return data


def member_path(name):
    path = PurePosixPath(name)
    if (not name or "\\" in name or name != path.as_posix() or path.is_absolute()
            or any(part in ("", ".", "..") for part in path.parts)):
        raise ValueError(f"The artifact names an unsafe path: {name!r}.")
    return path


def unpack(download, sha256, directory, only=None):
    """Write the archive's regular files under directory and return their paths."""
    data = archive_bytes(download, sha256)
    try:
        return extract(ZipFile(BytesIO(data)), directory, only)
    except BadZipFile as error:
        raise ValueError(f"The artifact archive is damaged: {error}") from None


def extract(archive, directory, only):
    with archive:
        members = archive.infolist()
        names = [member.filename for member in members]
        if not 0 < len(members) <= MAX_MEMBERS or len(set(names)) != len(names):
            raise ValueError("The artifact must hold a bounded number of distinct files.")
        if only is not None and sorted(names) != sorted(only):
            raise ValueError("The artifact must hold exactly: " + ", ".join(sorted(only)) + ".")
        total = 0
        for member in members:
            mode = member.external_attr >> 16
            if (member.is_dir() or (mode and not stat.S_ISREG(mode)) or member.flag_bits & 1
                    or member.compress_type not in (ZIP_STORED, ZIP_DEFLATED)):
                raise ValueError(f"{member.filename} is not a plain regular file in the artifact.")
            member_path(member.filename)
            total += member.file_size
        if total > MAX_ARCHIVE_BYTES:
            raise ValueError("The artifact holds too many bytes.")
        root = Path(directory)
        if not root.is_dir():
            root.mkdir(parents=True)
            root.chmod(0o755)
        for member in members:
            target = root.joinpath(*member_path(member.filename).parts)
            for parent in reversed(target.relative_to(root).parents[:-1]):
                folder = root / parent
                if folder.is_symlink():
                    raise ValueError(f"{folder} is a symbolic link.")
                if not folder.is_dir():
                    # Pages serves only what every user can read, whatever the umask.
                    folder.mkdir()
                    folder.chmod(0o755)
            with archive.open(member) as source, open(target, "xb") as output:
                while chunk := source.read(1 << 20):
                    output.write(chunk)
            os.chmod(target, 0o644)
        return sorted(names)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("unpack", help="check and unpack a downloaded artifact archive")
    command.add_argument("--sha256", required=True, help="the artifact digest recorded by its job")
    command.add_argument("--only", action="append", metavar="PATH", help="a path the artifact must hold")
    command.add_argument("download", type=Path)
    command.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        names = unpack(args.download, args.sha256, args.directory, args.only)
    except (OSError, ValueError) as error:
        sys.exit(f"artifact: {error}")
    print(f"Unpacked {len(names)} files into {args.directory}.")


if __name__ == "__main__":
    main()
