"""Inert foreground PTY for the multi-host lab. Input is counted, never echoed."""

import hashlib
import json
import os
import secrets
import select
import sys
import tempfile
import termios
import time
import tty
from pathlib import Path

# Python -I leaves the script directory out of sys.path.
if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
from terminal_workload import marker_line, publish, write


def run(directory: Path):
    fd = sys.stdin.fileno()
    tty.setraw(fd, termios.TCSANOW)
    nonce = secrets.token_hex(16)
    sequence = received = 0
    command, receipt = directory / "paint", directory / "receipt"
    received_ns = 0
    digest = hashlib.sha256()
    next_key = None

    def report():
        publish(receipt, {"nonce": nonce, "sequence": sequence, "received": received, "received_ns": received_ns,
                          "digest": digest.hexdigest()})

    report()
    while True:
        if select.select([fd], [], [], 0.05)[0]:
            data = os.read(fd, 4096)
            if not data:
                return
            received_ns = time.monotonic_ns()
            received += len(data)
            digest.update(data)
            if next_key is not None:
                write(marker_line(next_key))
                next_key = None
            report()
        try:
            target, step, token, *options = json.loads(command.read_text())
        except FileNotFoundError:
            continue
        if target == nonce and step > sequence:
            state, on_key = options or (None, False)
            if state in {"working", "blocked", "done"}:
                write(f"\x1b]7501;state={state}\x1b\\".encode("ascii"))
            if on_key:
                next_key = token
            elif token is not None:
                write(marker_line(token))
            sequence = step
            report()


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--new":
        run(Path(tempfile.mkdtemp(dir=sys.argv[2])))
    else:
        run(Path(sys.argv[1]))
