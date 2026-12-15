#!/usr/bin/env -S python3 -I
"""Benchmark an instrumented rex-gui against a private Rex lab. See docs/lab.md."""

import argparse
import contextlib
import itertools
import json
import os
import re
import secrets
import shlex
import shutil
import signal
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))

import lab as kit  # noqa: E402
import terminal_keys  # noqa: E402
import terminal_tabs  # noqa: E402
from core import WORKSPACE_TITLES_WITH_LEGACY, Lab, group_running, prepare_private_directory  # noqa: E402
from fonts import warn_default  # noqa: E402
from gnome import WAYLAND_DISPLAY, Gnome  # noqa: E402
from lab import ROLES_IN_STOP_ORDER, api_revision, check, display_env, endpoint, gui_start, server_start  # noqa: E402
from terminal_link import BenchRelay, ControlPing  # noqa: E402
from terminal_metrics import (BenchError, TICKS_PER_SECOND, idle_process_sample,  # noqa: E402
                              read_worker_reports, summary)
from terminal_profile import profile_process  # noqa: E402
from terminal_transitions import request_resize, switch_samples  # noqa: E402
from terminal_workload import (BURST_CASES, CASES, DEFAULT_CASES, HZ, KEY, SCROLL_CASES,  # noqa: E402
                               SCROLL_LINES, SCROLL_LONG_LINES, make_ansi, marker, publish)
from bench_x11 import BenchX11  # noqa: E402
from xtest import xauth_record  # noqa: E402

POLL = 0.005
KEY_CASES = ("key-idle", "key-busy")
SWITCH_CASES = ("tab-switch", "session-switch")


def child_exit(child):
    # This driver is the sole waiter. Keep an exited leader as a zombie until
    # its group is stopped so Linux cannot recycle the numeric PGID.
    if child.returncode is None:
        try:
            return os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        except ChildProcessError:
            pass
    raise BenchError(f"process {child.pid} was already reaped; cannot verify group ownership")


class BenchLab(Lab):
    def __init__(self, name):
        super().__init__(name)
        self.children = {}
        self.interrupted = None

    def env(self, **extra):
        env = super().env()
        for name in tuple(env):
            if name.startswith("REX_") and name != "REX_RUNTIME_DIR":
                del env[name]
        for name in ("VK_DRIVER_FILES", "VK_ADD_DRIVER_FILES"):
            env.pop(name, None)
        env.update({k: str(v) for k, v in extra.items()})
        return env

    def load(self):
        state = super().load()
        state["procs"] = {role: {"pid": child.pid, "argv": child.args} for role, child in self.children.items()}
        return state

    def save(self, state):
        # Standalone lab.py stop/down must never act on a benchmark's journal.
        super().save({**state, "bench_procs": state["procs"], "procs": {}})

    def spawn(self, role, argv, env, log=None, **kw):
        self.check_interrupt()
        if role in self.children:
            raise BenchError(f"{role} already has a recorded child in lab {self.name}")
        with (self.dir / "logs" / (log or f"{role}.log")).open("ab") as out:
            child = subprocess.Popen(argv, env=env, stdin=kw.pop("stdin", subprocess.DEVNULL),
                                     stdout=kw.pop("stdout", out),
                                     stderr=out, start_new_session=True, **kw)
            self.children[role] = child
        self.save(self.load())
        return child

    def check_interrupt(self):
        if self.interrupted:
            raise SystemExit(128 + self.interrupted)

    def interrupt(self, signum, _frame):
        # Defer interruption until after any launch has recorded its PID.
        self.interrupted = signum

    def check_process(self, child, what):
        self.check_interrupt()
        if child is not None and (status := child_exit(child)) is not None:
            code = status.si_status if status.si_code == os.CLD_EXITED else -status.si_status
            raise BenchError(f"process {child.pid} exited ({code}) while waiting for {what}")

    def wait(self, test, timeout, what, child=None):
        deadline = time.monotonic() + timeout
        while True:
            self.check_process(child, what)
            if result := test():
                return result
            if time.monotonic() >= deadline:
                raise BenchError(f"timed out after {timeout:g}s waiting for {what}")
            time.sleep(POLL)

    def rex(self, *args, observe=None):
        self.check_interrupt()
        command = [self.load()["rex"], "-S", endpoint(self, False), "--autostart=false", *args]
        try:
            if observe is None:
                result = subprocess.run(command, env=self.env(), capture_output=True, text=True, timeout=30)
            else:
                result = self.rex_while_observing(command, observe)
        except subprocess.TimeoutExpired as exc:
            raise BenchError(f"Rex command {args[0]} timed out; its outcome is unknown, so it won't be retried") from exc
        self.check_interrupt()
        if result.returncode:
            raise BenchError(f"Rex command {args[0]} failed ({result.returncode}): {result.stderr.strip()}")
        return result.stdout

    def rex_while_observing(self, command, observe):
        deadline = time.monotonic() + 30
        with subprocess.Popen(command, env=self.env(), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as child:
            try:
                while time.monotonic() < deadline:
                    self.check_interrupt()
                    observe()
                    try:
                        stdout, stderr = child.communicate(timeout=min(.025, max(0, deadline - time.monotonic())))
                    except subprocess.TimeoutExpired:
                        continue  # Continue reading the same request; never launch it again.
                    return subprocess.CompletedProcess(command, child.returncode, stdout, stderr)
                raise subprocess.TimeoutExpired(command, 30)
            except BaseException:
                child.kill()
                raise

    def reap(self, role):
        child = self.children.get(role)
        if child is None:
            return

        def exited():
            try:
                return child_exit(child) is not None
            except BenchError:
                del self.children[role]
                raise

        def group_signal(sig):
            exited()  # Do not use the PGID if the leader was reaped elsewhere.
            with contextlib.suppress(ProcessLookupError):
                os.killpg(child.pid, sig)

        def wait_stopped():
            deadline = time.monotonic() + 3
            while not exited() or group_running(child.pid):
                if time.monotonic() >= deadline:
                    return False
                time.sleep(POLL)
            return True

        group_signal(signal.SIGTERM)
        wait_stopped()
        # A /proc walk isn't atomic with forks. Sweep the group before
        # unpinning its PGID, even when the TERM pass found no live members.
        group_signal(signal.SIGKILL)
        if not wait_stopped():
            raise BenchError(f"{role} group {child.pid} did not stop after SIGKILL")
        child.wait()
        del self.children[role]

    stop = reap

    def cleanup(self):
        failed = False
        roles = dict.fromkeys((*ROLES_IN_STOP_ORDER, *self.children))
        for role in roles:
            try:
                self.reap(role)
            except (BenchError, OSError, subprocess.SubprocessError) as exc:
                print(f"cannot stop {role}: {exc}", file=sys.stderr)
                failed = True
        for sock in (self.sock, self.relay_sock):
            try:
                sock.unlink(missing_ok=True)
            except OSError as exc:
                print(f"cannot remove {sock}: {exc}", file=sys.stderr)
                failed = True
        with contextlib.redirect_stdout(sys.stderr):
            return check(self) or int(failed)


def private_lab() -> BenchLab:
    lab = BenchLab(f"rb-{secrets.token_urlsafe(6)}")
    try:
        prepare_private_directory(lab.dir.parent)
    except ValueError as error:
        raise BenchError(f"unsafe benchmark scratch directory {error}") from error
    lab.dir.mkdir(mode=0o700)
    return lab


def guard_socket_paths(lab):
    for path in (lab.sock, lab.relay_sock, lab.run / "bus", lab.run / WAYLAND_DISPLAY):
        if len(os.fsencode(path)) > 107:
            raise BenchError(f"Unix socket path is too long: {path}; use a shorter TMPDIR, e.g. /var/tmp")


def start_x11(lab, size):
    cookie = secrets.token_bytes(16)
    auth = lab.dir / "xauth"
    auth.write_bytes(xauth_record(cookie))
    with (lab.dir / "display").open("w+b") as ready:
        fd = ready.fileno()
        child = lab.spawn("xvfb", ["Xvfb", "-displayfd", str(fd), "-auth", str(auth), "-screen", "0",
                                   f"{size}x24", "-nolisten", "tcp", "-noreset"], lab.env(), pass_fds=(fd,))

        def display_number():
            # Don't seek on the inherited file description Xvfb is writing.
            data = os.pread(fd, 32, 0)
            return data.strip() if data.endswith(b"\n") else None

        number = lab.wait(display_number, 15, "Xvfb's private display", child)
    if not number.isdigit():
        raise BenchError(f"invalid Xvfb display number: {number!r}")
    display = f":{number.decode()}"
    # Leave the server's wildcard file intact for Xvfb resets, and give each
    # app an authorization entry for this display number only.
    (lab.dir / "xclient").write_bytes(xauth_record(cookie, number))
    state = lab.load()
    state["display"] = {"kind": "x11", "name": display, "size": size}
    lab.save(state)
    return BenchX11(lab.env(DISPLAY=display, XAUTHORITY=lab.dir / "xclient"))


def layout(home, panes):
    def split(directions):
        if not directions:
            return {"block": {"flavor": "com.superlogical.terminal.shell", "options": {"cwd": str(home)}}}
        return {"split": {"direction": directions[0], "before": split(directions[1:]),
                          "after": split(directions[1:])}}
    return split({1: (), 2: ("horizontal",), 8: ("horizontal", "vertical", "horizontal")}[panes])


def create_session(lab, label, panes, tabs, *, pane_layout=None):
    response = json.loads(lab.rex("api", "call", "session.create", json.dumps({
        "label": label,
        "initial_windows": [{"window_label": "bench" if tabs == 1 else f"bench-{i + 1}",
                             "layout": pane_layout if pane_layout is not None else layout(lab.home, panes)}
                            for i in range(tabs)],
    })))
    sid, windows = response["session_id"], response["initial_windows"]
    if len(windows) != tabs:
        raise BenchError(f"expected {tabs} windows, got {len(windows)}")
    for window in windows:
        blocks = window["block_ids"]
        if len(blocks) != panes or not all(blocks):
            raise BenchError(f"expected {panes} terminal blocks, got {blocks!r}")
    lab.rex("api", "call", "session.focus_block", json.dumps({"session_id": sid, "block_id": windows[0]["block_ids"][0]}))
    return sid, windows


def session(lab, label, panes):
    sid, windows = create_session(lab, label, panes, 1)
    return sid, windows[0]["block_ids"]


class Events:
    def __init__(self, path):
        self.path = path
        self.offset = 0
        self.partial = b""
        self.frames = []
        self.phases = {}
        self.markers = {}
        self.marker_history = {}
        self.keys = []
        self.workspace_frames = {}
        self.workspace_keys = []
        self.saw_atlas = False

    def read(self):
        with self.path.open("rb") as stream:
            stream.seek(self.offset)
            data = stream.read()
            self.offset = stream.tell()
        *lines, self.partial = (self.partial + data).split(b"\n")
        for line in lines:
            fields = line.split(maxsplit=2)
            if len(fields) < 2 or not fields[0].isdigit():
                raise BenchError(f"malformed benchmark event: {line!r}")
            ts, event = int(fields[0]), fields[1]
            arg = fields[2] if len(fields) == 3 else b""
            if event == b"frame":
                self.frames.append(ts)
                if arg:
                    times = arg.split()
                    if len(times) != 3 or not all(t.isdigit() for t in times):
                        raise BenchError(f"invalid phase times: {line!r}")
                    self.phases[ts] = tuple(int(t) / 1e6 for t in times)
            elif event == b"marker":
                if not re.fullmatch(rb"RXBENCH[0-9]{8}", arg):
                    raise BenchError(f"invalid marker event: {line!r}")
                self.markers[arg] = min(ts, self.markers.get(arg, ts))
                self.marker_history.setdefault(arg, []).append(ts)
            elif event == b"key" and arg == KEY.encode("ascii"):
                self.keys.append(ts)
            elif event == b"workspace-frame":
                self.workspace_frames[ts] = int(arg)
            elif event == b"workspace-key":
                self.workspace_keys.append((ts, int(arg)))
            elif event == b"atlas":
                self.saw_atlas = True
        return self

    def seen(self, tokens):
        self.read()
        return all(marker(token) in self.markers for token in tokens)

    def key_sample(self, token, injected, received, *, pre_handler=False):
        painted = self.markers[marker(token)]
        handlers = [ts for ts in self.keys if injected <= ts <= painted]
        if len(handlers) != 1 or not handlers[0] <= received <= painted:
            raise BenchError("expected one key handler followed by PTY receipt and the matching paint")
        handled = handlers[0]
        # A frame is a chance to show local feedback. Only the marker proves
        # the server reply was painted. Older single-window traces omit IDs.
        window = self.workspace_frames.get(painted)
        if self.workspace_keys and (handled, window) not in self.workspace_keys:
            raise BenchError("key handler and reply paint belong to different windows")
        first = next((ts for ts in self.frames if handled <= ts <= painted
                      and self.workspace_frames.get(ts) == window), None)
        if first is None:
            raise BenchError("missing workspace frame for the key probe")
        extra = {}
        if pre_handler:
            extra["pre_handler_frames"] = sum(injected <= ts < handled and self.workspace_frames.get(ts) == window
                                              for ts in self.frames)
        return {**extra, "inject_to_handler_ms": (handled - injected) / 1e6,
                "inject_to_paint_ms": (painted - injected) / 1e6,
                "handler_to_paint_ms": (painted - handled) / 1e6,
                "handler_to_pty_ms": (received - handled) / 1e6,
                "pty_to_paint_ms": (painted - received) / 1e6,
                "inject_to_frame_ms": (first - injected) / 1e6,
                "frame_to_paint_ms": (painted - first) / 1e6}

    def painted_after(self, tokens, start):
        self.read()
        paints = [min((ts for ts in self.marker_history.get(marker(token), ()) if ts >= start), default=None)
                  for token in tokens]
        return paints if all(ts is not None for ts in paints) else None

    def startup_timing(self, start, paints):
        end = max(paints)
        frames = [t for t in self.frames if start <= t <= end]
        if not frames or frames[-1] != end:
            raise BenchError("startup content needs a corresponding frame")
        timing = {"launch_to_frame_ms": (frames[0] - start) / 1e6,
                  "launch_to_content_ms": (end - start) / 1e6,
                  "frames_through_content": len(frames)}
        # The event reader can already have consumed frames after the marker.
        if all(t in self.phases for t in frames):
            phases = zip(*(self.phases[t] for t in frames))
            timing["through_content_ms"] = {k: sum(v) for k, v in zip(("feed", "refresh", "paint"), phases)}
        return timing

    def frame_stats(self, start, end):
        self.read()
        frames = sorted(t for t in self.frames if start <= t <= end)
        gaps = [(b - a) / 1e6 for a, b in zip(frames, frames[1:])]
        phases = zip(*(self.phases[t] for t in frames if t in self.phases))
        return {"frames": len(frames), "fps": len(frames) * 1e9 / (end - start),
                "frame_gap_ms": summary(gaps) if gaps else None,
                "phase_ms_per_frame": {k: summary(v) for k, v in zip(("feed", "refresh", "paint"), phases)}}


@dataclass
class Usage:
    at: int
    ticks: int
    switches: dict

    @classmethod
    def read(cls, pid):
        start = time.monotonic_ns()
        proc = Path(f"/proc/{pid}")
        stat = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        switches = {}
        for task in (proc / "task").iterdir():
            try:
                for line in (task / "status").read_text().splitlines():
                    if line.startswith("voluntary_ctxt_switches:"):
                        switches[task.name] = int(line.split()[1])
                        break
            except FileNotFoundError:
                pass  # A worker thread may have exited while sampling.
        return cls((start + time.monotonic_ns()) // 2, int(stat[11]) + int(stat[12]), switches)

    def delta(self, end):
        seconds = (end.at - self.at) / 1e9
        shared = self.switches.keys() & end.switches.keys()
        switches = sum(max(0, end.switches[tid] - self.switches[tid]) for tid in shared)
        return {"proc_seconds": seconds, "gui_cpu_pct": (end.ticks - self.ticks) / TICKS_PER_SECOND / seconds * 100,
                "gui_voluntary_switches": switches, "gui_voluntary_switches_per_s": switches / seconds,
                "threads_sampled": len(shared), "threads_at_edges": [len(self.switches), len(end.switches)]}


def idle_process_stats(samples):
    raw = [{"at_s": (at - samples[0][0]) / 1e9, "rss_kib": rss} for at, _, rss in samples]
    for row, (start, before, _), (end, after, _) in zip(raw[1:], samples, samples[1:]):
        row["cpu_pct"] = (after - before) / TICKS_PER_SECOND * 1e11 / (end - start)
    return {"idle_samples": raw, "gui_rss_kib": summary(s["rss_kib"] for s in raw),
            "idle_cpu_pct": summary(s["cpu_pct"] for s in raw[1:])}


def cpu_idle_sample(root=Path("/sys/devices/system/cpu")):
    # Linux updates a state's usage when the idle call returns. POLL never
    # puts the CPU to sleep. These are host counters, not per-task events.
    counts = {}
    for path in root.glob("cpu[0-9]*/cpuidle/state*/usage"):
        try:
            if path.with_name("name").read_text().strip() != "POLL":
                counts[path] = int(path.read_text())
        except (FileNotFoundError, PermissionError):
            continue
    return time.monotonic(), counts


def idle_exits_per_second(first, last):
    start, before = first
    end, after = last
    if before and before.keys() == after.keys() and all(after[k] >= v for k, v in before.items()):
        return sum(after[k] - v for k, v in before.items()) / (end - start)
    return None


def process_environment(pid):
    raw = Path(f"/proc/{pid}/environ").read_bytes()
    return dict(os.fsdecode(entry).split("=", 1) for entry in raw.split(b"\0") if entry)


def require_lavapipe():
    manifest = kit.lab_vulkan_driver()
    if manifest is None:
        raise BenchError("lavapipe manifest not found in /usr/share/vulkan/icd.d; install Mesa's Vulkan software driver")
    return manifest


def bootstrap_gpu_environment(lab, binary):
    manifest = require_lavapipe()
    sid, _ = session(lab, "bench-bootstrap", 1)
    try:
        with contextlib.redirect_stdout(sys.stderr):
            gui_start(lab, str(binary), sid, False, '{"reopen_last_session": false}', False, motion="off",
                      vulkan_driver=manifest, legacy_title=True)
        pid = lab.load()["procs"]["gui"]["pid"]
        child = lab.children["gui"]
        if child.pid != pid:
            raise BenchError("lab recorded the wrong PID for the software GUI")
        lab.check_process(child, "software GUI environment")
        env = process_environment(pid)
        if env.get("VK_ICD_FILENAMES") != str(manifest):
            raise BenchError("the kit's software GUI did not start with the lavapipe ICD")
    finally:
        lab.reap("gui")
    lab.rex("kill", sid)
    return env


def gui_environment(lab, job, gpu, case, gui_base=None):
    if gui_base is None:
        display = display_env(lab)
        if "DISPLAY" in display:
            display["XAUTHORITY"] = lab.dir / "xclient"
        env = lab.env(**display)
    else:
        env = gui_base.copy()
    env.update(XDG_CONFIG_HOME=str(job / "config"), XDG_STATE_HOME=str(job / "state"),
               REX_GUI_MOTION="natural" if case in ("idle", "key-idle", "scroll-held") else "off",
               GSETTINGS_BACKEND="memory",
               REX_GUI_OPEN_LOG=str(job / "open.log"), REX_TERM_BENCH_LOG=str(lab.dir / "logs" / f"{job.name}.events"))
    kit.configure_vulkan_driver(env, None if gpu else require_lavapipe())
    return env


def amdgpu_clients(proc):
    clients = {}
    for entry in (proc / "fdinfo").iterdir():
        try:
            fields = dict(line.split(":", 1) for line in entry.read_text().splitlines() if ":" in line)
            if fields.get("drm-driver", "").strip() != "amdgpu":
                continue
            node = os.readlink(proc / "fd" / entry.name)
        except FileNotFoundError:
            continue  # The app may close an FD while /proc is being sampled.
        client = fields.get("drm-client-id", "").strip()
        gfx = re.fullmatch(r"\s*(\d+) ns\s*", fields.get("drm-engine-gfx", ""))
        if client and gfx and re.fullmatch(r"/dev/dri/renderD\d+", node):
            clients[node, client] = int(gfx[1])
    return clients


def hardware_proof(proc, before):
    # Vulkan's loader can map both RADV and lavapipe while enumerating devices.
    # A mapped ICD or an open render node alone does not prove GPU rendering.
    maps = (proc / "maps").read_text()
    icd = re.search(r"/(libvulkan_radeon|(?:lib)?amdvlk(?:32|64))\.so(?:\.[\d.]+)?(?=\s|$)", maps)
    if not icd:
        return None
    for (node, client), ns in amdgpu_clients(proc).items():
        if (delta := ns - before.get((node, client), 0)) > 0:
            return {"driver": "amdgpu", "render_node": node, "vulkan_icd": icd[0][1:], "gfx_delta_ns": delta}
    return None


def gesture_point(size):
    """A point inside the first pane, clear of the sidebar and toolbar, in
    both the one-pane and 4x2 layouts."""
    width, height = map(int, size.split("x"))
    return round(width * 0.22), round(height * 0.28)


def settled_paint(events, lab, child, since, *, quiet=0.5, limit=3.0):
    """The last paint since `since`, once paints have been quiet for `quiet`
    seconds. A swipe that ends at live can stop painting before its final
    event, so this may return a paint from before that event. The quiet
    window outlasts Off's whole-row gap, which can approach 0.3 s."""
    deadline = time.monotonic_ns() + round(limit * 1e9)
    while True:
        events.read()
        frames = [ts for ts in events.frames if ts >= since]
        now = time.monotonic_ns()
        if frames and now - frames[-1] >= quiet * 1e9:
            return frames[-1]
        if now >= deadline:
            if frames:
                return frames[-1]
            raise BenchError(f"no paint during the swipe within {limit:g}s")
        lab.check_process(child, "swipe paint")
        time.sleep(0.01)


def measure(lab, job, case, panes, end_tokens, key_tokens, events, child, display, point, seconds, timeout, ping=None):
    def sleep_until(end):
        while (remaining := end - time.monotonic_ns()) > 0:
            lab.check_process(child, "sample time")
            time.sleep(min(remaining / 1e9, 0.1))

    latency = []
    idle_before = None
    idle_samples = []
    last_event = None
    proc_start = Usage.read(child.pid)
    start = time.monotonic_ns()
    (job / "start").touch()
    if case == "idle":
        idle_before = cpu_idle_sample()
        end = start + round(seconds * 1e9)
        idle_samples.append(idle_process_sample(child.pid))
        for second in range(1, seconds + 1):
            sleep_until(start + second * 1_000_000_000)
            idle_samples.append(idle_process_sample(child.pid))
        lab.check_process(child, "idle sample")
    elif case in KEY_CASES:
        # Give busy panes time to begin drawing before injecting the first key.
        sleep_until(start + 250_000_000)
        proc_start = Usage.read(child.pid)
        start = time.monotonic_ns()
        for i, token in enumerate(key_tokens):
            rtt = {"relay_rtt_ms": ping.sample()} if ping is not None else {}
            injected = display.tap(KEY)
            lab.wait(lambda: events.seen([token]), 5, f"key {i + 1} paint marker {marker(token).decode()}", child)
            receipt = job / f"received-{token}"
            lab.wait(receipt.is_file, 5, f"key {i + 1} PTY receipt", child)
            latency.append({**events.key_sample(token, injected, json.loads(receipt.read_text())), **rtt})
            if i + 1 < len(key_tokens):
                sleep_until(time.monotonic_ns() + 100_000_000 + (i % 5) * 13_000_000)
        end = time.monotonic_ns()
    elif case in SCROLL_CASES:
        lab.wait(lambda: events.seen(end_tokens), timeout, f"history paint in all {panes} panes", child)
        # The history and its last paint are setup, not the sample. The first
        # motion on a fresh virtual pointer can be dropped, so move twice.
        time.sleep(0.3)
        display.run([f"move:{point[0] - 40},{point[1]}", f"move:{point[0]},{point[1]}"])
        if case == "scroll-held":
            # Four notches, not five: GNOME delivers nine rows per notch, so
            # five would scroll the blinking cursor out of a 40-row pane.
            display.run(["scroll:-4", "swipe:-3"])
            idle_before = cpu_idle_sample()
            proc_start = Usage.read(child.pid)
            start = time.monotonic_ns()
            end = start + round(seconds * 1e9)
            sleep_until(end)
            lab.check_process(child, "scroll-held sample")
        else:
            proc_start = Usage.read(child.pid)
            start = time.monotonic_ns()
            display.run(["swipe:-3x240@8", "swipe:3x240@8"])
            last_event = display.last_swipe_ns
            end = settled_paint(events, lab, child, start)
    else:
        lab.wait(lambda: events.seen(end_tokens), timeout, f"completion paint in all {panes} panes", child)
        end = max(events.markers[marker(token)] for token in end_tokens)

    proc_end = Usage.read(child.pid)
    if end <= start:
        raise BenchError("paint timestamp precedes workload release; check the benchmark clock")
    stats = {"seconds": (end - start) / 1e9, **events.frame_stats(start, end), **proc_start.delta(proc_end)}
    if idle_before is not None:
        stats["host_idle_exits_per_s"] = idle_exits_per_second(idle_before, cpu_idle_sample())
    if idle_samples:
        stats.update(idle_process_stats(idle_samples))
    if last_event is not None:
        # Off can stop painting before the last event; On keeps the tail.
        stats["last_event_to_last_paint_ms"] = (end - last_event) / 1e6 if end >= last_event else None
    (job / "stop").touch()
    if case in ("seq", "ansi", "redraw"):
        stats["pane_complete_ms"] = [(events.markers[marker(token)] - start) / 1e6 for token in end_tokens]
    if latency:
        stats["key_samples"] = latency
        stats["key_latency_ms"] = {name: summary(s[name] for s in latency) for name in latency[0]
                                   if name != "relay_rtt_ms"}
        if ping is not None:
            stats["relay_rtt_ms"] = summary(s["relay_rtt_ms"] for s in latency)
    if case in ("redraw", "key-busy"):
        reports = read_worker_reports(lab, job, "done", panes, child)
        stats["redraws_generated_per_pane"] = [r["generated"] for r in reports]
        stats["producer_seconds_per_pane"] = [r["seconds"] for r in reports]
        if case == "key-busy":
            stats["redraw_grids_per_pane"] = [{k: report[k] for k in ("cols", "rows")} for report in reports]
            stats["redraw_grid_changes_per_pane"] = [r["grid_changes"] for r in reports]
    return stats


def stepped_samples(lab, args, job, case, panes, tokens, child, display, events, relay):
    samples = []
    (job / "start").touch()
    for i in range(args.samples):
        expected = [next(tokens) for _ in range(panes)]
        step = f"step-{i}"
        raw = {}
        if case == "resize":
            full = i % 2 == 1
            publish(job / step, expected)
            start = request_resize(display, child, args, full)
            raw["direction"] = "full" if full else "smaller"
        elif case == "reconnect":
            cut = time.monotonic_ns()
            relay.stop()
            publish(job / step, expected)
            read_worker_reports(lab, job, step, panes, child)
            events.read()
            if any(marker(token) in events.markers for token in expected):
                raise BenchError("disconnected GUI painted a marker written while the relay was down")
            start = time.monotonic_ns()
            relay.start()
            raw["cut_to_restart_ms"] = (start - cut) / 1e6
        else:
            start = time.monotonic_ns()
            publish(job / step, expected)
        paints = lab.wait(lambda: events.painted_after(expected, start), args.timeout, f"{case} paint in all panes", child)
        raw.update(latency_ms=(max(paints) - start) / 1e6, pane_ms=[(ts - start) / 1e6 for ts in paints])
        if case != "reconnect":
            reports = read_worker_reports(lab, job, step, panes, child)
            if case == "resize":
                raw["pane_grids"] = [{k: report[k] for k in ("cols", "rows")} for report in reports]
            else:
                raw["bytes_per_pane"] = [r["bytes"] for r in reports]
                raw.update(events.frame_stats(start, max(paints)))
        samples.append(raw)
        time.sleep(0.15)  # Separate paint windows and let resize settle before reversing it.
    return samples


def make_profile(job, args, *, sidebar=False):
    config = job / "config" / "rex-gui"
    config.mkdir(parents=True)
    (job / "state").mkdir()
    settings = {"onboarded": True, "reopen_last_session": False, "blink_speed": "normal",
                "smooth_scrolling": args.smooth == "on"}
    if sidebar:
        settings["toolbar_layout"] = "left"
    (config / "settings.json").write_text(json.dumps(settings) + "\n")


def start_workers(lab, args, job, sid, blocks, case, ready_tokens, *, end_tokens=None, first_keys=None, seconds=0):
    for i, block in enumerate(blocks):
        worker = [sys.executable, "-I", "-B", str(HERE / "terminal_workload.py"), case, str(job), str(i),
                  str(ready_tokens[i]), str(end_tokens[i] if end_tokens else 0), str(first_keys[i] if first_keys else 0),
                  str(seconds), str(args.seq_lines), str(args.samples), str(args.burst_updates)]
        if args.key_controls:
            worker.append("--key-controls")
        lab.rex("send", "-s", sid, "-b", block, "exec " + shlex.join(worker) + "\r")


def seed_workers(lab, args, job, sid, blocks, ready_tokens):
    job.mkdir(exist_ok=True)
    start_workers(lab, args, job, sid, blocks, "startup", ready_tokens)
    (job / "prepare").touch()
    read_worker_reports(lab, job, "ready", len(blocks), None)


def launch_gui(lab, args, job, binary, sid, case, gui_base, *, via_relay=False, name=None):
    name = name or job.name
    env = gui_environment(lab, job, args.gpu, case, gui_base)
    if args.api_revision is not None:
        env["REX_OX_API_REVISION"] = str(args.api_revision)
    if case in SWITCH_CASES:
        env["REX_GUI_BOUNDS"] = str(lab.dir / "logs" / f"{name}.bounds")
    if case == "large-session":
        startup_cache(env, (lab.dir if args.tab_cache == "shared" else job) / "cache")
    if case == "startup":
        startup_cache(env, job / "cache")
        env["REX_TERM_BENCH_LOG"] = str(lab.dir / "logs" / f"{name}.events")
    path = Path(env["REX_TERM_BENCH_LOG"])
    path.touch(exist_ok=False)
    command = [str(binary), "-S", endpoint(lab, via_relay), sid]
    start = time.monotonic_ns()
    child = lab.spawn("gui", command, env, log=f"{name}.gui.log")
    return child, Events(path), start


def startup_cache(env, path):
    for key in tuple(env):
        if key.startswith(("MESA_SHADER_CACHE", "MESA_GLSL_CACHE", "MESA_DISK_CACHE")):
            del env[key]
    env.update(XDG_CACHE_HOME=str(path), MESA_SHADER_CACHE_DIR=str(path), MESA_SHADER_CACHE_DISABLE="false")


def interleaved(roles, repetition):
    return roles if repetition % 2 else reversed(roles)


def cache_size(path):
    sizes = [p.stat().st_size for p in path.rglob("*") if p.is_file()]
    return {"files": len(sizes), "bytes": sum(sizes)}


def startup_samples(lab, args, job, binary, sid, ready_tokens, gui_base):
    raw = []
    for i in range(args.startup_pairs):
        profile = job / f"{job.name}-p{i + 1}"
        make_profile(profile, args)
        for mode in ("cold", "warm"):
            cache_before = cache_size(profile / "cache")
            child, events, start = launch_gui(lab, args, profile, binary, sid, "startup", gui_base,
                                              name=f"{profile.name}-{mode}")
            try:
                paints = lab.wait(lambda: events.painted_after(ready_tokens, start), args.timeout,
                                  "startup paint of the seeded panes", child)
                row = {"cache": mode, "pair": i + 1, "cache_before": cache_before,
                       **events.startup_timing(start, paints)}
                if args.gpu:
                    row["gpu_proof"] = lab.wait(lambda: hardware_proof(Path(f"/proc/{child.pid}"), {}), 3,
                                                "AMDGPU graphics work on startup", child)
                # Give the driver time to flush asynchronous shader-cache writes.
                time.sleep(0.75)
            finally:
                lab.reap("gui")
            raw.append({**row, "cache_after": cache_size(profile / "cache")})
    return {"samples": raw, **{name: {mode: summary(s[name] for s in raw if s["cache"] == mode)
                                    for mode in ("cold", "warm")}
                               for name in ("launch_to_frame_ms", "launch_to_content_ms")}}


def focus_gui(lab, args, display, child, events):
    lab.wait(lambda: events.read().frames, 25, "first frame (binary needs --features terminal-bench)", child)
    if args.backend == "x11":
        width, height = map(int, args.size.split("x"))
        focus = lambda: display.focus_pid(child.pid, width, height)
    else:
        focus = lambda: display.focus_window(child.pid, title=WORKSPACE_TITLES_WITH_LEGACY, fullscreen=True)
    # Focus queries on GNOME cross D-Bus; don't flood the shell while it maps the window.
    def focused():
        if focus():
            return True
        time.sleep(0.1)
        return False

    lab.wait(focused, 20, "focused full-size workspace window", child)


def tab_trial(lab, args, job, binary, sid, blocks, ready, tokens, display, gui_base, relay):
    count = len(blocks)
    done = [next(tokens) for _ in blocks]
    # The first pane receives the launch probe and two sets of keys. Each
    # remaining pane gets one distinct reply token after its first switch.
    replies = [next(tokens)]
    for _ in range(2 * args.key_samples):
        next(tokens)
    replies.extend(next(tokens) for _ in blocks[1:])
    start_workers(lab, args, job, sid, blocks, "large-session", ready, end_tokens=done,
                  first_keys=replies)
    (job / "prepare").touch()
    read_worker_reports(lab, job, "ready", count, None)
    owners = terminal_tabs.owner_map(lab, sid)
    log = lab.dir / "logs/relay.log"
    offset = log.stat().st_size if log.exists() else 0
    relay.start()
    child, events, launch = launch_gui(lab, args, job, binary, sid, "large-session", gui_base, via_relay=True)
    try:
        focus_gui(lab, args, display, child, events)
        fixture = terminal_tabs.Fixture(job, sid, blocks, owners, ready, done, replies, offset)
        stats = terminal_tabs.measure_tabs(lab, args, fixture, child, display, events, launch)
        if args.gpu:
            stats["gpu_proof"] = lab.wait(lambda: hardware_proof(Path(f"/proc/{child.pid}"), {}), 3,
                                          "AMDGPU graphics work", child)
        return stats
    finally:
        lab.reap("gui")
        relay.stop()


def trial(lab, args, job_id, binary, case, panes, tokens, display, *, gui_base=None, relay=None, rtt=None, tabs=None):
    job = lab.dir / f"b{job_id}"
    label = f"bench-{job_id}"
    sid, windows = create_session(lab, label, panes, tabs or (2 if case == "tab-switch" else 1))
    blocks = [w["block_ids"][0] for w in windows] if tabs else windows[0]["block_ids"]
    ready_tokens = [next(tokens) for _ in blocks]
    result = {"trial": job.name, "case": case, "panes": panes, "binary": str(binary)}
    if case == "startup":
        seed_workers(lab, args, job, sid, blocks, ready_tokens)
        stats = startup_samples(lab, args, job, binary, sid, ready_tokens, gui_base)
        lab.rex("kill", sid)
        return {**result, **stats}

    make_profile(job, args, sidebar=case == "session-switch")
    other_sid, targets = None, None
    if tabs:
        stats = tab_trial(lab, args, job, binary, sid, blocks, ready_tokens, tokens, display, gui_base, relay)
        lab.rex("kill", sid)
        return {**result, **stats}
    if case in SWITCH_CASES:
        if case == "tab-switch":
            other_blocks = windows[1]["block_ids"]
            controls = [(f"pill:{window['window_id']}", None) for window in windows]
        else:
            other_sid, other_windows = create_session(lab, label + "-other", panes, 1)
            other_blocks = other_windows[0]["block_ids"]
            controls = [(f"w:{window['window_id']}", f"s:{target}")
                        for window, target in ((windows[0], sid), (other_windows[0], other_sid))]
        other_tokens = [next(tokens) for _ in other_blocks]
        seed_workers(lab, args, job, sid, blocks, ready_tokens)
        seed_workers(lab, args, job / "other", other_sid or sid, other_blocks, other_tokens)
        targets = list(zip(controls, (ready_tokens, other_tokens)))
    else:
        end_tokens = [next(tokens) for _ in blocks]
        key_tokens = [next(tokens) for _ in range(args.key_samples)] if case in KEY_CASES else []
        first_keys = [key_tokens[0]] * panes if key_tokens else None
        if args.key_controls:
            # Leave the left worker enough unused markers to detect misdirected keys.
            key_tokens = key_tokens[:len(terminal_keys.LEFT)] + [next(tokens) for _ in terminal_keys.RIGHT]
            first_keys = [key_tokens[0], key_tokens[len(terminal_keys.LEFT)]]
        seconds = args.idle_seconds if case in ("idle", "scroll-held") else args.redraw_seconds
        start_workers(lab, args, job, sid, blocks, case, ready_tokens, end_tokens=end_tokens,
                      first_keys=first_keys, seconds=seconds)
    via_relay = rtt is not None or case == "reconnect"
    if via_relay:
        relay.delay(rtt or 0)
    child, events, _ = launch_gui(lab, args, job, binary, sid, case, gui_base, via_relay=via_relay)
    try:
        focus_gui(lab, args, display, child, events)
        time.sleep(0.75)  # Allow the fullscreen geometry to reach the PTYs.
        proc = Path(f"/proc/{child.pid}")
        # Switch fixtures are seeded before launch, so the initial paint can
        # finish before the window is focused. Its GPU context is still new.
        before = amdgpu_clients(proc) if args.gpu and case not in SWITCH_CASES else {}
        grids = {}
        if case not in SWITCH_CASES:
            (job / "prepare").touch()
            grids["pane_grids"] = read_worker_reports(lab, job, "ready", panes, child)
        lab.wait(lambda: events.seen(ready_tokens), 20, f"initial paint markers in all {panes} panes", child)
        time.sleep(0.5)  # Don't put attach, resize, or initial glyph work in the sample.
        proof = {}
        if args.gpu:
            proof["gpu_proof"] = lab.wait(lambda: hardware_proof(proc, before), 3,
                                          "AMDGPU graphics work during initial pane paint and a mapped AMD Vulkan ICD",
                                          child)
        with (profile_process(child.pid, args.out / f"{job.name}.perf" if args.perf else None),
              ControlPing(lab.relay_sock, min(args.api_revision or 25, 25))
              if rtt is not None else contextlib.nullcontext() as ping):
            if args.key_controls:
                stats = terminal_keys.controls(lab, job, child, display, events, key_tokens, args.key_controls, args.size)
            elif case in SWITCH_CASES:
                raw = switch_samples(lab, args, job, child, display, events, targets)
                stats = {"samples": raw, "click_to_paint_ms": summary(s["latency_ms"] for s in raw)}
            elif case in ("resize", "reconnect", *BURST_CASES):
                raw = stepped_samples(lab, args, job, case, panes, tokens, child, display, events, relay)
                stats = {"samples": raw}
                if case == "resize":
                    stats["resize_to_paint_ms"] = {d: summary(s["latency_ms"] for s in raw if s["direction"] == d)
                                                   for d in ("smaller", "full")}
                else:
                    name = "restart_to_paint_ms" if case == "reconnect" else "burst_to_paint_ms"
                    stats[name] = summary(s["latency_ms"] for s in raw)
            else:
                stats = measure(lab, job, case, panes, end_tokens, key_tokens, events, child, display,
                                gesture_point(args.size) if case in SCROLL_CASES else None, seconds, args.timeout, ping)
    finally:
        lab.reap("gui")
    # A failed or unanswered mutation aborts the run. The lab teardown will
    # remove any sessions without attempting that mutation again.
    lab.rex("kill", sid)
    if other_sid is not None:
        lab.rex("kill", other_sid)
    if case in ("idle", "scroll-held") and stats["host_idle_exits_per_s"] is not None:
        # Same compositor and server, no GUI. Don't attribute unrelated
        # workers' idle exits to the blinking cursor on a shared host.
        time.sleep(0.5)
        first = cpu_idle_sample()
        time.sleep(seconds)
        stats["host_idle_exits_per_s_without_gui"] = idle_exits_per_second(first, cpu_idle_sample())
    history = ({"history_lines": SCROLL_LONG_LINES if case == "swipe-long" else SCROLL_LINES}
               if case in SCROLL_CASES else {})
    link = {"target_rtt_ms": rtt, "relay_one_way_ms": rtt // 2} if rtt is not None else {}
    return {**result, **grids, **history, **stats, **proof, **link}


def size_arg(value):
    value = {"standard": "1400x900", "large": "2560x1440"}.get(value, value)
    if not re.fullmatch(r"[1-9][0-9]{0,3}x[1-9][0-9]{0,3}", value):
        raise argparse.ArgumentTypeError("expected standard, large, or WxH")
    return value


def cases_arg(value):
    values = value.split(",")
    if not all(case in CASES for case in values) or len(set(values)) != len(values):
        raise argparse.ArgumentTypeError("choose distinct cases from " + ", ".join(CASES))
    return values


def tabs_arg(value):
    if re.fullmatch(r"[0-9]{1,3}(,[0-9]{1,3})*", value):
        counts = [int(x) for x in value.split(",")]
        if len(set(counts)) == len(counts) and all(1 <= n <= 100 for n in counts):
            return counts
    raise argparse.ArgumentTypeError("expected distinct tab counts from 1 to 100")


def rtts_arg(value):
    if re.fullmatch(r"[0-9]{1,4}(,[0-9]{1,4})*", value):
        values = [int(rtt) for rtt in value.split(",")]
        if len(set(values)) == len(values) and all(rtt <= 1000 and rtt % 2 == 0 for rtt in values):
            return values
    raise argparse.ArgumentTypeError("expected distinct, even RTTs in ms from 0 to 1000 (e.g. 0,40,100,200)")


def positive_int(value):
    number = int(value)
    if number < 1:
        raise argparse.ArgumentTypeError("must be positive")
    return number


def executable(value):
    path = Path(value).expanduser().resolve()
    if not path.is_file() or not os.access(path, os.X_OK):
        raise argparse.ArgumentTypeError(f"not an executable file: {path}")
    return path


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rex", required=True, type=executable, help="Rex executable for the private server")
    parser.add_argument("--bin", required=True, type=executable, help="instrumented rex-gui baseline")
    parser.add_argument("--compare", type=executable, help="instrumented candidate (same lab and display)")
    parser.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    parser.add_argument("--gpu", action="store_true", help="require verified AMD hardware Vulkan instead of lavapipe")
    parser.add_argument("--panes", choices=("1", "8", "both"), default="1")
    parser.add_argument("--size", type=size_arg, default="standard", help="standard (default), large, or WxH")
    parser.add_argument("--only", type=cases_arg, default=None, help="comma-separated cases: " + ", ".join(CASES))
    parser.add_argument("--tabs", type=tabs_arg, help="tab counts for --only large-session (default 1,10,50,64)")
    parser.add_argument("--tab-cache", choices=("fresh", "shared"), help="cache per large-session trial (default fresh)")
    parser.add_argument("--busy-tabs", choices=("all", "last"), help="hidden output for large-session (default all)")
    parser.add_argument("--rapid-switches", action="store_true", help="skip the pause before each large-session switch")
    parser.add_argument("--key-controls", choices=("shell", "mutter"),
                        help="compare idle, motion and focus in two panes (--backend gnome --only key-idle)")
    parser.add_argument("--link-rtt", type=rtts_arg, help="run selected key cases through the relay at these RTTs (ms)")
    parser.add_argument("--api-revision", type=api_revision, help="cap the highest Rex API revision the GUI offers")
    parser.add_argument("--smooth", choices=("on", "off"), default="on",
                        help="Smooth Scrolling setting written to each trial (default on)")
    parser.add_argument("--quick", action="store_true", help="smaller workloads and fewer keys")
    parser.add_argument("--repeat", type=positive_int, default=1, help="repetitions per case and pane count")
    parser.add_argument("--timeout", type=positive_int, default=120, help="seconds to wait for a finite workload's paint")
    parser.add_argument("--out", type=Path, help="new report directory for JSONL and raw logs")
    parser.add_argument("--perf", action="store_true", help="record per-trial GUI CPU samples (requires --out)")
    args = parser.parse_args(argv)
    if args.only is None:
        args.only = (list(KEY_CASES) if args.link_rtt else
                     [case for case in DEFAULT_CASES if args.backend == "gnome" or case not in SCROLL_CASES])
    elif args.backend == "x11" and any(case in SCROLL_CASES for case in args.only):
        parser.error("scroll-held, swipe and swipe-long need --backend gnome; Xvfb has no precise scroll device")
    if "large-session" in args.only:
        if args.only != ["large-session"] or args.panes != "1" or args.perf:
            parser.error("large-session runs alone with one pane per tab and without --perf")
        args.tabs = args.tabs or [1, 10, 50, 64]
        args.busy_tabs = args.busy_tabs or "all"
        args.tab_cache = args.tab_cache or "fresh"
    elif args.tabs or args.busy_tabs or args.rapid_switches or args.tab_cache:
        parser.error("--tabs, --busy-tabs, --rapid-switches and --tab-cache require --only large-session")
    if args.link_rtt and not set(KEY_CASES).intersection(args.only):
        parser.error("--link-rtt needs key-idle or key-busy")
    if args.perf and not args.out:
        parser.error("--perf needs --out for the sample files")
    if args.perf and "startup" in args.only:
        parser.error("--perf cannot attach before the startup paints")
    if args.out:
        args.out = args.out.expanduser().resolve()
    args.seq_lines = 20_000 if args.quick else 2_000_000
    args.ansi_rows = 2_000 if args.quick else 120_000
    args.redraw_seconds = 1.5 if args.quick else 8
    args.idle_seconds = 2 if args.quick else 8
    args.key_samples = 3 if args.quick else 20
    if args.key_controls:
        if args.only != ["key-idle"] or args.backend != "gnome" or args.panes != "1" or args.link_rtt or args.perf:
            parser.error("--key-controls needs --backend gnome --only key-idle without --panes, --link-rtt or --perf")
        args.panes = "2"
        args.key_samples = len(terminal_keys.PROBES)
    args.samples = 4 if args.quick else 10
    args.startup_pairs = 1 if args.quick else 3
    args.burst_updates = 8 if args.quick else 60
    return args


def emit(result, out):
    line = json.dumps(result, allow_nan=False)
    print(line, flush=True)
    if out:
        with (out / "results.jsonl").open("a") as stream:
            stream.write(line + "\n")


def run(lab, args, out):
    guard_socket_paths(lab)
    with contextlib.redirect_stdout(sys.stderr):
        server_start(lab, str(args.rex))
    if args.backend == "x11":
        display = start_x11(lab, args.size)
    else:
        display = Gnome(lab, eval_timeout=10)
        display.start(args.size)
    try:
        gui_base = bootstrap_gpu_environment(lab, args.bin) if args.gpu and args.backend == "gnome" else None
        warn_default(lab.env())
        if "ansi" in args.only:
            make_ansi(lab.dir / "ansi.txt", args.ansi_rows)
        pane_counts = (1, 8) if args.panes == "both" else (int(args.panes),)
        emit({"kind": "run", "rex": str(args.rex), "backend": args.backend, "size": args.size,
              "vulkan": "system-selection" if args.gpu else "lavapipe", "quick": args.quick,
              "seq_lines": args.seq_lines, "ansi_rows": args.ansi_rows, "redraw_hz": HZ,
              "redraw_seconds": args.redraw_seconds, "idle_seconds": args.idle_seconds,
              "key_samples": args.key_samples, "smooth_scrolling": args.smooth == "on",
              "repeat": args.repeat, "pane_counts": pane_counts, "tabs": args.tabs, "key_controls": args.key_controls,
              "cases": args.only, "link_rtts_ms": args.link_rtt, "api_revision_cap": args.api_revision,
              "startup_pairs": args.startup_pairs, "action_samples": args.samples, "burst_updates": args.burst_updates}, out)
        binaries = [("baseline", args.bin)] + ([("candidate", args.compare)] if args.compare else [])
        job_ids = itertools.count(1)
        tokens = iter(range(1, 100_000_000))
        relay = BenchRelay(lab, audit_perf=bool(args.tabs))
        for panes, case, tabs in itertools.product(pane_counts, args.only, args.tabs or [None]):
            rtts = args.link_rtt if args.link_rtt and case in KEY_CASES else [None]
            for rtt, rep in itertools.product(rtts, range(1, args.repeat + 1)):
                order = interleaved(binaries, rep)
                link = "" if rtt is None else f" / {rtt} ms relay RTT"
                if tabs:
                    link = f" / {tabs} tabs"
                for label, binary in order:
                    print(f"{case} / {panes} pane(s){link} / repeat {rep}: {label} {binary}", file=sys.stderr, flush=True)
                    result = trial(lab, args, next(job_ids), binary, case, panes, tokens, display,
                                   gui_base=gui_base, relay=relay, rtt=rtt, tabs=tabs)
                    emit({"kind": "trial", "role": label, "repeat": rep, **result}, out)
    finally:
        if args.backend == "x11":
            display.close()


def main():
    args = parse_args()
    out = args.out and args.out.expanduser().resolve()
    lab = private_lab()
    print(f"private lab: {lab.dir}", file=sys.stderr, flush=True)
    # An inherited ignored SIGCHLD would let Linux reap leaders on exit.
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, lab.interrupt)
    success = False
    report_ready = False
    try:
        if out:
            if out.is_relative_to(lab.dir):
                raise BenchError("--out must be outside the transient lab")
            out.mkdir(parents=True, exist_ok=False)
            report_ready = True
        run(lab, args, out)
        success = True
    finally:
        clean = lab.cleanup() == 0
        try:
            logs = lab.dir / "logs"
            if report_ready and logs.is_dir():
                shutil.copytree(logs, out / "logs")
            elif not success and logs.is_dir():
                for path in sorted(logs.glob("*.log")):
                    with path.open("rb") as stream:
                        stream.seek(max(0, path.stat().st_size - 1024))
                        tail = stream.read().decode(errors="replace").strip()
                    if tail:
                        print(f"{path.name} (tail):\n{tail}", file=sys.stderr)
        finally:
            if clean:
                shutil.rmtree(lab.dir)
            else:
                print(f"lab cleanup incomplete; kept {lab.dir} for inspection", file=sys.stderr)
        if not clean:
            raise BenchError("lab cleanup failed; see diagnostics above")
    lab.check_interrupt()


if __name__ == "__main__":
    try:
        main()
    except (BenchError, OSError, subprocess.SubprocessError, ValueError) as exc:
        sys.exit(f"terminal benchmark: {exc}")
