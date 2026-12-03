#!/usr/bin/env python3
"""Compare physical GUI taps with Rex's own kitty press/release pairs."""

import argparse
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import time
import tty


def read_keys(capture: Path, kitty: bool) -> None:
    tty.setraw(0)
    if kitty:
        os.write(1, b"\x1b[>11u")
    os.write(1, b"\r\nRaw terminal input (hex)\r\n")
    with capture.open("ab", buffering=0) as log:
        while chunk := os.read(0, 512):
            log.write(chunk)
            os.write(1, (chunk.hex(" ") + "\r\n").encode())


def wait_for(read, ready, timeout: float = 2):
    deadline = time.monotonic() + timeout
    while True:
        result = read()
        if ready(result) or time.monotonic() >= deadline:
            return result
        time.sleep(0.05)


def check(binary: Path, rex: Path, backend: str, revision: int) -> None:
    script = Path(__file__).resolve()
    name = f"keyboard-events-{os.getpid()}"

    def lab(*args: str, capture: bool = False) -> str:
        return subprocess.run(
            [sys.executable, "-I", "-B", str(script.with_name("lab.py")), name, *args],
            text=True, check=True, stdout=subprocess.PIPE if capture else None,
        ).stdout

    directory = Path(lab("path", capture=True).strip())
    if (directory / "lab.json").exists():
        raise SystemExit(f"refusing to reuse {directory}")
    try:
        lab("server", "start", "--rex", str(rex))
        lab(backend, "start")
        lab("session", "term")
        log = directory / "input"
        reader = shlex.join([sys.executable, "-I", str(script), "--reader", str(log), "--kitty"])
        lab("rex", "send", "-s", "term", reader + "\r")
        if not wait_for(log.exists, bool, 5):
            raise SystemExit("raw reader did not start")
        lab("gui", "start", "--bin", str(binary), "--session", "term", "--api-revision", str(revision))

        cases = (
            ("a", b"\x1b[97u\x1b[97;1:3u"),
            ("F5", b"\x1b[15~\x1b[15;1:3~"),
            ("Tab", b"\x1b[9u\x1b[9;1:3u"),
        )
        for key, expected in cases:
            log.write_bytes(b"")
            lab("input", f"keydown:{key}", "sleep:0.1", f"keyup:{key}", "sleep:0.1")
            got = wait_for(log.read_bytes, lambda data: len(data) >= len(expected))
            log.write_bytes(b"")
            lab("rex", "send-key", "-s", "term", key.lower())
            control = wait_for(log.read_bytes, lambda data: len(data) >= len(expected))
            print(f"{key}: GUI {got.hex(' ')}; CLI {control.hex(' ')}")
            if got != expected or control != expected:
                raise SystemExit(f"{key}: physical tap and send-key must both send a press and a release")
    finally:
        lab("down")
        shutil.rmtree(directory)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path)
    parser.add_argument("--rex", type=Path)
    parser.add_argument("--backend", choices=["x11", "gnome"], default="x11")
    parser.add_argument("--api-revision", type=int, default=24)
    parser.add_argument("--reader", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--kitty", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.reader is not None:
        read_keys(args.reader, args.kitty)
    elif args.bin is not None and args.rex is not None:
        check(args.bin, args.rex, args.backend, args.api_revision)
    else:
        parser.error("--bin and --rex are required")
