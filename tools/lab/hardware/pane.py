"""Inert raw PTY: display a ruler and report synthetic input via a mailbox."""

import os
import re
import select
import sys
import time
import tty
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from results import save  # noqa: E402

LIMIT = 4096
REPORT = b"\x1b[?1000h\x1b[?1006h"
UNREPORT = b"\x1b[?1000l\x1b[?1006l"
COLORS = {n: re.compile(rb"\x1b\]" + str(n).encode() +
                        rb";rgb:([0-9a-f]{4})/([0-9a-f]{4})/([0-9a-f]{4})(?:\x07|\x1b\\)", re.I)
          for n in (10, 11)}


def color(n):
    os.write(1, f"\x1b]{n};?\x1b\\".encode())
    buf = b""
    deadline = time.monotonic() + 0.8
    while len(buf) < 64 and select.select([0], [], [], max(0, deadline - time.monotonic()))[0]:
        if not (data := os.read(0, 64)):
            break
        buf += data
        if match := COLORS[n].fullmatch(buf):
            return "#" + b"".join(c[:2] for c in match.groups()).decode().lower()
    return None


def draw(size, mode):
    message = f"REX HARDWARE FIXTURE  {size.columns} x {size.lines}  {mode}\r\n"
    message += "0123456789" * min(12, max(1, (size.columns - 1) // 10)) + "\r\n"
    message += "0123456789\r\nClick here to focus. Only enter the synthetic test input.\r\n"
    os.write(1, b"\x1b[2J\x1b[H" + message.encode() + b"\x1b[5;10H")


def serve(root, label):
    tty.setraw(0)
    pending, ack = (root / f"{label}.{suffix}" for suffix in ("request", "ack"))
    serial, buf, count, mode, grid = 0, b"", 0, "idle", None
    while True:
        if select.select([0], [], [], 0.025)[0]:
            if not (chunk := os.read(0, LIMIT)):
                return
            count += len(chunk)
            buf += chunk[:LIMIT - len(buf)]
        size = os.get_terminal_size(0)
        if size != grid:
            grid = size
            draw(size, mode)
        try:
            new_serial, action = pending.read_text().split()
        except FileNotFoundError:
            continue
        if int(new_serial) == serial:
            continue
        serial = int(new_serial)
        if action in ("report", "idle", "input"):
            mode = action
            os.write(1, REPORT if mode == "report" else UNREPORT)
            draw(size, mode)
            buf, count = b"", 0
        extra = {"foreground": color(10), "background": color(11)} if action == "colors" else {}
        save(ack, {"serial": serial, "grid": list(size), "hex": buf.hex(), "count": count, **extra})


if __name__ == "__main__":
    serve(Path(sys.argv[1]), sys.argv[2])
