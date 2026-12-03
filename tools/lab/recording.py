"""Foreground recording of the lab's Xvfb display."""

import argparse
import math
import signal
import subprocess
import tempfile
import time
from collections.abc import Callable
from contextlib import closing
from pathlib import Path

from core import Lab
from ffmpeg_time_base import input_time_base
from xtest import X11

STARTUP_TIMEOUT = 10
CANCEL_POLL = 0.05
STOP_TIMEOUT = 3


def output_name(value: str) -> str:
    stem = value.removesuffix(".mp4")
    if stem in ("", ".", "..") or "/" in stem or "\\" in stem or not stem.isprintable():
        raise argparse.ArgumentTypeError("OUT must be a plain filename stem (optionally ending in .mp4)")
    return f"{stem}.mp4"


def positive_seconds(value: str) -> float:
    seconds = float(value)
    if not math.isfinite(seconds) or seconds <= 0:
        raise argparse.ArgumentTypeError("seconds must be positive and finite")
    return seconds


def positive_fps(value: str) -> int:
    fps = int(value)
    if fps <= 0:
        raise argparse.ArgumentTypeError("fps must be a positive integer")
    return fps


def record(lab: Lab, filename: str, seconds: float, fps: int, crop: tuple[int, int, int, int] | None,
           tokens: list[str], *, probe_timeout: float | None = None) -> Path:
    display = lab.load().get("display")
    if display and display["kind"] == "wayland":
        raise SystemExit("record does not support Wayland; use a lab with `x11 start`")
    if not display or display["kind"] != "x11" or not lab.running("xvfb"):
        raise SystemExit(f"no running Xvfb display in lab {lab.name}; run `x11 start` first")
    dw, dh = map(int, display["size"].split("x"))
    w, h, x, y = crop if crop is not None else (dw, dh, 0, 0)
    if x + w > dw or y + h > dh:
        raise SystemExit(f"recording crop must fit inside the {dw}x{dh} Xvfb display")
    if w % 2 or h % 2:
        raise SystemExit("recording width and height must be even for yuv420p; use --crop to select an even size")

    recordings = lab.dir / "recordings"
    if recordings.is_symlink():
        raise SystemExit(f"recordings directory must not be a symlink: {recordings}")
    recordings.mkdir(exist_ok=True)
    out = recordings / filename
    if out.exists() or out.is_symlink():
        raise SystemExit(f"recording already exists: {out}")
    logs = lab.dir / "logs"
    name = display["name"]
    with tempfile.NamedTemporaryFile(dir=logs, prefix="record-", suffix=".progress", delete=False) as progress_file:
        progress = Path(progress_file.name)
    try:
        # Encode each frame at the same quality, so inter-frame compression
        # doesn't make a still region appear to change.
        try:
            time_base = input_time_base(timeout=probe_timeout)
        except FileNotFoundError:
            raise SystemExit("record needs ffmpeg on PATH") from None
        argv = ["ffmpeg", "-hide_banner", "-loglevel", "warning", "-nostdin", "-nostats", "-n",
                "-progress", str(progress), "-stats_period", "0.05", "-abort_on", "empty_output",
                "-f", "x11grab", "-framerate", str(fps), "-video_size", f"{w}x{h}", "-draw_mouse", "0",
                "-i", f"{name}+{x},{y}", "-t", f"{seconds:.6f}", "-c:v", "libx264", "-preset", "ultrafast",
                "-tune", "zerolatency", "-g", "1", "-qp", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart",
                "-fps_mode", "passthrough", "-enc_time_base", time_base, str(out)]
        capture(lab, argv, display, tokens, seconds, progress)
    finally:
        progress.unlink(missing_ok=True)
    return out


def stop_recording(lab: Lab):
    with lab.state_lock():
        state = lab.load()
        recorder = state["procs"].get("record")
        if recorder is None:
            return
        # The driver reads this flag without the lock and removes its progress
        # file once input is released and FFmpeg has been reaped.
        recorder["stopping"] = True
        lab.save(state)
        progress = Path(recorder["progress"])
        deadline = time.monotonic() + STOP_TIMEOUT
        while progress.exists():
            if time.monotonic() >= deadline:
                lab.stop("record")
                return
            time.sleep(CANCEL_POLL)
        lab.forget("record", recorder["pid"])


def check_cancelled(lab: Lab, pid: int):
    recorder = lab.load()["procs"].get("record", {})
    if recorder.get("pid") == pid and recorder.get("stopping"):
        raise SystemExit("recording stopped by lab teardown")


def wait_for_frame(proc: subprocess.Popen, progress: Path, deadline: float, log: Path, check: Callable[[], None]):
    while True:
        check()
        status = proc.poll()
        if status is not None:
            if status:
                raise SystemExit(f"ffmpeg capture failed (status {status}); see {log}")
            raise SystemExit("recording ended before input could be sent; use a longer --seconds")
        if any(line.startswith("frame=") and line[6:].strip().isdigit() and int(line[6:]) > 0
               for line in progress.read_text().splitlines()):
            return
        if time.monotonic() >= deadline:
            raise SystemExit(f"timed out waiting for ffmpeg's first encoded frame; see {log}")
        time.sleep(0.02)


def finish(lab: Lab, proc: subprocess.Popen, progress: Path):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=STOP_TIMEOUT)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    progress.unlink(missing_ok=True)
    lab.forget("record", proc.pid)


def wait_for_exit(proc: subprocess.Popen, deadline: float, log: Path, check: Callable[[], None],
                  pause: float | None = None):
    until = deadline if pause is None else min(deadline, time.monotonic() + pause)
    while True:
        check()
        try:
            return proc.wait(timeout=max(0, min(CANCEL_POLL, until - time.monotonic())))
        except subprocess.TimeoutExpired:
            now = time.monotonic()
            if now >= deadline:
                raise SystemExit(f"timed out waiting for ffmpeg capture to finish; see {log}") from None
            if now >= until:
                return None


def play_input(x11: X11, proc: subprocess.Popen, tokens: list[str], deadline: float, log: Path,
               check: Callable[[], None]):
    def pause(seconds: float):
        if not math.isfinite(seconds) or seconds < 0:
            raise ValueError("sleep must be finite and nonnegative")
        status = wait_for_exit(proc, deadline, log, check, seconds)
        if status is None:
            return
        if status:
            raise SystemExit(f"ffmpeg capture failed (status {status}); see {log}")
        raise SystemExit("recording ended before input finished; use a longer --seconds")

    try:
        x11.run(tokens, pause=pause)
    except (OSError, ValueError) as error:
        raise SystemExit(f"record input failed: {error}") from None


def capture(lab: Lab, argv: list[str], display: dict, tokens: list[str], seconds: float, progress: Path):
    log = lab.dir / "logs" / "record.log"
    env = lab.env(XAUTHORITY=lab.xauthority)
    proc = None
    interrupted = None

    def interrupt(signum, _frame):
        nonlocal interrupted
        interrupted = signum

    def check():
        if interrupted is not None:
            raise SystemExit(128 + interrupted)
        check_cancelled(lab, proc.pid)

    # Unwind at checkpoints, not between a synthetic press and tracking it.
    handlers = {sig: signal.signal(sig, interrupt) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        with lab.state_lock():
            if lab.load().get("display") != display or not lab.running("xvfb"):
                raise SystemExit("the lab's Xvfb display stopped or changed before recording started")
            deadline = time.monotonic() + STARTUP_TIMEOUT
            try:
                proc = lab.spawn("record", argv, env, state_fields={"progress": str(progress)})
            except FileNotFoundError as error:
                if error.filename == argv[0]:
                    raise SystemExit("record needs ffmpeg on PATH") from None
                raise
        if tokens:
            wait_for_frame(proc, progress, deadline, log, check)
            with closing(X11(display["name"], authority=lab.xauthority)) as x11:
                try:
                    play_input(x11, proc, tokens, deadline + seconds, log, check)
                    status = wait_for_exit(proc, deadline + seconds, log, check)
                finally:
                    x11.release_held()
        else:
            status = wait_for_exit(proc, deadline + seconds, log, check)
        if status:
            raise SystemExit(f"ffmpeg capture failed (status {status}); see {log}")
    finally:
        try:
            if proc is not None:
                finish(lab, proc, progress)
        finally:
            for sig, handler in handlers.items():
                signal.signal(sig, handler)
    if interrupted is not None:
        raise SystemExit(128 + interrupted)
