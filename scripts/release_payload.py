#!/usr/bin/env python3
"""Validate and stage a Linux release tarball in a private directory."""

import argparse
import gzip
import os
from pathlib import Path
import re
import shutil
import stat
import struct
import sys
import tarfile
import zlib


APP_ID = "io.github.zzwong.RexOx"
VERSION = r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}"
ELF_MACHINE = {"x86_64": 62, "aarch64": 183}
CLIENTS = {"bin/rex-gui", "bin/rex-tui"}
DESKTOP = f"share/applications/{APP_ID}.desktop"
DESKTOP_KEY = re.compile(r"[A-Za-z0-9-]+(?:\[[A-Za-z0-9_.@-]+\])?")
ICONS = {
    f"share/icons/hicolor/{size}x{size}/apps/{APP_ID}.png": size
    for size in (16, 24, 32, 48, 64, 128, 256, 512)
}
NOTICES = "share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
FILES = CLIENTS | ICONS.keys() | {
    DESKTOP, NOTICES, "share/doc/rex-ox/README.md",
    "share/doc/rex-ox/CHANGELOG.md", "share/licenses/rex-ox/LICENSE",
}
DIRECTORIES = {str(parent) for name in FILES for parent in Path(name).parents}
MAX_PAYLOAD_BYTES = 256 * 1024 * 1024
MAX_ARCHIVE_BYTES = MAX_PAYLOAD_BYTES + 1024 * 1024
MAX_DESKTOP_BYTES = 64 * 1024
MAX_NAME_BYTES = 512
CHUNK_BYTES = 1024 * 1024
BLOCK = tarfile.BLOCKSIZE
ZERO_BLOCK = bytes(BLOCK)


def _read_exact(stream, size):
    data = stream.read(size)
    if len(data) != size:
        raise ValueError("The release archive is truncated.")
    return data


def _read_padding(stream, size):
    if any(_read_exact(stream, -size % BLOCK)):
        raise ValueError("The release archive has invalid member padding.")


def _member(stream, header):
    # Parse each fixed-size header before trusting its size or any extension.
    member = tarfile.TarInfo.frombuf(header, "utf-8", "strict")
    if member.type == tarfile.GNUTYPE_LONGNAME:
        if member.name != "././@LongLink" or not 1 < member.size <= MAX_NAME_BYTES:
            raise ValueError("The release archive has invalid long-name metadata.")
        name = _read_exact(stream, member.size)
        _read_padding(stream, member.size)
        if not name.endswith(b"\0") or b"\0" in name[:-1]:
            raise ValueError("The release archive has invalid long-name metadata.")
        member = tarfile.TarInfo.frombuf(_read_exact(stream, BLOCK), "utf-8", "strict")
        member.name = name[:-1].decode("utf-8")
    if member.type not in (tarfile.REGTYPE, tarfile.DIRTYPE) or member.linkname:
        raise ValueError("The release archive contains an unsupported member type.")
    if member.isdir():
        member.name = member.name.rstrip("/")
    return member


def _check_desktop(data):
    # Desktop entries use single-line values and exact group headers.
    entries = {}
    in_group = False
    for raw_line in data.decode("utf-8").split("\n"):
        line = raw_line.rstrip("\r").strip(" \t")
        if not line or line.startswith("#"):
            continue
        if not in_group and line == "[Desktop Entry]":
            in_group = True
            continue
        key, separator, value = line.partition("=")
        key = key.rstrip(" \t")
        if not in_group or not separator or not DESKTOP_KEY.fullmatch(key) or key in entries or "\0" in value:
            raise ValueError("The release desktop entry has invalid syntax.")
        entries[key] = value.lstrip(" \t")

    expected = {"Type": "Application", "Exec": "rex-gui", "Icon": APP_ID, "StartupWMClass": APP_ID}
    if any(entries.get(key) != value for key, value in expected.items()):
        raise ValueError("The release desktop entry does not match the launcher ID and command.")


def _check_content(stream, name, size, arch):
    if name in CLIENTS:
        header = _read_exact(stream, min(size, 64))
        if len(header) != 64 or header[:7] != b"\x7fELF\x02\x01\x01":
            raise ValueError(f"{name} is missing a matching 64-bit Linux ELF header.")
        kind, machine, version = struct.unpack_from("<HHI", header, 16)
        if kind not in (2, 3) or machine != ELF_MACHINE[arch] or version != 1:
            raise ValueError(f"{name} is missing a matching 64-bit Linux ELF header.")
    elif name == DESKTOP:
        if size > MAX_DESKTOP_BYTES:
            raise ValueError("The release desktop entry is too large.")
        _check_desktop(_read_exact(stream, size))
    elif name in ICONS:
        dimensions = struct.pack(">II", ICONS[name], ICONS[name])
        prefix = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR" + dimensions
        if size < 33 or _read_exact(stream, len(prefix)) != prefix:
            raise ValueError(f"{name} is missing the expected square PNG header.")
    elif name == NOTICES:
        heading = f"rex-ox third-party notices\nTarget: {arch}-unknown-linux-gnu\n".encode()
        if size <= len(heading) or _read_exact(stream, len(heading)) != heading:
            raise ValueError("The release notices do not match the Linux target.")


def _inspect(stream, root, arch):
    files = {f"{root}/{name}": name for name in FILES}
    directories = {f"{root}/{name}" if name != "." else root for name in DIRECTORIES}
    members = {}
    total = 0
    while (header := _read_exact(stream, BLOCK)) != ZERO_BLOCK:
        member = _member(stream, header)
        name = member.name
        if name in members:
            raise ValueError("The release archive repeats a member.")
        if member.isdir():
            if name not in directories or member.mode != 0o755 or member.size != 0:
                raise ValueError("The release archive contains an unexpected directory or directory mode.")
        else:
            relative = files.get(name)
            if relative is None or member.mode != (0o755 if relative in CLIENTS else 0o644) or member.size <= 0:
                raise ValueError("The release archive contains an unexpected file, mode or size.")
            total += member.size
            if total > MAX_PAYLOAD_BYTES:
                raise ValueError("The unpacked release payload is too large.")
            member.offset_data = stream.tell()
            _check_content(stream, relative, member.size, arch)
            stream.seek(member.offset_data + member.size)
            _read_padding(stream, member.size)
        members[name] = member

    # Check the end marker and drive gzip through its integrity trailer.
    if _read_exact(stream, BLOCK) != ZERO_BLOCK:
        raise ValueError("The release archive has an invalid end marker.")
    tail = stream.read(tarfile.RECORDSIZE)
    if len(tail) == tarfile.RECORDSIZE or len(tail) % BLOCK or any(tail):
        raise ValueError("The release archive has unexpected data after its end marker.")
    if missing := (files.keys() | directories) - members.keys():
        raise ValueError(f"The release archive is missing {min(missing)}.")
    return tuple(members.values())


def _stage(stream, destination, members):
    destination.mkdir(mode=0o700)
    try:
        destination.chmod(0o755)
        staging = destination.parent
        directories = sorted(member.name for member in members if member.isdir())
        for name in directories:
            if name != destination.name:
                directory = staging / name
                directory.mkdir(mode=0o700)
                directory.chmod(0o755)
        stream.seek(0)
        for member in members:
            if member.isdir():
                continue
            stream.seek(member.offset_data)
            with (staging / member.name).open("xb") as output:
                remaining = member.size
                while remaining:
                    data = _read_exact(stream, min(remaining, CHUNK_BYTES))
                    output.write(data)
                    remaining -= len(data)
                os.fchmod(output.fileno(), member.mode)
    except BaseException:
        shutil.rmtree(destination)
        raise


def stage_payload(archive, staging, *, version, arch):
    """Stage a verified, open archive and return the path of its single root.

    The caller must verify the digest and keep the archive and staging directory
    under its exclusive control through this call. Staging must be empty, mode
    0700, and owned by the caller. This function never executes package code.
    """
    if not re.fullmatch(VERSION, version) or arch not in ELF_MACHINE:
        raise ValueError("Choose a numeric release version and a supported Linux architecture.")
    metadata = os.fstat(archive.fileno())
    if not stat.S_ISREG(metadata.st_mode) or not 0 < metadata.st_size <= MAX_ARCHIVE_BYTES:
        raise ValueError("Choose a regular release archive within the compressed size limit.")
    staging = Path(staging)
    metadata = staging.lstat()
    if (not stat.S_ISDIR(metadata.st_mode) or stat.S_IMODE(metadata.st_mode) != 0o700
            or metadata.st_uid != os.geteuid() or any(staging.iterdir())):
        raise ValueError("Choose an empty staging directory owned by you with mode 0700.")
    root = f"rex-ox-{version}-linux-{arch}"
    destination = staging / root
    archive.seek(0)
    try:
        with gzip.GzipFile(fileobj=archive, mode="rb") as stream:
            members = _inspect(stream, root, arch)
            _stage(stream, destination, members)
    except (tarfile.HeaderError, UnicodeError, gzip.BadGzipFile, EOFError, zlib.error) as error:
        raise ValueError("The release archive contains invalid tar, gzip or launcher data.") from error
    return destination


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="numeric X.Y.Z without a leading v")
    parser.add_argument("arch", choices=ELF_MACHINE)
    parser.add_argument("archive", type=Path, help="local tarball with a verified digest")
    parser.add_argument("staging", type=Path, help="private, empty mode 0700 directory")
    args = parser.parse_args()
    try:
        with os.fdopen(os.open(args.archive, os.O_RDONLY | os.O_NONBLOCK), "rb") as archive:
            print(stage_payload(archive, args.staging, version=args.version, arch=args.arch))
    except (OSError, ValueError) as error:
        sys.exit(f"release_payload: {error}")


if __name__ == "__main__":
    main()
