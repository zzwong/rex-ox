#!/usr/bin/env python3
"""Render ABI 1 recovery from the same reviewed sources for installer and status."""

from hashlib import sha256
from pathlib import Path
import re
import sys


SCRIPTS = Path(__file__).resolve().parent
MARKER = b"# @EMBED_TRUSTED_FILES@\n"
RECOVERY_MODULES = ("release_manifest", "release_payload", "release_ownership", "release_generations", "release_enrollment")


def module_sources(names):
    return {f"{name}.py": (SCRIPTS / f"{name}.py").read_bytes() for name in names}


def render(template, sources):
    if template.count(MARKER) != 1:
        raise ValueError("The template must contain one trusted-files marker.")
    files = b"trusted_files = {\n" + b"".join(f"    {name!r}: {data!r},\n".encode("ascii")
                                           for name, data in sorted(sources.items())) + b"}\n"
    return template.replace(MARKER, files)


def recovery_bytes():
    return render((SCRIPTS / "recovery-release.in.sh").read_bytes(), module_sources(RECOVERY_MODULES))


def recovery_digests():
    pins = (SCRIPTS / "recovery-pins-v1.txt").read_text(encoding="ascii").splitlines()
    pins = [pin for pin in pins if pin and not pin.startswith("#")]
    if not pins or len(pins) != len(set(pins)) or any(not re.fullmatch(r"[0-9a-f]{64}", pin) for pin in pins):
        raise ValueError("Invalid ABI 1 recovery pin list.")
    return frozenset(pins)


def reviewed_recovery_digests():
    pins = recovery_digests()
    if sha256(recovery_bytes()).hexdigest() not in pins:
        raise ValueError("Review the current recovery rendering and add its digest to recovery-pins-v1.txt.")
    return pins


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: recovery_release.py OUTPUT")
    with Path(sys.argv[1]).open("xb") as output:
        output.write(recovery_bytes())
