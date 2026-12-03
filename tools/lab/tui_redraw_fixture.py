"""Synthetic pane contents for the rex-tui redraw benchmark."""

import os
import select
import sys
import time
import tty
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
from terminal_workload import CLEAR, screen, write

BURST_UPDATES = 24
BURST_HZ = 30
CURSOR = b"\x1b[5 q\x1b[2;2H"


def marker(pane, key):
    return f"Pane {pane + 1:02d} / {key}"


def ready(pane, size):
    rows = [f"\x1b[{y};1H" + (f"line {y:02d} · " + "0123456789" * size.columns)[:size.columns - 1]
            for y in range(2, size.lines + 1)]
    write(CLEAR + b"\x1b[?7l" + "".join(rows).encode() + update(pane, "-", b""))


def update(pane, key, body):
    # Only the last character of the marker changes during an isolated echo.
    return body + b"\x1b[0m\x1b[H" + marker(pane, key).encode() + CURSOR


def change(case, pane, key, size):
    if case == "redraw":
        start = time.monotonic()
        for turn in range(BURST_UPDATES):
            time.sleep(max(0, start + turn / BURST_HZ - time.monotonic()))
            write(screen(*size, turn, 2) + CURSOR)
    body = {
        "scroll": f"\x1b[2;{size.lines}r\x1b[{size.lines};1H\r\nscroll {key}\x1b[r",
        "wide": f"\x1b[3;7H{'漢é' if ord(key) % 2 else 'abc'}",
        "style": f"\x1b[3;7H\x1b[{'1;38;5;33' if ord(key) % 2 else '4;48;2;64;32;96'}mSTYLE",
    }.get(case, "")
    write(update(pane, key, body.encode()))


def run(case, folder, pane, panes):
    tty.setraw(0)
    while not (folder / "start").exists():
        time.sleep(0.01)
    size = os.get_terminal_size(1)
    ready(pane, size)
    previous = "-"
    resize_count = 0
    signal = folder / "step"
    while True:
        if select.select([0], [], [], 0.01)[0]:
            char = os.read(0, 1)
            if not char:
                return
            if pane == 0 and b"a" <= char <= b"z":
                if panes > 1:
                    draft = signal.with_suffix(".new")
                    draft.write_bytes(char)
                    draft.replace(signal)
                change(case, pane, char.decode(), size)
        if pane != 0 and signal.exists():
            key = signal.read_text()
            if key != previous:
                previous = key
                change(case, pane, key, size)
        if case == "resize" and (new_size := os.get_terminal_size(1)) != size:
            size = new_size
            resize_count += 1
            ready(pane, size)
            write(update(pane, chr(ord("a") + resize_count - 1), b""))


if __name__ == "__main__":
    case, folder, pane, panes = sys.argv[1:]
    run(case, Path(folder), int(pane), int(panes))
