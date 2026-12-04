"""Compare launch, first usable input and client memory in a private Xvfb lab."""

import contextlib
import hashlib
import itertools
import json
import mmap
import os
import pwd
import re
import secrets
import shlex
import shutil
import signal
import subprocess
import sys
import time
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path

from core import is_installed_rex, prepare_private_directory
from fonts import write_config
from lab import API_MAX_REVISION, API_MIN_REVISION, _server_start, api_revision
from perf_checks import (PerfError, committed, elapsed, fresh_grid, input_proof, load, markers_visible, quartiles,
                         require, residency, same_process, scene_with_markers, validate_run)
from perf_link import Link, network_namespace
from perf_process import adopt_orphans, reap_adopted
from perf_wire import rejected_certificate
from smoke import BoundsFile
from terminal_bench import (BenchError, BenchLab, Events, cache_size, create_session, emit, executable, guard_socket_paths,
                            gui_environment, interleaved, make_profile, positive_int, start_x11, startup_cache)
from terminal_profile import profile_process
from terminal_transitions import click_control, find_control, require_distinct_markers
from terminal_workload import marker
from tui import Mirror, Pty, TuiError, dimensions, grid_text

HERE = Path(__file__).resolve().parent
SIZE = (1400, 900)
INPUT = b"x"
NOW = time.monotonic_ns


def add_arguments(parser):
    parser.add_argument("--rex", required=True, type=executable, help="dedicated Rex server executable")
    parser.add_argument("--api-revision", required=True, type=api_revision, help="require this Rex API revision")
    parser.add_argument("--gui", type=executable, help="release rex-gui built with terminal-bench")
    parser.add_argument("--tui", type=executable, help="release rex-tui")
    parser.add_argument("--compare-gui", type=executable, help="second rex-gui (even pairs run it first)")
    parser.add_argument("--compare-tui", type=executable, help="second rex-tui (even pairs run it first)")
    parser.add_argument("--grid-bin", type=executable, help="release lab_grid for rex-tui")
    parser.add_argument("--host", choices=("silent", "legacy", "color", "kitty", "sync"), default="legacy",
                        help="outer terminal responses for rex-tui")
    parser.add_argument("--grid-size", type=dimensions, metavar="COLSxROWS", default="160x50")
    parser.add_argument("--repeat", type=positive_int, default=1, help="repeat each client and pane count")
    parser.add_argument("--panes", type=int, choices=(1, 5, 20), nargs="+", default=[1])
    parser.add_argument("--windows", type=int, choices=(1, 3), default=1,
                        help="native windows in one GUI process; 3 requires --panes 1 --link local")
    parser.add_argument("--cache", choices=("cold", "warm", "both"), default="both",
                        help="warm runs always have a private cold launch first")
    parser.add_argument("--link", choices=("local", "loopback", "tls", "delay"), default="local")
    parser.add_argument("--delay-ms", type=positive_int, default=20, help="one-way delay for --link delay")
    parser.add_argument("--fault", choices=("none", "reconnect"), default="none")
    parser.add_argument("--switch", action="store_true", help="also measure a switch to another session")
    parser.add_argument("--untrusted", action="store_true", help="check that rex-tui rejects the lab's untrusted certificate")
    parser.add_argument("--profile", action="store_true", help="sample steady CPU separately; don't report timings")
    parser.add_argument("--timeout", type=positive_int, default=15, help="seconds to wait for each check")
    parser.add_argument("--out", required=True, type=Path, help="new directory for results.jsonl")


def options(args):
    require(args.gui or args.tui, "Pass --gui or --tui to choose a client.")
    require(not args.tui or args.grid_bin, "Build lab_grid and pass its path with --grid-bin.")
    require((not args.compare_gui or args.gui) and (not args.compare_tui or args.tui),
            "Pass the first client path along with its comparison path.")
    require(len(args.panes) == len(set(args.panes)), "List each pane count only once.")
    if args.windows == 3:
        require(args.gui and not args.tui and args.panes == [1] and args.link == "local"
                and not (args.switch or args.fault != "none" or args.profile or args.untrusted),
                "Three windows require a local, one-pane GUI timing run without switches or faults.")
    require(args.delay_ms <= 500, "Choose a delay from 1 to 500 ms each way.")
    require(API_MIN_REVISION <= args.api_revision <= API_MAX_REVISION,
            f"Choose a supported API revision from {API_MIN_REVISION} to {API_MAX_REVISION}.")
    if args.profile or args.untrusted:
        require(not (args.compare_gui or args.compare_tui or args.switch or args.fault != "none"),
                "Run profiling and certificate rejection separately from comparisons, switches and reconnects.")
    if args.untrusted:
        require(args.tui and not args.gui and args.link == "tls" and not args.profile,
                "Use --tui with --link tls to check certificate rejection.")
        args.cache = "cold"
    args.smooth = "on"


class PerfLab(BenchLab):
    tty_cleanup_failed = False

    def close_tty(self, pty):
        try:
            pty.close()
        except BaseException:
            self.tty_cleanup_failed = True
            raise

    def env(self, **extra):
        env = super().env()
        for key in tuple(env):
            if key.lower().endswith("_proxy") or key in ("SSL_CERT_FILE", "SSL_CERT_DIR", "TOKIO_WORKER_THREADS",
                                                        "RUST_LOG", "RUST_BACKTRACE", "LD_PRELOAD"):
                env.pop(key)
        return {**env, "FLATPAK_USER_DIR": str(self.dir / "flatpak"), "GSETTINGS_BACKEND": "memory",
                "DBUS_SESSION_BUS_ADDRESS": f"unix:path={self.run / 'no-session-bus'}",
                "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={self.run / 'no-system-bus'}", **extra}


def scratch_identity(lab):
    return [(info.st_dev, info.st_ino) for path in (lab.dir.parent, lab.dir.parent / ".locks")
            for info in (path.lstat(),)]


def safe_paths(lab, args, *, scratch=None):
    require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", lab.name), "Choose a name with letters, digits, hyphens or underscores.")
    args.out = args.out.expanduser().resolve()
    require(not args.out.is_relative_to(lab.dir.parent) and not args.out.is_relative_to("/tmp"),
            "Choose a new output directory outside the lab and /tmp.")
    if scratch is None:
        home = Path(pwd.getpwuid(os.getuid()).pw_dir)
        protected = ((home / ".config").resolve(), Path(os.environ.get("XDG_CONFIG_HOME") or home / ".config").resolve())
        require(not any(path.is_relative_to(config) for path in (args.out, lab.dir) for config in protected),
                "Keep the output and lab outside your configuration directory.")
        require(not is_installed_rex(args.rex), "Pass a dedicated Rex build, not the installed server.")
        for name in ("gui", "tui", "compare_gui", "compare_tui", "grid_bin"):
            path = getattr(args, name)
            if path is None:
                continue
            command_name = "lab_grid" if name == "grid_bin" else "rex-" + name.removeprefix("compare_")
            found = shutil.which(command_name)
            installed = (Path("/usr/bin") / command_name, Path("/usr/local/bin") / command_name,
                         home / ".local/bin" / command_name, Path(found) if found else None)
            require(not any(p and p.is_file() and path.samefile(p) for p in installed),
                    "Pass dedicated client and grid builds, not installed executables.")
        prepare_private_directory(lab.dir.parent)
        prepare_private_directory(lab.dir.parent / ".locks")
    else:
        # The host root UID is unmapped here. Keep the real-UID check's result,
        # but reject a changed directory or lock root after the namespace hop.
        require(scratch_identity(lab) == scratch, "The scratch directory changed. Start again with a private directory.")
    require(not (lab.dir.parent / ".locks" / lab.name).is_symlink(), "Choose a fresh lab name.")
    try:
        guard_socket_paths(lab)
    except BenchError:
        raise PerfError("The test socket path is too long. Use a shorter scratch path.") from None
    require(len(os.fsencode(lab.rex_run / "login-server.sock")) <= 107,
            "The test socket path is too long. Use a shorter scratch path.")


def enter_namespace(lab):
    require(shutil.which("unshare") and shutil.which("ip"), "Install unshare and ip to test loopback links.")
    entry = ("import ast, sys; sys.path.insert(0, sys.argv[1]); from lab import parser; from perf import command; "
             "sys.exit(command(parser().parse_args(sys.argv[4:]), outside_net=sys.argv[2], "
             "scratch=ast.literal_eval(sys.argv[3])))")
    os.execvp("unshare", ["unshare", "-Urn", "--", sys.executable, "-I", "-B", "-c", entry, str(HERE),
                          os.readlink("/proc/self/ns/net"), repr(scratch_identity(lab)), *sys.argv[1:]])


@dataclass
class Session:
    sid: str
    window: str
    blocks: list
    prompts: list
    replies: list
    first_pane: Path
    label: str
    used: int = 0

    def next_reply(self):
        self.used += 1
        return self.replies[self.used - 1]

    def receipt(self):
        path = self.first_pane / f"receipt-{self.used}"
        return json.loads(path.read_text()) if path.exists() else None


def balanced_layout(leaves, depth=0):
    if len(leaves) == 1:
        return leaves[0]
    middle = len(leaves) // 2
    return {"split": {"direction": ("horizontal", "vertical")[depth % 2],
                      "before": balanced_layout(leaves[:middle], depth + 1),
                      "after": balanced_layout(leaves[middle:], depth + 1)}}


def seed(lab, job, label, count, tokens):
    leaves, directories = [], []
    prompts = [next(tokens) for _ in range(count)]
    replies = [next(tokens) for _ in range(3)]
    for index, prompt in enumerate(prompts):
        directory = job / f"{label}-{index}"
        directory.mkdir()
        directories.append(directory)
        argv = [sys.executable, "-I", "-B", str(HERE / "perf_pane.py"), str(directory), str(prompt)]
        if not index:
            argv.extend(map(str, replies))
        leaves.append({"block": {"flavor": "com.superlogical.terminal.shell",
                                 "options": {"cwd": str(lab.home), "command": argv}}})
    sid, windows = create_session(lab, label, count, 1, pane_layout=balanced_layout(leaves))
    lab.wait(lambda: all((d / "ready").is_file() for d in directories), 10, "seeded test panes")
    window = windows[0]
    require(len(set(window["block_ids"])) == count, "The server did not start the requested test panes.")
    return Session(sid, window["window_id"], window["block_ids"], prompts, replies, directories[0], label)


class GuiView:
    def __init__(self, lab, display, args, stack, argv, env):
        self.lab, self.display, self.args = lab, display, args
        self.bounds = BoundsFile(Path(env["REX_GUI_BOUNDS"])) if args.switch else None
        self.events = Events(Path(env["REX_TERM_BENCH_LOG"]))
        self.events.path.touch(exist_ok=False)
        display.watch_pixels(SIZE[0], SIZE[1] // 2)
        self.start = NOW()
        self.child = lab.spawn("gui", argv, env)
        self.pid = self.child.pid
        stack.callback(lab.reap, "gui")
        self.presentation = display.reply(timeout=16)
        require(self.presentation, "Nothing appeared on the private display. Check the GUI build.")
        elapsed(self.start, self.presentation)
        require(same_process(self.pid, argv[0]), "The window did not belong to the selected client.")
        lab.wait(lambda: display.focus_pid(self.pid, *SIZE), args.timeout, "a window owned by the selected client", self.child)

    @property
    def stage(self):
        return next((t for t in self.events.frames if t > self.start), None)

    def absent(self, tokens):
        return not any(self.events.seen([t]) for t in tokens)

    def wait(self, tokens, after):
        def painted():
            at = scene_with_markers(self.events, tokens, after)
            require(not self.events.saw_atlas, "Build rex-gui with terminal-bench, not terminal-bench-atlas.")
            return at

        return self.lab.wait(painted, self.args.timeout, "fresh terminal content", self.child)

    def send(self):
        return self.display.tap("x")

    def settle(self, seconds):
        time.sleep(seconds)

    def switch(self, target):
        control = f"w:{target.window}"
        if not find_control(self.bounds, control):
            click_control(self.lab, self.display, self.child, "x11", self.bounds, f"s:{target.sid}")
        return click_control(self.lab, self.display, self.child, "x11", self.bounds, control)


class TuiView:
    def __init__(self, lab, args, stack, argv, env):
        self.args = args
        self.stage = self.presentation = self.observed = None
        self.alt_tail = b""
        mirror = stack.enter_context(contextlib.closing(Mirror(args.grid_bin, env, args.host, *args.grid_size)))
        self.start = NOW()
        self.pty = Pty(argv, env, *args.grid_size, mirror, on_read=self.read,
                       checkpoint=lab.check_interrupt, own_group=True)
        stack.callback(lab.close_tty, self.pty)
        self.pid = self.pty.pid

    def read(self, data, at):
        self.observed = at
        if not self.stage:
            combined = self.alt_tail + data
            if b"\x1b[?1049h" in combined:
                self.stage = at
            self.alt_tail = combined[-7:]

    def until(self, predicate):
        end = time.monotonic() + self.args.timeout
        while time.monotonic() < end:
            if self.pty.pump(0.025, end)[0] and not self.pty.eof:
                grid = self.pty.grid(end, visible_only=True)
                if not committed(grid):
                    continue
                if not self.presentation and self.stage and any(grid_text(grid)):
                    self.presentation = self.observed
                if predicate(grid):
                    return self.observed
            if self.pty.eof:
                break
        raise PerfError("The terminal did not show the expected fresh result in time.")

    def absent(self, tokens):
        end = time.monotonic() + self.args.timeout
        while True:
            grid = self.pty.grid(end, visible_only=True)
            ready = committed(grid)
            if ready and any(markers_visible(grid, [token]) for token in tokens):
                return False
            require(not self.pty.eof and time.monotonic() < end, "The terminal did not reach a quiet grid.")
            if not self.pty.pump(0 if ready else .025, end)[0] and ready:
                return True

    def wait(self, tokens, after):
        return self.until(lambda grid: fresh_grid(grid, tokens, self.observed, after))

    def send(self, data=INPUT):
        self.pty.send(data, time.monotonic() + self.args.timeout)
        return self.pty.last_write_at

    def settle(self, seconds):
        self.pty.settle(seconds, time.monotonic() + self.args.timeout)

    def switch(self, target):
        self.send(b"\x1ds")
        slot = None

        def find_slot(grid):
            nonlocal slot
            for row in grid_text(grid):
                if match := re.search(rf"\b([1-9])\s+{re.escape(target.label)}\b", row):
                    slot = match.group(1)
                    return True
            return False

        self.until(find_slot)
        return self.send(slot.encode())

    def detach(self):
        self.send(b"\x1dd")
        self.pty.expect_exit(0, time.monotonic() + self.args.timeout)


def verified_input(view, session):
    token = session.next_reply()
    require(view.absent([token]), "The test response was visible before input.")
    sent = view.send()
    painted = view.wait([token], sent)
    input_proof(INPUT, token, session.receipt(), sent, painted)
    return painted, token


def reconnect(lab, link, view, session, binary):
    cut = NOW()
    link.relay.stop()
    token = session.next_reply()

    def observe():
        require(view.absent([token]), "The client still reached the test pane while the link was down.")

    def offline():
        observe()
        return session.receipt()

    lab.rex("send", "-s", session.sid, "-b", session.blocks[0], "x", observe=observe)
    lab.wait(offline, 5, "the offline test pane's response")
    offset = link.mark()
    start = NOW()
    link.start()
    restored = view.wait([token], start)
    verified, reply = verified_input(view, session)
    return offset, {"outage_ms": elapsed(cut, start), "restart_to_content_ms": elapsed(start, restored),
                    "restart_to_verified_input_ms": elapsed(start, verified),
                    "reconnect_link": link.prove(offset, session, view.pid, binary, reply)}


def native_windows(display, pid):
    windows = display.window_owners()
    require(all(owner == pid for _, _, owner in windows), "Another process opened a window on the test display.")
    return {wid for wid, _, _ in windows}


def sessions(lab):
    reply = json.loads(lab.rex("api", "call", "session.list", "{}"))
    return {s["session_id"] for s in reply["sessions"]}


def new_session(lab, existing, fixture):
    added = sessions(lab) - existing
    require(len(added) == 1, "New Window did not create exactly one new session.")
    sid, = added
    view = json.loads(lab.rex("api", "call", "session.view", json.dumps({"session_id": sid})))
    view = view.get("view", view)
    windows = view["windows"]
    require(view["session_id"] == sid and len(windows) == 1 and windows[0]["window_id"] == view["active_window_id"],
            "The new session did not show exactly one tab.")
    window = windows[0]
    blocks = [b["block_id"] for layer in window["layers"] for b in layer["blocks"]]
    require(blocks == [window["focused_block_id"]] and (fixture.first_pane / "ready").is_file(),
            "The new session did not show exactly one seeded pane.")
    fixture.sid, fixture.window, fixture.blocks = sid, window["window_id"], blocks
    return fixture


def window_scene(events, window, token, at, *, sent=None):
    require(events.workspace_frames.get(at) == window, "The test response painted in a different window.")
    owners = {events.workspace_frames.get(t) for t in events.marker_history[marker(token)]}
    require(owners == {window}, "Test pane content appeared in another window.")
    if sent is not None:
        keys = [owner for ts, owner in events.workspace_keys if sent <= ts <= at]
        require(keys == [window], "The input went to a different window.")


def prove_windows(view, link, offset, binary, first, folder, tokens):
    lab, display = view.lab, view.display
    known = sessions(lab)
    natives = native_windows(display, view.pid)
    require(first.sid in known and len(natives) == 1, "Expected one initial workspace window.")
    native, = natives
    windows, records = [], []
    session, opened = first, view.start
    for number in range(view.args.windows):
        if number:
            directory = folder / f"extra-{number}"
            directory.mkdir()
            session = Session("", "", [], [next(tokens)], [next(tokens)], directory, "")
            seed_spec = [str(directory), *session.prompts, *session.replies]
            (folder / "next").write_text(json.dumps(seed_spec))
            opened = display.open_window()

            def appeared():
                current = native_windows(display, view.pid)
                require(natives <= current and len(current) <= number + 1, "The native window count changed unexpectedly.")
                return current - natives

            native, = lab.wait(appeared, view.args.timeout, "one new native workspace", view.child)
            natives.add(native)
        require(display.focus_window(native, SIZE), "Could not focus the selected workspace window.")
        content = view.wait(session.prompts, opened)
        workspace = view.events.workspace_frames.get(content)
        require(workspace is not None and workspace not in {r[0] for r in records},
                "A new native window did not paint a distinct workspace.")
        window_scene(view.events, workspace, session.prompts[0], content)
        reply = session.next_reply()
        require(view.absent([reply]), "The test response was visible before input.")
        sent = view.send()
        verified = view.wait([reply], sent)
        input_proof(INPUT, reply, session.receipt(), sent, verified)
        window_scene(view.events, workspace, reply, verified, sent=sent)
        if number:
            session = new_session(lab, known, session)
            known.add(session.sid)
        windows.append(session)
        records.append((workspace, content, reply, verified, opened))

    # Recheck every attachment and marker after the third input, not just when that window had focus.
    proofs = []
    view.events.read()
    for session, (workspace, content, reply, verified, _) in zip(windows, records):
        window_scene(view.events, workspace, session.prompts[0], content)
        window_scene(view.events, workspace, reply, verified)
        proofs.append(link.prove(offset, session, view.pid, binary, reply, distinct=True))
    for connection in ("control_connection", "data_connection"):
        require(len({p[connection] for p in proofs}) == view.args.windows, "Workspaces did not use distinct attachments.")
    require(native_windows(display, view.pid) == natives, "The test windows did not stay open.")
    _, content, _, verified, _ = records[0]
    data = {"windows": len(natives), "window_proofs": proofs, "link_proof": proofs[0]}
    for number, (_, paint, _, end, start) in enumerate(records[1:], 2):
        data[f"window_{number}_to_content_ms"] = elapsed(start, paint)
        data[f"window_{number}_to_verified_input_ms"] = elapsed(start, end)
    return windows, natives, content, verified, data


def run_sample(lab, display, link, args, binary, client, folder, cache, panes, tokens):
    make_profile(folder, args, sidebar=args.switch)
    session = seed(lab, folder, "first", panes, tokens)
    other = seed(lab, folder, "second", panes, tokens) if args.switch else None
    env = gui_environment(lab, folder, False, "startup") if args.gui else lab.env(
        XDG_CONFIG_HOME=str(folder / "config"), XDG_STATE_HOME=str(folder / "state"))
    env.update(REX_OX_API_REVISION=str(args.api_revision), TERM="xterm-256color",
               XDG_DATA_HOME=str(folder / "data"), FONTCONFIG_FILE=str(write_config(folder, cache=cache / "fontconfig")),
               REX_TERM_BENCH_LOG=str(folder / "scenes"))
    if args.switch:
        env["REX_GUI_BOUNDS"] = str(folder / "bounds")
    env.pop("REX_GUI_OPEN_LOG", None)
    startup_cache(env, cache)
    link.environment(env, folder)
    if args.windows > 1:
        # This Computer must use precisely the audited socket too, so New Window
        # can apply the private startup command without a second route to Rex.
        env["REX_SOCKET"] = link.target
        path = folder / "config" / "rex-gui" / "settings.json"
        settings = json.loads(path.read_text())
        settings["startup_command"] = shlex.join([sys.executable, "-I", "-B", str(HERE / "perf_pane.py"),
                                                  "--next", str(folder)])
        path.write_text(json.dumps(settings) + "\n")
    argv = [str(binary), "-S", link.target, session.sid]
    offset = link.mark()
    row = {"load_before": load(), "cache_before": cache_size(cache)}
    windows, natives = [session], None
    with contextlib.ExitStack() as stack:
        if client == "gui":
            view = GuiView(lab, display, args, stack, argv, env)
        else:
            view = TuiView(lab, args, stack, argv, env)
        if args.untrusted:
            view.pty.expect_exit(1, time.monotonic() + args.timeout)
            require(rejected_certificate(link.tail(offset), view.pty.status),
                    "The private TLS listener did not observe certificate rejection.")
            row.update(untrusted_certificate_rejected=True, link_proof={"welcomes": 0, "data_streams": 0})
        else:
            if args.windows > 1:
                windows, natives, content, verified, proof = prove_windows(view, link, offset, binary, session, folder, tokens)
                row.update(proof)
            else:
                content = view.wait(session.prompts, view.start)
                verified, reply = verified_input(view, session)
                row["link_proof"] = link.prove(offset, session, view.pid, binary, reply)
            if args.profile:
                with profile_process(view.pid, args.out / f"{folder.parent.name}-{folder.name}.data", env=env):
                    view.settle(1)
                row["profile_recorded"] = True
            else:
                row.update(launch_to_stage_ms=elapsed(view.start, view.stage),
                           launch_to_presentation_ms=elapsed(view.start, view.presentation),
                           launch_to_content_ms=elapsed(view.start, content),
                           launch_to_verified_input_ms=elapsed(view.start, verified),
                           pane_markers=sum(len(s.prompts) for s in windows), verified_inputs=len(windows))
                # No /proc sampling, cache walks or intentional settling inside the timed interval.
                view.settle(.75)
                if natives is not None:
                    require(native_windows(display, view.pid) == natives, "The test windows did not stay open through settling.")
                row["idle"] = residency(view.pid, binary)
                if isinstance(view, TuiView):
                    row.update(input_bytes=view.pty.bytes_sent, output_bytes=view.pty.bytes_read)
            if args.fault == "reconnect":
                offset, recovery = reconnect(lab, link, view, session, binary)
                row.update(recovery)
            if other:
                require_distinct_markers(session.prompts, other.prompts)
                require(view.absent(other.prompts), "The switch destination was already visible.")
                start = view.switch(other)
                end = view.wait(other.prompts, start)
                verified, reply = verified_input(view, other)
                row.update(switch_to_content_ms=elapsed(start, end), switch_to_verified_input_ms=elapsed(start, verified),
                           switch_pane_markers=len(other.prompts),
                           switch_link=link.prove(offset, other, view.pid, binary, reply))
            if client == "tui":
                view.detach()
    for shown in windows:
        lab.rex("kill", shown.sid)
    if natives is not None:
        lab.wait(lambda: not display.window_owners(), args.timeout, "all native workspaces to close")
    if other:
        lab.rex("kill", other.sid)
    return {**row, "cache_after": cache_size(cache), "load_after": load()}


def file_hash(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def guard_gui(binary, windows):
    with binary.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as elf:
        require(elf[:4] == b"\x7fELF" and all(elf.find(var) >= 0 for var in (b"REX_RUNTIME_DIR", b"REX_TERM_BENCH_LOG")),
                "Use a GUI build with lab-local server discovery and terminal-bench markers.")
        if windows == 3:
            require(elf.find(b"workspace-frame") >= 0, "Build rex-gui with per-window terminal-bench markers.")


def freeze_binaries(directory, args):
    directory.mkdir(mode=0o700)
    copies = {}
    for option in ("rex", "gui", "compare_gui", "tui", "compare_tui", "grid_bin"):
        source = getattr(args, option)
        if source is None:
            continue
        if source not in copies:
            folder = directory / option
            folder.mkdir()
            binary = folder / source.name
            shutil.copyfile(source, binary)
            binary.chmod(0o500)
            copies[source] = binary
        frozen = copies[source]
        if option in ("gui", "compare_gui"):
            guard_gui(frozen, args.windows)
        setattr(args, option, frozen)


def result_summary(samples):
    groups = defaultdict(lambda: defaultdict(list))
    for row in samples:
        group = groups[row["client"], row["panes"], row["cache"], row["role"]]
        for k, v in row.items():
            if k.endswith("_ms"):
                group[k].append(v)
        for k, v in row.get("idle", {}).items():
            group["idle_" + k].append(v)
    return [{"client": c, "panes": p, "cache": m, "role": r,
             "metrics": {k: quartiles(v) for k, v in metrics.items()}}
            for (c, p, m, r), metrics in groups.items()]


def failure_message(lab, args, error):
    if lab.interrupted:
        return "The test was interrupted."
    if isinstance(error, PerfError):
        return str(error)
    if isinstance(error, BenchError) and "outcome is unknown" in str(error):
        return "The server did not confirm the request. The test stopped without sending it again."
    if args.profile:
        return "The profile did not finish. Check that perf can sample this process and try again."
    if isinstance(error, TuiError):
        return "The terminal check did not finish. Check the client and grid builds, then try again."
    return "The check did not finish. Check the test setup and try again."


def run(lab, args, outside_net):
    def variants():
        return {client: [("baseline", path)] + ([("candidate", compare)] if compare else [])
                for client in ("gui", "tui") if (path := getattr(args, client))
                for compare in (getattr(args, f"compare_{client}"),)}

    modes = ("cold",) if args.cache == "cold" else ("cold", "warm")
    expected = Counter((rep, client, panes, role, mode)
                       for rep, (client, variants), panes in itertools.product(range(1, args.repeat + 1), variants().items(), args.panes)
                       for role, _ in variants for mode in modes if args.cache in ("both", mode))
    tokens = itertools.count(secrets.randbelow(50_000_000))
    jobs = itertools.count(1)
    samples, observed = [], Counter()
    phase = "setup"
    clean = False
    with contextlib.ExitStack() as stack:
        try:
            lab.check_interrupt()
            freeze_binaries(lab.dir / "binaries", args)
            clients = variants()
            if outside_net is not None:
                subprocess.run(["ip", "link", "set", "lo", "up"], check=True, timeout=5, env=lab.env())
            with contextlib.redirect_stdout(sys.stderr):
                _server_start(lab, str(args.rex))
            link = Link(lab, args, outside_net)
            display = stack.enter_context(contextlib.closing(start_x11(lab, "x".join(map(str, SIZE))))) if args.gui else None
            hashes = {c: {role: file_hash(path) for role, path in variants} for c, variants in clients.items()}
            emit({"kind": "run", "proof_version": 1, "api_revision": args.api_revision, "server_sha256": file_hash(args.rex),
                  "client_sha256": hashes, "grid_sha256": file_hash(args.grid_bin) if args.tui else None,
                  "link": args.link, "one_way_delay_ms": link.delay, "fault": args.fault, "switch": args.switch,
                  "cache": args.cache, "repeat": args.repeat, "panes": args.panes, "windows": args.windows,
                  "profile": args.profile,
                  "host": args.host if args.tui else None, "grid_size": args.grid_size if args.tui else None,
                  "display": SIZE if args.gui else None, "load_before": load()}, args.out)
            for rep, (client, variants), panes in itertools.product(range(1, args.repeat + 1), clients.items(), args.panes):
                for role, binary in interleaved(variants, rep):
                    phase = f"{client} / {panes} pane(s) / pair {rep} / {role}"
                    job = lab.dir / f"p{next(jobs)}"
                    for mode in modes:
                        lab.check_interrupt()
                        data = run_sample(lab, display, link, args, binary, client, job / mode, job / "cache", panes, tokens)
                        if args.cache in ("both", mode):
                            kind = "profile" if args.profile else "certificate" if args.untrusted else "launch"
                            row = {"kind": kind, "pair": rep, "client": client, "panes": panes, "role": role,
                                   "cache": mode, **data}
                            samples.append(row)
                            observed[rep, client, panes, role, mode] += 1
                            emit(row, args.out)
        except (Exception, SystemExit) as error:
            emit({"kind": "failure", "step": phase, "reason": failure_message(lab, args, error)}, args.out)
            return 1
        finally:
            try:
                try:
                    stack.close()
                finally:
                    with open(os.devnull, "w") as sink, contextlib.redirect_stderr(sink):
                        status = lab.cleanup()
                        descendants_stopped = not lab.children and reap_adopted()
                        clean = status == 0 and descendants_stopped and not lab.tty_cleanup_failed
                if clean:
                    shutil.rmtree(lab.dir)
            finally:
                emit({"kind": "teardown", "clean": clean and not lab.dir.exists(), "samples": len(samples),
                      "expected_samples": sum(expected.values()), "load_after": load()}, args.out)
    validate_run(expected, observed, clean and not lab.dir.exists() and not lab.interrupted)
    if not (args.profile or args.untrusted):
        emit({"kind": "summary", "samples": len(samples), "metrics": result_summary(samples)}, args.out)
    return 0


def command(args, *, outside_net=None, scratch=None):
    os.umask(0o077)
    try:
        options(args)
        lab = PerfLab(args.name)
        safe_paths(lab, args, scratch=scratch)
        if args.link in ("loopback", "tls"):
            if outside_net is None:
                enter_namespace(lab)
            network_namespace(outside_net)
        with lab.try_lock_name() as locked:
            require(locked and not os.path.lexists(lab.dir), "That lab already exists or is in use. Choose a fresh name.")
            args.out.mkdir(mode=0o700, parents=True, exist_ok=False)
            signal.signal(signal.SIGCHLD, signal.SIG_DFL)
            adopt_orphans()
            for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
                signal.signal(sig, lab.interrupt)
            lab.dir.mkdir(mode=0o700)
            return run(lab, args, outside_net)
    except (PerfError, OSError, subprocess.SubprocessError, ValueError) as error:
        message = str(error) if isinstance(error, PerfError) else "Check the output and scratch paths, then try again."
        print(f"Lab perf: {message}", file=sys.stderr)
        return 1
