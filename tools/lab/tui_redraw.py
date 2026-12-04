#!/usr/bin/env -S python3 -I
"""Measure rex-tui's output through the private PTY reader. See docs/lab.md."""

import argparse
import contextlib
import hashlib
import itertools
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import sys
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from core import is_installed_rex  # noqa: E402
from lab import API_MAX_REVISION, API_MIN_REVISION, api_revision_env, endpoint, server_start  # noqa: E402
from terminal_bench import (BenchError, guard_socket_paths, private_lab, session, summary)  # noqa: E402
from terminal_link import BenchRelay, ControlPing  # noqa: E402
from tui import Mirror, Pty, TuiError, grid_text, host_modes, write_private  # noqa: E402
from tui_redraw_fixture import BURST_HZ, BURST_UPDATES, marker  # noqa: E402

CASES = ("cell", "scroll", "wide", "style", "resize", "redraw")
TIMEOUT = 20
SIZE = (120, 40)
SMALL = (100, 32)
TICKS = os.sysconf("SC_CLK_TCK")

# The fixture keeps its cursor visible. A complete frame restores it and,
# when synchronized, closes the hold. Both sequences can span PTY reads.
FRAME_MODE = re.compile(rb"\x1b\[\?(25|2026)([hl])")


class Trace:
    def __init__(self):
        self.raw = bytearray()
        self.frames = []
        self.offset = 0
        self.sync = False
        self.drawing = False
        self.cursor_restored = False

    def read(self, data, when):
        self.raw.extend(data)
        if len(self.raw) > 16 * 1024 * 1024:
            raise TuiError("too much output for one synthetic trial")
        for match in FRAME_MODE.finditer(self.raw, self.offset):
            mode, action = match.groups()
            if mode == b"2026" and action == b"h":
                self.sync = True
                self.cursor_restored = False
            elif mode == b"25" and action == b"l":
                self.drawing = True
                self.cursor_restored = False
            elif mode == b"25" and self.drawing:
                self.cursor_restored = True
                if not self.sync:
                    self.complete(match.end(), when)
            elif mode == b"2026" and self.sync:
                if self.drawing and self.cursor_restored:
                    self.complete(match.end(), when)
                self.sync = False
            self.offset = match.end()
        # Keep enough bytes to recognize a sequence split across two reads.
        self.offset = max(self.offset, len(self.raw) - 7)

    def complete(self, offset, when):
        self.frames.append({"end_byte": offset, "read_ns": when, "sync": self.sync})
        self.drawing = self.cursor_restored = False


def cpu_ticks(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def wait_frame(pty, trace, panes, key, after, deadline):
    def visible(end):
        if not trace.frames or trace.frames[-1]["read_ns"] < after:
            return False
        grid = pty.grid(end)
        if grid["cursor"] != [1, 1] or "sync" in grid["modes"]:
            return False
        lines = grid_text(grid)
        return all(any(marker(pane, key) in line for line in lines) for pane in range(panes))

    pty.wait(visible, deadline)
    grid = pty.grid(deadline)
    # Session labels in the status row differ between trials.
    screen = [grid["cells"][:-1], grid["cursor"], grid["cursor_style"], grid["cursor_blinking"]]
    return hashlib.sha256(json.dumps(screen, ensure_ascii=False).encode()).hexdigest()


def start_workers(lab, folder, sid, blocks, case):
    for pane, block in enumerate(blocks):
        command = [sys.executable, "-I", "-B", str(HERE / "tui_redraw_fixture.py"), case, str(folder),
                   str(pane), str(len(blocks))]
        lab.rex("send", "-s", sid, "-b", block, "exec " + shlex.join(command) + "\r")
    (folder / "start").touch()


def measure(lab, args, pty, trace, case, folder, sid, blocks):
    def deadline():
        return time.monotonic() + TIMEOUT

    # Let Rex see the host size before the workload seeds each pane.
    pty.wait(lambda end: pty.grid(end)["cursor"] is not None and bool(trace.frames), deadline())
    start_workers(lab, folder, sid, blocks, case)
    wait_frame(pty, trace, args.panes, "-", 0, deadline())
    pty.rate = args.rate
    idle_at = time.monotonic()
    before, idle_byte, idle_frame = cpu_ticks(pty.pid), len(trace.raw), len(trace.frames)
    pty.settle(2, deadline())
    idle_seconds = time.monotonic() - idle_at
    idle = {"seconds": idle_seconds, "bytes": len(trace.raw) - idle_byte, "frames": len(trace.frames) - idle_frame,
            "cpu_pct": 100 * (cpu_ticks(pty.pid) - before) / TICKS / idle_seconds}
    samples = []
    for sample in range(args.samples if case != "redraw" else 1):
        lab.check_interrupt()
        due = deadline()
        key = chr(ord("a") + sample)
        first, start_byte = len(trace.frames), len(trace.raw)
        start = time.monotonic_ns()
        if case == "resize":
            pty.resize(*(SIZE if sample % 2 else SMALL), due)
        else:
            pty.send(key.encode(), due)
        grid = wait_frame(pty, trace, args.panes, key, start, due)
        frames = trace.frames[first:]
        finish = frames[-1]["read_ns"]
        samples.append({"start_ns": start, "frame_completion_ms": (finish - start) / 1e6,
                        "bytes": frames[-1]["end_byte"] - start_byte, "start_byte": start_byte,
                        "frames": frames, "grid": grid})
    pty.rate = 0
    pty.send(b"\x1dd", deadline())
    pty.expect_exit(0, deadline())
    return idle, samples


def trial(lab, args, executable, job, case, out):
    folder = lab.dir / f"job-{job}"
    folder.mkdir()
    sid, blocks = session(lab, f"tui-bench-{job}", args.panes)
    argv = [str(executable), "-S", endpoint(lab, args.rtt is not None), sid]
    env = lab.env(TERM="xterm-256color", **api_revision_env(args.api_revision))
    trace = Trace()
    with contextlib.ExitStack() as stack:
        mirror = stack.enter_context(contextlib.closing(Mirror(args.grid_bin, env, args.host, *SIZE)))
        initial = host_modes(mirror.call(b"grid", time.monotonic() + TIMEOUT))
        pty = stack.enter_context(contextlib.closing(Pty(argv, env, *SIZE, mirror, on_read=trace.read)))
        idle, samples = measure(lab, args, pty, trace, case, folder, sid, blocks)
        final = host_modes(pty.grid(time.monotonic() + TIMEOUT))
    restored = pty.before == pty.after and initial == final
    if not restored:
        raise TuiError("the PTY or host modes did not return to their initial state")
    if out:
        write_private(out / f"job-{job}.raw", trace.raw)
    result = {"samples": samples, "idle": idle, "bytes": sum(s["bytes"] for s in samples),
              "frames": sum(len(s["frames"]) for s in samples),
              "synchronized_frames": sum(f["sync"] for s in samples for f in s["frames"]),
              "frame_completion_ms": summary(s["frame_completion_ms"] for s in samples),
              "restored": restored}
    if case == "redraw":
        result["frames_per_s"] = result["frames"] / (samples[0]["frame_completion_ms"] / 1000)
    return result


def run(lab, args, out):
    def emit(row):
        line = json.dumps(row)
        print(line, flush=True)
        if out:
            with (out / "results.jsonl").open("a") as stream:
                stream.write(line + "\n")

    guard_socket_paths(lab)
    with contextlib.redirect_stdout(sys.stderr):
        server_start(lab, str(args.rex))
    rtt = None
    if args.rtt is not None:
        BenchRelay(lab).delay(args.rtt)
        with ControlPing(lab.relay_sock, args.api_revision) as ping:
            rtt = [ping.sample() for _ in range(5)]
    emit({"kind": "run", "rex_build": args.rex.parent.name, "api_revision_cap": args.api_revision,
          "target_rtt_ms": args.rtt, "relay_rtt_ms": rtt, "read_bytes_per_s": args.rate, "host": args.host,
          "panes": args.panes, "size": SIZE, "resize_size": SMALL, "redraw_updates_per_pane": BURST_UPDATES,
          "redraw_target_hz": BURST_HZ})
    binaries = [("baseline", args.bin)] + ([("candidate", args.compare)] if args.compare else [])
    jobs = itertools.count(1)
    for case, pair in itertools.product(args.only, range(1, args.repeat + 1)):
        previous = None
        for role, executable in binaries if pair % 2 else reversed(binaries):
            lab.check_interrupt()
            job = next(jobs)
            print(f"{case} / repeat {pair} / {role}", file=sys.stderr, flush=True)
            result = trial(lab, args, executable, job, case, out)
            grids = [s["grid"] for s in result["samples"]]
            if previous is not None and grids != previous:
                raise TuiError(f"pane grids or cursor differ for {case}, repeat {pair}")
            previous = grids
            emit({"kind": "trial", "case": case, "repeat": pair, "role": role, "job": job, **result})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("rex", "bin", "grid-bin", "compare", "out"):
        parser.add_argument("--" + name, type=lambda p: Path(p).expanduser().resolve(),
                            required=name in ("rex", "bin", "grid-bin"))
    parser.add_argument("--api-revision", type=int,
                        choices=range(API_MIN_REVISION, API_MAX_REVISION + 1), required=True)
    parser.add_argument("--panes", type=int, choices=(1, 8), default=1)
    parser.add_argument("--host", choices=("legacy", "sync"), default="legacy")
    parser.add_argument("--rate", type=int, default=0, help="outer PTY read rate in bytes/s, 0 for unlimited")
    parser.add_argument("--rtt", type=int, help="added Rex relay RTT in ms, even values from 0–1000")
    parser.add_argument("--only", type=lambda s: s.split(","), default=list(CASES))
    parser.add_argument("--samples", type=int, default=12)
    parser.add_argument("--repeat", type=int, default=1)
    args = parser.parse_args()
    if not set(args.only) <= set(CASES):
        parser.error("use a comma-separated list of " + ", ".join(CASES))
    if args.rate < 0 or args.repeat < 1 or not 1 <= args.samples <= 26:
        parser.error("use a non-negative read rate, 1–26 samples and at least one repeat")
    if args.rtt is not None and args.rtt not in range(0, 1001, 2):
        parser.error("--rtt must be even and between 0 and 1000 ms")
    if args.panes != 1 and "resize" in args.only:
        parser.error("measure resize with a single pane")
    for binary in filter(None, (args.rex, args.bin, args.grid_bin, args.compare)):
        if not binary.is_file() or not os.access(binary, os.X_OK) or is_installed_rex(binary):
            parser.error("use executable lab fixtures, never an installed Rex server")
    if args.out:
        args.out.mkdir(mode=0o700, parents=True)
    lab = private_lab()
    print(f"private lab: {lab.dir}", file=sys.stderr, flush=True)
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    try:
        run(lab, args, args.out)
    finally:
        if lab.cleanup():
            raise BenchError(f"cleanup incomplete, inspect {lab.dir}")
        shutil.rmtree(lab.dir)
    lab.check_interrupt()


if __name__ == "__main__":
    try:
        main()
    except (BenchError, TuiError, OSError, ValueError) as error:
        sys.exit(str(error))
