"""Controlled Rex PTY child. Ground truth comes from tcgetattr and read, not VT output."""

import json
import os
from pathlib import Path
import select
import subprocess
import sys
import termios
import time
import tty

MARKER = "RXA11Y_FIXTURE"
INPUT = b"q\n"


def publish(path, state):
    pending = path.with_suffix(".new")
    pending.write_text(json.dumps(state))
    pending.replace(path)


def draw(data):
    os.write(1, data)


def replace_viewport():
    # An SGR background swatch takes the place of any printable marker in
    # screenshots. It is not used as evidence of viewport provenance.
    draw(b"\x1b[0m\x1b[2J\x1b[H\x1b[44m        \x1b[0m\x1b[?25h")


def child(directory):
    command = directory / "command"
    truth = directory / "truth"
    original = termios.tcgetattr(0)
    ordinary = termios.tcgetattr(0)
    ordinary[3] |= termios.ICANON | termios.ECHO
    hidden = ordinary.copy()
    hidden[3] &= ~termios.ECHO

    def report(sequence, received=False):
        flags = termios.tcgetattr(0)[3]
        publish(truth, {"sequence": sequence, "tick": time.monotonic_ns(), "canonical": bool(flags & termios.ICANON),
                        "echo": bool(flags & termios.ECHO), "received": received})

    try:
        termios.tcsetattr(0, termios.TCSANOW, ordinary)
        replace_viewport()
        sequence = 0
        report(sequence)
        while True:
            if not command.exists():
                time.sleep(0.015)
                continue
            next_sequence, step = json.loads(command.read_text())
            if next_sequence == sequence:
                time.sleep(0.015)
                continue
            sequence = next_sequence
            received = False
            if step == "ordinary":
                draw(b"\x1b[2J\x1b[H" + MARKER.encode() + b"\x1b[?25l")
            elif step == "hide":
                termios.tcsetattr(0, termios.TCSANOW, hidden)
            elif step in ("read", "midline", "paste"):
                expected = {"read": INPUT, "midline": b"v" + INPUT, "paste": b"fixturepaste\n"}[step]
                if select.select([0], [], [], 10)[0]:
                    received = os.read(0, 256) == expected and not select.select([0], [], [], 0.15)[0]
            elif step == "editor":
                # Force a clean editor with no user configuration or persistent history.
                path = directory / "edit"
                result = subprocess.run(["vi", "-Nu", "NONE", "-i", "NONE", "-n", "--", str(path)],
                                        timeout=25)
                received = result.returncode == 0 and path.read_bytes() == b"labedit\n"
            elif step == "hidden-output":
                draw(b"\r\n" + MARKER.encode())
            elif step == "echo":
                termios.tcsetattr(0, termios.TCSANOW, ordinary)
            elif step == "replace":
                replace_viewport()
            elif step == "raw":
                tty.setraw(0, termios.TCSANOW)
            elif step == "alternate":
                draw(b"\x1b[?1049h\x1b[?25l" + MARKER.encode())
            elif step == "primary":
                draw(b"\x1b[?1049l\x1b[?25h")
            else:
                raise ValueError("unknown fixture step")
            report(sequence, received)
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)


if __name__ == "__main__":
    child(Path(sys.argv[1]))
