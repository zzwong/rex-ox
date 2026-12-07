#!/usr/bin/env python3
"""Stage the validated text evidence from a Debian branch rehearsal."""

import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import stat
import sys


ROWS = {(suite, mode) for suite in ("ubuntu", "debian") for mode in ("fresh", "upgrade")}
DIR_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
FILE_FLAGS = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
FILE_LIMIT = 1024 * 1024
FAILURE_FILE_LIMIT = 8 * FILE_LIMIT
FAILURE_TOTAL_LIMIT = 64 * FILE_LIMIT


def read_regular(root_fd, path, limit=FILE_LIMIT):
    with ExitStack() as stack:
        parent = root_fd
        for part in path.parts[:-1]:
            parent = os.open(part, DIR_FLAGS, dir_fd=parent)
            stack.callback(os.close, parent)
        data_fd = os.open(path.name, FILE_FLAGS, dir_fd=parent)
        with os.fdopen(data_fd, "rb") as stream:
            info = os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > limit:
                raise ValueError(f"Expected a bounded regular evidence file: {path}.")
            data = stream.read(limit + 1)
            if len(data) > limit:
                raise ValueError(f"Evidence exceeds the size limit: {path}.")
            return data


def checked(root_fd, digests, source, tail=None):
    path = Path(source)
    data = read_regular(root_fd, path)
    if hashlib.sha256(data).hexdigest() != digests.get(source):
        raise ValueError(f"Evidence does not match the qualification record: {source}.")
    data.decode("utf-8")
    if not tail:
        return data
    lines = data.splitlines(keepends=True)
    while lines and not lines[-1].strip():
        lines.pop()
    return b"".join(lines[-tail:])


def row_files(mode):
    for name in ("inputs.sha256", "dpkg-config.txt", "remove-paths.txt", "base-packages.txt",
                 "app-packages.txt", "smoke-packages.txt"):
        yield name, name, None
    labels = ("new", "prompt", "old") if mode == "upgrade" else ("new", "prompt")
    for label in labels:
        for kind in ("paths", "owners", "payload-sha256", "verify"):
            name = f"{label}-{kind}.txt"
            yield name, name, None
    if mode == "fresh":
        for name in ("gui-closure.tsv", "gui-mapped-libraries.tsv"):
            yield name, name, None
    yield "prompts/clients.txt", "clients.txt", None
    for client in ("gui", "tui"):
        yield f"prompts/{client}-capture.txt", f"{client}-prompt-excerpt.txt", 3


def stage(evidence, output):
    # Guest-writable trees may contain names and links outside the record.
    # Open only this fixed selection and verify the bytes before staging them.
    with ExitStack() as stack:
        root_fd = os.open(evidence, DIR_FLAGS)
        stack.callback(os.close, root_fd)
        record_path = Path("qualification.json")
        record_bytes = read_regular(root_fd, record_path, limit=32 * 1024)
        record = json.loads(record_bytes)
        rows = record["rows"]
        if (record["schema"] != 1 or record["purpose"] != "debian-package-qualification" or len(rows) != len(ROWS)
                or {(row["suite"], row["mode"]) for row in rows} != ROWS
                or any(row["status"] != "pass" for row in rows) or record["regression"]["status"] != "pass"):
            raise ValueError("Expected all four Debian qualification rows and the regression to pass.")
        files = {record_path: record_bytes}
        for row in rows:
            scope = f'{row["suite"]}-{row["mode"]}'
            shas = row["evidence_sha256"]
            for source, dest, tail in row_files(row["mode"]):
                files[Path(scope, dest)] = checked(root_fd, shas, f"{scope}/{source}", tail)
            files[Path(scope, "cleanup-excerpt.txt")] = checked(root_fd, shas, f"{scope}.log", 1)
        files[Path("regression-excerpt.txt")] = checked(root_fd, record["regression"]["evidence_sha256"],
                                                        "ubuntu-regression.log", 1)
    output.mkdir(mode=0o700)
    for relative, data in files.items():
        destination = output / relative
        destination.parent.mkdir(exist_ok=True)
        with destination.open("xb") as stream:
            stream.write(data)


def stage_failure(evidence, output):
    # A failed row may leave partial files. Keep diagnostic bytes without
    # giving the artifact uploader links back into the runner's filesystem.
    if output.resolve().is_relative_to(evidence.resolve(strict=True)):
        raise ValueError("Choose an artifact directory outside the evidence directory.")
    root_fd = os.open(evidence, DIR_FLAGS)
    try:
        output.mkdir(mode=0o700)
        remaining = FAILURE_TOTAL_LIMIT
        for folder, dirs, files, parent_fd in os.fwalk(dir_fd=root_fd, follow_symlinks=False):
            dirs[:] = sorted(name for name in dirs if not name.startswith("."))
            for name in sorted(files):
                if name.startswith("."):
                    continue
                try:
                    data = read_regular(parent_fd, Path(name), limit=min(FAILURE_FILE_LIMIT, remaining))
                except (OSError, ValueError):
                    print(f"Skipped unreadable, non-regular, or oversized evidence: {str(Path(folder, name))!r}.", file=sys.stderr)
                    continue
                remaining -= len(data)
                dest = output / folder / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                with dest.open("xb") as stream:
                    stream.write(data)
    finally:
        os.close(root_fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--failed", action="store_true", help="stage diagnostic files from a failed rehearsal")
    parser.add_argument("evidence", type=Path, help="rehearsal evidence directory")
    parser.add_argument("output", type=Path, help="new artifact staging directory")
    args = parser.parse_args()
    try:
        (stage_failure if args.failed else stage)(args.evidence, args.output)
    except (OSError, KeyError, TypeError, ValueError) as error:
        sys.exit(f"stage-deb-rehearsal-evidence: {error}")


if __name__ == "__main__":
    main()
