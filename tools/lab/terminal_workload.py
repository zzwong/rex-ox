"""PTY workload for terminal_bench.py; run one copy inside each lab pane."""

import argparse
import base64
import json
import os
import select
import subprocess
import sys
import time
import tty
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
from kitty_image import apc, pixels

DEFAULT_CASES = ("seq", "ansi", "redraw", "idle", "key-idle", "key-busy",
                 "scroll-held", "swipe", "swipe-long")
BURST_CASES = ("unicode-burst", "styled-burst", "kitty-burst", "sync-burst")
CASES = (*DEFAULT_CASES, "startup", "tab-switch", "session-switch", "large-session", "resize", "reconnect", *BURST_CASES)
SCROLL_CASES = ("scroll-held", "swipe", "swipe-long")
# The scroll cases put the terminal in history without making the benchmark
# wait as long as seq's full output.
SCROLL_LINES = 20_000
SCROLL_LONG_LINES = 200_000
HZ = 60
KEY = "x"
CLEAR = b"\x1b[0m\x1b[2J\x1b[H"


def marker(token: int) -> bytes:
    if not 0 <= token < 100_000_000:
        raise ValueError("marker number must fit eight digits")
    return f"RXBENCH{token:08d}".encode("ascii")


def marker_line(token: int) -> bytes:
    # Keep the marker in one span and on screen until the driver sees it.
    return b"\x1b[0m\x1b[H\x1b[2K" + marker(token) + b"\x1b[2;1H"


def write(data: bytes):
    remaining = memoryview(data)
    while remaining:
        remaining = remaining[os.write(1, remaining):]


def make_ansi(path: Path, rows: int):
    """Generate a fixed mixture before either client is measured."""
    with path.open("wb") as out:
        for i in range(rows):
            out.write((f"\x1b[38;5;{i % 256}m{i:07d}\x1b[0m "
                       f"\x1b[1;3mλ漢字\x1b[0m \x1b[7mstatus\x1b[0m "
                       f"\x1b[48;2;{i % 256};32;80m  \x1b[0m "
                       f"\x1b[4mpath/to/item-{i % 1024}\x1b[0m\n").encode())


def screen(cols: int, rows: int, turn: int, first_row: int) -> bytes:
    # Position each line explicitly and leave the last column alone to avoid
    # autowrap at the bottom. Change both colors and content on every update.
    palette = ("abcdefghij0123456789", "klmnopqrst9876543210", "uvwxyzABCD2468135790", "EFGHIJKLMN1357902468")
    lines = []
    for row in range(first_row, rows + 1):
        chars = palette[(row + turn) % len(palette)]
        body = (chars * ((cols - 1 + len(chars) - 1) // len(chars)))[:cols - 1]
        lines.append(f"\x1b[{row};1H\x1b[38;5;{16 + (row + turn) % 216}m{body}")
    return ("".join(lines) + "\x1b[0m\x1b[2;1H").encode("ascii")


def wait_for(path: Path):
    while not path.exists():
        time.sleep(0.005)


def publish(path: Path, value):
    temp = path.with_suffix(".tmp")
    temp.write_text(json.dumps(value) + "\n")
    temp.replace(path)


def redraw(frames, stop: Path, duration: float | None, on_keys, busy_grid=None):
    start = time.monotonic()
    tick = generated = grid_changes = 0
    while not stop.exists():
        now = time.monotonic()
        if duration is not None and now >= start + duration:
            break
        delay = start + tick / HZ - now
        if delay > 0:
            if on_keys:
                on_keys(delay)
            else:
                time.sleep(delay)
            continue
        # A delayed resize can arrive after the ready paint. Rebuild against
        # the PTY's live grid rather than flooding a small pane with an 80x24 frame.
        if busy_grid is not None and (grid := os.get_terminal_size(1)) != busy_grid:
            busy_grid = grid
            frames = [screen(*grid, turn, 2) for turn in range(4)]
            grid_changes += 1
        # Keep reading keys even if writes leave no gap before the next tick.
        if on_keys:
            on_keys(0)
        # Don't burst to catch up if the PTY slowed down.
        tick = max(tick, int((now - start) * HZ))
        write(frames[generated % len(frames)])
        generated += 1
        tick += 1
    result = {"generated": generated, "seconds": time.monotonic() - start}
    if busy_grid is not None:
        result.update(cols=busy_grid.columns, rows=busy_grid.lines, grid_changes=grid_changes)
    return result


def burst_frames(case, cols, rows):
    if case == "kitty-burst":
        return [b"\x1b[3;2H" + apc("a=T,f=32,s=48,v=48,i=7,q=2,C=1,c=6,r=3",
                                     base64.b64encode(pixels(48, turn))) for turn in range(4)]
    if case == "sync-burst":
        return [screen(cols, rows, turn, 2) for turn in range(4)]
    frames = []
    for turn in range(4):
        lines = []
        for row in range(2, rows + 1):
            if case == "unicode-burst":
                # Budget four cells for each glyph cluster group, including a wide character.
                body = ("λ界e\u0301", "Ω漢a\u0308", "π語o\u0302", "δ字n\u0303")[(row + turn) % 4] * ((cols - 1) // 4)
            else:
                style = "1;3;4" if (row + turn) % 2 else "7"
                body = f"\x1b[{style};38;2;{row % 256};{turn * 64};128m" + str(turn) * (cols - 1) + "\x1b[0m"
            lines.append(f"\x1b[{row};1H{body}")
        frames.append("".join(lines).encode())
    return frames


def burst_payloads(case, cols, rows, count):
    frames = burst_frames(case, cols, rows)
    begin = b"\x1b[?2026h" if case == "sync-burst" else b""
    return [begin + b"".join(frames[(sample + i) % len(frames)] for i in range(count))
            for sample in range(len(frames))]


def stepped_workload(args, grid, payloads):
    for i in range(args.samples):
        step = args.folder / f"step-{i}"
        wait_for(step)
        token = json.loads(step.read_text())[args.pane]
        if args.case == "resize":
            while (new_grid := os.get_terminal_size(1)) == grid:
                time.sleep(0.001)
            grid = new_grid
        payload = payloads[i % len(payloads)] if payloads else b""
        if payload:
            write(payload)
        tail = marker_line(token) + (b"\x1b[?2026l" if args.case == "sync-burst" else b"")
        write(tail)
        publish(args.folder / f"step-{i}-{args.pane}", {"cols": grid.columns, "rows": grid.lines,
                                                        "bytes": len(payload) + len(tail)})


def tab_worker(args):
    """Keep the tab marker on row one and the unique reply to each x on row two."""
    tty.setraw(0)
    write(CLEAR + marker_line(args.ready))
    publish(args.folder / f"ready-{args.pane}", True)
    start, stop, finish = (args.folder / name for name in ("start", "stop", "finish"))
    own_start = args.folder / f"start-{args.pane}"
    sent = keys = 0
    began = None
    stopped = False
    while not finish.exists():
        if not stopped and stop.exists():
            stopped = True
            elapsed = time.monotonic() - began if began is not None else 0
            write(marker_line(args.done))
            publish(args.folder / f"done-{args.pane}", {"bytes": sent, "seconds": elapsed})
        if not stopped and args.pane and (start.exists() or own_start.exists()):
            if began is None:
                began = time.monotonic()
            # Fixed-width changes at 10 Hz, independent of terminal resize.
            payload = b"\x1b[3;1H" + f"{sent:012d}".encode("ascii")
            write(payload)
            sent += len(payload)
        until = time.monotonic() + 0.1
        while select.select([0], [], [], max(0, until - time.monotonic()))[0]:
            data = os.read(0, 1024)
            if not data:
                raise EOFError("PTY closed")
            for _ in range(data.count(KEY.encode())):
                write(b"\x1b[2;1H" + marker(args.first_key + keys))
                keys += 1
    publish(args.folder / f"keys-{args.pane}", {"keys": keys, "grid": list(os.get_terminal_size(1))})


def run(args):
    folder = args.folder
    wait_for(folder / "prepare")
    if args.case == "large-session":
        return tab_worker(args)
    if args.case == "startup":
        # Seed the actual PTY before opening the window. Waiting for a resize
        # or asking the worker to draw after launch would contaminate startup.
        write(CLEAR + b"\x1b[?25l" + marker_line(args.ready))
        publish(folder / f"ready-{args.pane}", True)
        return
    cols, rows = os.get_terminal_size(1)
    if cols < 16 or rows < 2:
        raise RuntimeError(f"terminal too small for bench markers: {cols}x{rows}")
    if args.key_controls or (args.case in ("key-idle", "key-busy") and args.pane == 0):
        tty.setraw(0)
    bursts = burst_payloads(args.case, cols, rows, args.burst_updates) if args.case in BURST_CASES else None
    first_row = 2 if args.case == "key-busy" else 1
    frames = ([screen(cols, rows, turn, first_row) for turn in range(4)]
              if args.case in ("redraw", "key-busy") else [])
    # Don't let a resize in flight cause a stale-width redraw to wrap at
    # the bottom and scroll the reserved marker off the top.
    wrap = b"\x1b[?7l" if args.case == "key-busy" else b""
    # The ready marker itself must survive reflow before the busy run starts.
    # Filling an as-yet unconfirmed grid can push its top row into history.
    initial = b"" if args.case == "key-busy" else screen(cols, rows, 0, 2)
    write(CLEAR + wrap + (b"\x1b[?25h" if args.case in ("idle", "key-idle", *SCROLL_CASES) else b"\x1b[?25l")
          + initial + marker_line(args.ready))
    publish(folder / f"ready-{args.pane}", {"cols": cols, "rows": rows})
    wait_for(folder / "start")

    key_token = args.first_key

    def on_keys(timeout):
        nonlocal key_token
        if select.select([0], [], [], timeout)[0]:
            data = os.read(0, 1024)
            if not data:
                raise EOFError("PTY closed")
            received = time.monotonic_ns()
            for byte in data:
                if byte == ord(KEY):
                    write(marker_line(key_token))
                    # Keep report I/O out of the path to the PTY reply.
                    receipt = [received, time.monotonic_ns()] if args.key_controls else received
                    publish(folder / f"received-{key_token}", receipt)
                    key_token += 1

    if args.case == "seq":
        subprocess.run(["seq", "1", str(args.seq_lines)], check=True)
    elif args.case == "ansi":
        subprocess.run(["cat", str(folder.parent / "ansi.txt")], check=True)
    elif args.case in ("redraw", "key-busy"):
        output = redraw(frames, folder / "stop", args.seconds if args.case == "redraw" else None,
                        on_keys if args.case == "key-busy" and args.pane == 0 else None,
                        os.terminal_size((cols, rows)) if args.case == "key-busy" else None)
        if args.case == "redraw":
            write(marker_line(args.done))
        publish(folder / f"done-{args.pane}", output)
    elif args.case in SCROLL_CASES:
        subprocess.run(["seq", "1", str(SCROLL_LONG_LINES if args.case == "swipe-long" else SCROLL_LINES)],
                       check=True)
        write(b"\x1b[0m\r" + marker(args.done))
        if args.case == "scroll-held":
            # The shell's cursor is on the last row, which scrolling into
            # history hides. Keep it blinking at the top of the live screen.
            write(b"\x1b[1;1H")
    elif args.case == "key-idle" and (args.key_controls or args.pane == 0):
        while True:
            on_keys(None)
    elif args.case in ("resize", "reconnect", *BURST_CASES):
        stepped_workload(args, os.terminal_size((cols, rows)), bursts)

    if args.case in ("seq", "ansi"):
        # The producer terminated; append on a new line without clearing the
        # workload's tail so the final paint still includes its content.
        write(b"\x1b[0m\r" + marker(args.done))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=CASES)
    parser.add_argument("folder", type=Path)
    parser.add_argument("pane", type=int)
    parser.add_argument("ready", type=int)
    parser.add_argument("done", type=int)
    parser.add_argument("first_key", type=int)
    parser.add_argument("seconds", type=float)
    parser.add_argument("seq_lines", type=int)
    parser.add_argument("samples", type=int, nargs="?", default=0)
    parser.add_argument("burst_updates", type=int, nargs="?", default=0)
    parser.add_argument("--key-controls", action="store_true")
    run(parser.parse_args())
    # Keep the pane alive while the GUI paints or attaches to the seeded content.
    while True:
        time.sleep(60)


if __name__ == "__main__":
    main()
