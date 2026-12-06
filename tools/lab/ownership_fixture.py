"""A raw PTY child and its private, numbered sample mailbox. No terminal capture."""

import json
import os
import re
import select
import sys
import termios
import time
import tty
from dataclasses import dataclass
from pathlib import Path

POLL = 0.02
MARKERS = (b"j", b"k")
ORDER_MARKERS = b"jkJK"
ORDER_LIMIT = 32
SLOTS = ("1", "2", "3", "4", "5", "6")


@dataclass(frozen=True)
class Sample:
    columns: int
    rows: int
    a: int
    b: int
    unexpected: int
    background: str | None = None
    order: tuple[int, ...] = ()

    @property
    def grid(self):
        return self.columns, self.rows

    @property
    def counts(self):
        return self.a, self.b, self.unexpected


def publish(path, record):
    pending = path.with_suffix(".next-" + path.suffix[1:])
    pending.write_text(json.dumps(record))
    pending.replace(path)


def read_record(path):
    try:
        with path.open("rb") as stream:
            data = stream.read(513)
    except FileNotFoundError:
        return None
    if len(data) > 512:
        raise ValueError("oversized PTY sample record")
    try:
        return json.loads(data)
    except (ValueError, RecursionError):
        raise ValueError("invalid PTY sample record") from None


def grid_marker(columns, rows, token):
    # The bottom-right-relative suffix checks both dimensions, but cursor
    # movement clamps. Clear the expected bottom row so a shorter mirror
    # cannot join the suffix to a prefix that also clamped to its last row.
    if columns < 20 or rows < 1:
        raise ValueError("grid too small for the paint marker")
    row = max(1, min(3, rows - 1))
    erase = f"\x1b[{rows};1H\x1b[2K" if rows > 1 else ""
    up = f"\x1b[{rows - row}A" if rows > row else ""
    return (f"\x1b[2J\x1b[{row};4HRXBENCH{erase}\x1b[9999;9999H{up}"
            f"\x1b[{columns - 11}D{token:08d}\x1b[H").encode("ascii")


def terminal_background():
    """Ask the program's terminal for its effective default background (OSC 11)."""
    os.write(1, b"\x1b]11;?\x1b\\")
    reply = bytearray()
    deadline = time.monotonic() + 2
    while len(reply) < 64:
        ready, _, _ = select.select([0], [], [], max(0, deadline - time.monotonic()))
        if not ready or not (data := os.read(0, 64)):
            break
        reply.extend(data)
        match = re.fullmatch(rb"\x1b\]11;rgb:([a-fA-F0-9]{4})/([a-fA-F0-9]{4})/([a-fA-F0-9]{4})(?:\x07|\x1b\\)", reply)
        if match:
            return b"".join(channel[:2] for channel in match.groups()).decode("ascii").lower()
    raise ValueError("terminal did not answer the background query")


class Fixture:
    def __init__(self, root, slot, epoch, mode="counts"):
        if slot not in SLOTS:
            raise ValueError("unknown PTY fixture slot")
        self.root = Path(root)
        self.slot = slot
        self.epoch = epoch
        if mode not in ("counts", "ordered"):
            raise ValueError("unknown PTY fixture mode")
        self.mode = mode
        self.request = self.root / f"{slot}.request"
        self.ack = self.root / f"{slot}.ack"
        self.sequence = 0

    def layout(self, home):
        return {"block": {"flavor": "com.superlogical.terminal.shell", "options": {
            "cwd": str(home), "command": [sys.executable, "-I", "-B", str(Path(__file__).resolve()),
                                         str(self.root), self.slot, self.epoch, self.mode],
        }}}

    def read_ack(self, record, sequence, *, background=False):
        if record is None:
            raise ValueError(f"missing PTY acknowledgment for slot {self.slot}")
        ordered = self.mode == "ordered"
        if (not isinstance(record, list) or len(record) != 8 + background + ordered or record[1] != self.slot
                or type(record[2]) is not int or record[2] != sequence):
            raise ValueError(f"wrong PTY acknowledgment for slot {self.slot}")
        if record[0] != self.epoch:
            raise ValueError(f"stale PTY fixture epoch for slot {self.slot}")
        values = record[3:8]
        if any(type(value) is not int or value < 0 for value in values) or not all(values[:2]):
            raise ValueError(f"invalid PTY sample for slot {self.slot}")
        color = record[8] if background else None
        if background and (not isinstance(color, str) or not re.fullmatch("[0-9a-f]{6}", color)):
            raise ValueError("invalid terminal background acknowledgment")
        order = record[8 + background] if ordered else []
        if (not isinstance(order, list) or len(order) > ORDER_LIMIT
                or any(type(index) is not int or not 0 <= index < len(ORDER_MARKERS) for index in order)
                or (ordered and [sum(index % 2 == sender for index in order) for sender in (0, 1)] != values[2:4])):
            raise ValueError("invalid terminal input order acknowledgment")
        return Sample(*values, color, tuple(order))

    @property
    def paint_token(self):
        # The process-specific paint log only recognizes RXBENCH plus eight digits.
        if self.sequence >= 10_000_000:
            raise ValueError("PTY paint sequence exhausted")
        return int(self.slot) * 10_000_000 + self.sequence

    def sample(self, deadline, check_interrupt, *, action=None):
        if action not in (None, "paint", "background", "mouse-on", "mouse-off"):
            raise ValueError("unknown PTY sample action")
        check_interrupt()
        if time.monotonic() >= deadline:
            return self.read_ack(None, self.sequence)
        self.sequence += 1
        self.ack.unlink(missing_ok=True)
        publish(self.request, [self.epoch, self.slot, self.sequence] + ([action] if action else []))
        while time.monotonic() < deadline:
            check_interrupt()
            record = read_record(self.ack)
            if record is not None:
                return self.read_ack(record, self.sequence, background=action == "background")
            time.sleep(POLL)
        return self.read_ack(None, self.sequence)

    def serve(self):
        counts = [0, 0, 0]
        order = []
        ordered = self.mode == "ordered"
        previous = termios.tcgetattr(0)
        blocking = os.get_blocking(0)
        tty.setraw(0, when=termios.TCSANOW)
        try:
            os.set_blocking(0, False)
            while (self.root / "active").exists():
                request = read_record(self.request)
                header = [self.epoch, self.slot, self.sequence + 1]
                paint = request == [*header, "paint"]
                background = request == [*header, "background"]
                mouse_on = request == [*header, "mouse-on"]
                mouse_off = request == [*header, "mouse-off"]
                fresh = request == header or paint or background or mouse_on or mouse_off
                ready, _, _ = select.select([0], [], [], 0 if fresh else POLL)
                if ready:
                    # Do not acknowledge while bytes already queued at the PTY are unread.
                    for _ in range(16):
                        try:
                            data = os.read(0, 4096)
                        except BlockingIOError:
                            break
                        if not data:
                            return
                        if ordered:
                            found = [ORDER_MARKERS.find(bytes([byte])) for byte in data]
                            order.extend(index for index in found if index >= 0)
                            if len(order) > ORDER_LIMIT:
                                return
                            a, b = (sum(index >= 0 and index % 2 == sender for index in found) for sender in (0, 1))
                        else:
                            a, b = (data.count(marker) for marker in MARKERS)
                        counts[0] += a
                        counts[1] += b
                        counts[2] += len(data) - a - b
                    else:
                        return  # This one-byte fixture was flooded; no acknowledgment.
                if fresh:
                    grid = os.get_terminal_size(0)
                    self.sequence += 1
                    if paint:
                        os.write(1, grid_marker(grid.columns, grid.lines, self.paint_token))
                    if mouse_on:
                        os.write(1, b"\x1b[?1003h\x1b[?1006h")
                    if mouse_off:
                        os.write(1, b"\x1b[?1003l\x1b[?1006l")
                    color = [terminal_background()] if background else []
                    publish(self.ack, [*header, grid.columns, grid.lines, *counts, *color, *([order] if ordered else [])])
        finally:
            os.set_blocking(0, blocking)
            termios.tcsetattr(0, termios.TCSANOW, previous)


if __name__ == "__main__":
    Fixture(*sys.argv[1:]).serve()
