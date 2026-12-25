#!/usr/bin/env -S python3 -I
"""Runs Rex clients against an isolated server, headless. See docs/lab.md.

usage: tools/lab/lab.py NAME COMMAND ...

  server start --rex PATH [--restore]  start a Rex server on the lab's own socket
               [--extra-listen ENDPOINT] [--net-plugin NAME=PATH] [--allow-anonymous]
               [--device-policy FILE]
                                  with network plugins or a device policy, in a loopback-only network
  server stop
  rex [--relay] ARGS...           run the Rex CLI against the lab's server
  session LABEL [-- COMMAND...]   make a session, in the lab's HOME
  relay start [--audit-resume] | stop  a relay in front of the server, at relay.sock
  relay stall [--only KIND]       stall the connections open now (KIND: all, control, data)
  relay delay MS [--only KIND]    hold every chunk back MS milliseconds
  relay rate KIB [--only KIND]    carry at most KIB KiB a second each way; 0 for no limit
  relay hold METHOD MS [--nth N]  the reply to the Nth METHOD request waits MS while later ones pass
  relay drop-reply METHOD        forward the next METHOD request, then drop its reply and cut its connection
  relay clear                    no delay, rate or pending gates; stalled connections stay stalled
  x11 start [--display :N] [--size WxH] | x11 stop
  gnome start [--size WxH] [--extension DIR] | gnome stop
  gnome extension enable|disable UUID
  gui start --bin PATH [--session S | --bare] [--relay] [--settings JSON]
                        [--motion {natural,snappy,off}] [--bounds] [--api-revision N] | gui stop
  smoke --bin PATH --rex PATH [--backend {x11,gnome}] [--keep DIR] [--api-revision N]
                                  click through rex-gui, a PASS or FAIL per step
  lost-reply --bin PATH --rex PATH [--backend {x11,gnome}] [--api-revision N]
                                  check rex-gui recovery after a lost create reply
  multi-host --bin PATH --local-rex PATH --remote-rex PATH --expect-revisions A,B --out DIR
                                  check one window on two lab servers
  perf --rex PATH [--gui PATH] [--tui PATH] --out DIR
                                  measure launch and memory on a private server
  perf-verdict --primary ENDPOINT --keep-threshold PERCENT REPORT ...
                                  check the launch and residency gate across pins
  record OUT --seconds N [--fps F] [--crop WxH+X+Y] [--input TOKEN...]
  input TOKEN...                  keys and pointer input; see xtest.py
  shot [NAME]                     screenshot of the whole display
  windows | activate ID           list windows on the lab display, focus one
  tui --bin PATH [--session S] [--relay] [--out NAME] [--api-revision N]
       [--grid-bin PATH] (TOKEN... | --script FILE)
  down                            stop everything the lab started, then check
  check                           list processes still running in the lab
  path                            print the lab's directory
"""

import argparse
import errno
import json
import os
import re
import secrets
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from contextlib import closing, contextmanager
from pathlib import Path

# The modules beside this script would otherwise leave __pycache__ in the
# checkout; -I ignores PYTHONDONTWRITEBYTECODE.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import (  # noqa: E402
    IDENTIFIED_HELPERS, WORKSPACE_TITLE, WORKSPACE_TITLES_WITH_LEGACY, Lab, kill_group, matches_process,
    stop_helper_group, time_left, wait_for,
)
from fonts import warn_default  # noqa: E402
from frame_changes import parse_crop  # noqa: E402
from recording import output_name, positive_fps, positive_seconds, record, stop_recording  # noqa: E402

ROLES_IN_STOP_ORDER = (
    "save-watch", "clipboard", "tui", "gui", "gui-A", "gui-B", "alerts", "registry", "accessibility",
    "relay", "relay-A", "relay-B", "gnome-shell", "dbus", "xvfb", "server",
)


NETWORK_PLUGIN_NAME = re.compile(r"[a-z0-9](?:[a-z0-9-]*[a-z0-9])?")


def net_plugin(value: str) -> tuple[str, str]:
    name, _, path = value.partition("=")
    if not NETWORK_PLUGIN_NAME.fullmatch(name) or not path:
        raise argparse.ArgumentTypeError("expected NAME=PATH, NAME in lowercase letters, digits and inner dashes")
    return name, path


def network_sandbox(lab: Lab, rex: str, policy: bool = False) -> list:
    """A loopback-only network for the server and the plugins it starts."""
    # Rex refuses a plugin below a directory another account owns, so / must be the caller's, not unmapped root.
    user = ["--unshare-user"]
    etc = ["--ro-bind", "/etc", "/etc"]
    if policy:
        # Rex trusts a device policy only if root owns it, so the caller is root inside.
        user += ["--uid", "0", "--gid", "0"]
        etc = ["--overlay-src", "/etc", "--tmp-overlay", "/etc", "--ro-bind", str(lab.dir / DEVICE_POLICY_DIR), "/etc/rex"]
    return ["bwrap", *user, "--unshare-net", "--unshare-ipc",
            "--ro-bind", "/usr", "/usr", "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/lib", "/lib",
            "--symlink", "usr/bin", "/bin", "--symlink", "usr/sbin", "/sbin", *etc,
            "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp",
            "--bind", str(lab.dir), str(lab.dir), "--ro-bind", str(Path(rex).parent), str(Path(rex).parent), "--"]


# The sandbox shows this lab directory as /etc/rex, so writing its policy file changes the server's policy.
DEVICE_POLICY_DIR = "device-policy"
DEVICE_POLICY_FILE = "device-policy.jsonc"


def require_overlay_sandbox(sandbox: list):
    """Fail fast where bwrap can't overlay /etc, which would otherwise show only as a socket timeout."""
    result = subprocess.run([*sandbox, "true"], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
    if result.returncode:
        reason = result.stderr.strip() or f"exit {result.returncode}"
        raise SystemExit("--device-policy needs bwrap 0.10 or newer, not setuid, and overlayfs in unprivileged "
                         f"user namespaces: {reason}")


def tcp_endpoint(endpoint: str) -> bool:
    scheme, separator, _ = endpoint.partition("://")
    return not separator or scheme == "http"


def install_device_policy(lab: Lab, policy):
    if policy is None:
        return
    if not Path(policy).is_file():
        raise SystemExit(f"no device policy at {policy}")
    directory = lab.dir / DEVICE_POLICY_DIR
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / DEVICE_POLICY_FILE
    shutil.copyfile(policy, target)
    target.chmod(0o644)


def install_net_plugins(lab: Lab, plugins):
    if not plugins:
        return
    directory = lab.dir / "config" / "rex" / "net"
    directory.mkdir(parents=True, exist_ok=True)
    for name, path in plugins:
        if not Path(path).is_file():
            raise SystemExit(f"no network plugin at {path}")
        target = directory / f"rex-net-{name}"
        shutil.copyfile(path, target)
        target.chmod(0o755)


def server_start(lab: Lab, rex: str, *, restore: bool = False, extra_listen=(), net_plugins=(),
                 allow_anonymous: bool = False, device_policy=None):
    with lab.require_unreserved():
        _server_start(lab, rex, restore=restore, extra_listen=extra_listen, net_plugins=net_plugins,
                      allow_anonymous=allow_anonymous, device_policy=device_policy)


def _server_start(lab: Lab, rex: str, *, restore: bool = False, extra_listen=(), net_plugins=(),
                  allow_anonymous: bool = False, device_policy=None):
    """Start the server while the caller holds the lab name lock."""
    rex = str(Path(rex).resolve())
    if not Path(rex).is_file():
        raise SystemExit(f"no Rex binary at {rex}")
    if allow_anonymous and not (extra_listen and all(map(tcp_endpoint, extra_listen))):
        raise SystemExit("--allow-anonymous needs --extra-listen with only TCP endpoints, which stay inside the sandbox")
    sandboxed = bool(extra_listen or net_plugins or device_policy is not None)
    if sandboxed and not shutil.which("bwrap"):
        raise SystemExit("network plugins and device policies need bwrap, which runs the server in a loopback-only network")
    lab.make()
    with lab.state_lock():
        # Don't unlink the socket of a server another start just registered.
        if lab.running("server"):
            raise SystemExit(f"server is already running in lab {lab.name}")
        config = lab.dir / "init.lua"
        if not config.exists():
            config.write_text("-- the lab's own config; the account's init.lua is never read\n")
        lab.sock.unlink(missing_ok=True)
        # Leftover helpers would otherwise run outside bwrap on the next start.
        shutil.rmtree(lab.dir / "config" / "rex" / "net", ignore_errors=True)
        shutil.rmtree(lab.dir / DEVICE_POLICY_DIR, ignore_errors=True)
        install_net_plugins(lab, net_plugins)
        install_device_policy(lab, device_policy)
        argv = [rex, "server", "run", "--listen", f"unix://{lab.sock}", "--state-dir", str(lab.dir / "server-state"),
                f"--restore={'true' if restore else 'false'}", "--config", str(config)]
        argv += [arg for endpoint in extra_listen for arg in ("--extra-listen", endpoint)]
        argv += ["--allow-anonymous"] if allow_anonymous else []
        sandbox = network_sandbox(lab, rex, policy=device_policy is not None)
        if device_policy is not None:
            require_overlay_sandbox(sandbox)
        lab.spawn("server", sandbox + argv if sandboxed else argv, lab.env())
        with lab.edit_state() as state:
            state["rex"] = rex
        wait_for(lab.sock, 20, "the server's socket")
    print(f"server up at unix://{lab.sock}")


def endpoint(lab: Lab, relay: bool) -> str:
    sock = lab.relay_sock if relay else lab.sock
    if not sock.exists():
        raise SystemExit(f"nothing is listening at {sock}")
    return f"unix://{sock}"


def rex_command(lab: Lab, args: list, relay: bool = False) -> list:
    rex = lab.load().get("rex")
    if not rex:
        raise SystemExit(f"no server in lab {lab.name}; run `server start` first")
    return [rex, "-S", endpoint(lab, relay), "--autostart=false", *args]


def rex_cli(lab: Lab, args: list, relay: bool = False) -> int:
    return subprocess.run(rex_command(lab, args, relay), env=lab.env()).returncode


def relay_settings(lab: Lab, **change):
    path = lab.dir / "relay.json"
    current = (json.loads(path.read_text()) if path.exists()
               else {"stall": 0, "delay_ms": 0, "rate_kib": 0, "only": "all", "hold": None, "drop_reply": None})
    current.update(change)
    path.write_text(json.dumps(current) + "\n")
    public = {**current, "drop_reply": current.get("drop_reply") is not None}
    print(f"relay {public}")


def relay_start(lab: Lab, *, audit_resume: bool, hold=None, tcp_port=None, audit_perf=False, tls_dir=None):
    ready = lab.relay_sock if tcp_port is None else lab.dir / "relay.ready"
    ready.unlink(missing_ok=True)
    relay_settings(lab, stall=0, delay_ms=0, rate_kib=0, only="all", hold=hold, drop_reply=None, hold_bytes_close=False)
    child = lab.spawn("relay", [sys.executable, "-I", str(Path(__file__).resolve().parent / "relay.py"),
                                str(ready), str(lab.sock), str(lab.dir / "relay.json"),
                                *(["--tcp-port", str(tcp_port)] if tcp_port is not None else []),
                                *(["--audit-resume"] if audit_resume else []), *(["--audit-perf"] if audit_perf else []),
                                *(["--tls-dir", str(tls_dir)] if tls_dir is not None else [])], lab.env())
    wait_for(ready, 10, "the relay listener")
    scheme = "https" if tls_dir else "http"
    endpoint = f"unix://{ready}" if tcp_port is None else f"{scheme}://127.0.0.1:{tcp_port}"
    print(f"relay at {endpoint}")
    return child


def arm_drop_reply(lab: Lab, method: str):
    relay_settings(lab, drop_reply={"method": method, "arm": secrets.token_hex(8)})


def relay(lab: Lab, args):
    if args.action == "start":
        relay_start(lab, audit_resume=args.audit_resume)
    elif args.action == "stop":
        lab.stop("relay")
        lab.relay_sock.unlink(missing_ok=True)
    elif args.action == "stall":
        stall = json.loads((lab.dir / "relay.json").read_text())["stall"] + 1
        relay_settings(lab, stall=stall, only=args.only)
    elif args.action == "delay":
        (ms,) = args.values
        relay_settings(lab, delay_ms=int(ms), only=args.only)
    elif args.action == "rate":
        (kib,) = args.values
        relay_settings(lab, rate_kib=int(kib), only=args.only)
    elif args.action == "hold":
        method, ms = args.values
        relay_settings(lab, hold={"method": method, "nth": args.nth, "ms": int(ms)})
    elif args.action == "drop-reply":
        if len(args.values) != 1 or not args.values[0]:
            raise SystemExit("relay drop-reply takes one request method")
        arm_drop_reply(lab, args.values[0])
    elif args.action == "clear":
        relay_settings(lab, delay_ms=0, rate_kib=0, hold=None, drop_reply=None, hold_bytes_close=False)


def abstract_x11_taken(n: int | str) -> bool:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
        try:
            probe.bind(f"\0/tmp/.X11-unix/X{n}")
        except OSError as error:
            if error.errno == errno.EADDRINUSE:
                return True
            raise
    return False


def free_display() -> str:
    for n in range(90, 200):
        if not Path(f"/tmp/.X11-unix/X{n}").exists() and not Path(f"/tmp/.X{n}-lock").exists() and not abstract_x11_taken(n):
            return f":{n}"
    raise SystemExit("no free X display between :90 and :199")


def x11_start(lab: Lab, display: str | None, size: str, *, handle_signals=True):
    from xtest import xauth_record

    lab.make()
    with lab.state_lock():
        existing = lab.load()["procs"].get("xvfb")
        if existing:
            if matches_process(existing):
                raise SystemExit(f"Xvfb is already running in lab {lab.name}")
            lab.forget("xvfb", existing["pid"])
        display = display or free_display()
        if not display.startswith(":") or not display[1:].isascii() or not display[1:].isdigit():
            raise SystemExit(f"expected a local X display :N, got {display!r}")
        n = str(int(display[1:]))
        display = f":{n}"
        if Path(f"/tmp/.X11-unix/X{n}").exists() or abstract_x11_taken(n):
            raise SystemExit(f"display {display} is taken")
        with open(lab.xauthority, "wb", opener=lambda name, flags: os.open(name, flags, 0o600)) as auth:
            auth.write(xauth_record(secrets.token_bytes(16), n.encode()))
        spawn_xvfb(lab, display, n.encode() + b"\n", size, handle_signals=handle_signals)
    print(f"Xvfb on {display}")


def spawn_xvfb(lab: Lab, display: str, ready_line: bytes, size: str, *, handle_signals=True):
    interrupted = None

    def interrupt(sig, _frame):
        # Unwind at a checkpoint, not between spawn and registration.
        nonlocal interrupted
        interrupted = sig

    handlers = {sig: signal.signal(sig, interrupt) for sig in (signal.SIGINT, signal.SIGTERM)} if handle_signals else {}
    try:
        with tempfile.TemporaryFile(dir=lab.run) as ready:
            fd = ready.fileno()
            child = lab.spawn("xvfb", ["Xvfb", display, "-displayfd", str(fd), "-auth", str(lab.xauthority),
                                       "-screen", "0", f"{size}x24", "-nolisten", "tcp"],
                              lab.env(XDG_SESSION_TYPE="x11"), pass_fds=(fd,))
            # A socket alone may belong to another X server that won the race.
            try:
                deadline = time.monotonic() + 10
                is_ready = False
                while interrupted is None and child.poll() is None and time.monotonic() < deadline:
                    if os.pread(fd, 32, 0) == ready_line:
                        is_ready = True
                        break
                    time.sleep(0.05)
                if interrupted is not None:
                    raise SystemExit(128 + interrupted)
                if not is_ready:
                    raise SystemExit(f"Xvfb did not start on {display}; see {lab.dir / 'logs' / 'xvfb.log'}")
                with lab.edit_state() as state:
                    state["display"] = {"kind": "x11", "name": display, "size": size}
            except BaseException:
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
                lab.forget("xvfb", child.pid)
                raise
    finally:
        for sig, handler in handlers.items():
            signal.signal(sig, handler)


def display_env(lab: Lab) -> dict:
    d = lab.load().get("display")
    if not d:
        raise SystemExit(f"no display in lab {lab.name}; run `x11 start` or `gnome start` first")
    if d["kind"] == "x11":
        return {"DISPLAY": d["name"], "XAUTHORITY": lab.xauthority, "XDG_SESSION_TYPE": "x11"}
    from gnome import Gnome
    return {"WAYLAND_DISPLAY": d["name"], **Gnome(lab).session_env()}


API_MIN_REVISION = 20
API_MAX_REVISION = 74
# From r33 the server ignores the boolean `undoable` without an error and closes at once.
TIMED_UNDO_REVISION = 33


def undo_close_args(revision: int) -> dict:
    """The close argument that keeps a target for Undo Close at one selected revision."""
    if not API_MIN_REVISION <= revision <= API_MAX_REVISION:
        raise ValueError(f"Undo Close is not qualified at r{revision}")
    return {"undoable": True} if revision < TIMED_UNDO_REVISION else {"undoable_for_secs": 60}


def api_revision(value: str) -> int:
    # rex-core ignores a cap outside the revisions it offers, which would
    # silently give an uncapped lab; refuse the ones below the floor here.
    revision = int(value)
    if revision < API_MIN_REVISION:
        raise argparse.ArgumentTypeError(f"r{revision} is below the client's floor, r{API_MIN_REVISION}")
    return revision


def api_revision_env(revision: int | None) -> dict:
    return {} if revision is None else {"REX_OX_API_REVISION": revision}


def revision_pair(value: str) -> tuple[int, int]:
    try:
        local, remote = map(int, value.split(","))
        if all(API_MIN_REVISION <= revision <= API_MAX_REVISION for revision in (local, remote)):
            return local, remote
    except ValueError:
        pass
    raise argparse.ArgumentTypeError(
        f"expected two API revisions from {API_MIN_REVISION} to {API_MAX_REVISION}, in local,remote order")


def lab_vulkan_driver(directory: Path = Path("/usr/share/vulkan/icd.d")) -> Path | None:
    for name in (f"lvp_icd.{os.uname().machine}.json", "lvp_icd.json"):
        manifest = directory / name
        if manifest.is_file():
            return manifest
    return None


def configure_vulkan_driver(env: dict, manifest: Path | None):
    # Accept only the lab's choice, not the caller's loader overrides.
    for key in ("VK_ICD_FILENAMES", "VK_DRIVER_FILES", "VK_ADD_DRIVER_FILES"):
        env.pop(key, None)
    if manifest is not None:
        env["VK_ICD_FILENAMES"] = str(manifest)


def gui_start(lab: Lab, binary: str, session: str | None, relay: bool, settings: str | None, bare: bool, motion: str,
              bounds: bool | Path = False, *, api_revision: int | None = None, gui_path: Path | None = None,
              x11_session_bus: bool = False, terminal_trace: Path | None = None, actor: str | None = None,
              gnome_timeout: float | None = None, font_timeout: float | None = None,
              relay_as_local: bool = False, vulkan_driver: Path | None = None, tab_drag_trace: bool = False,
              legacy_title: bool = False, server: str | None = None):
    binary = str(Path(binary).resolve())
    if terminal_trace is not None and not terminal_trace.resolve().is_relative_to(lab.dir):
        raise SystemExit("the terminal trace must stay inside the lab")
    if gui_path is not None and (not gui_path.is_absolute() or os.pathsep in str(gui_path)):
        raise SystemExit(f"the GUI PATH must be a single absolute directory: {gui_path}")
    if bare:
        if session or relay:
            raise SystemExit("--bare names no server and no session, so it takes neither --session nor --relay")
        # Given no server, a rex-gui that ignores REX_RUNTIME_DIR looks for
        # the installed server's socket instead of the lab's.
        if b"REX_RUNTIME_DIR" not in Path(binary).read_bytes():
            raise SystemExit(f"{binary} doesn't read REX_RUNTIME_DIR, so a bare launch could reach a server "
                             "outside the lab")
    profile = lab.dir
    private = {}
    role = "gui"
    if actor is not None:
        if actor not in ("A", "B") or bare or relay:
            raise ValueError("expected actor A or B on its private lab endpoint")
        role = "gui-" + actor
        profile = lab.dir / actor
        for var, sub in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_STATE_HOME", "state"),
                         ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"), ("REX_RUNTIME_DIR", "rex")):
            private[var] = profile / sub
            private[var].mkdir(parents=True, exist_ok=True)
    path = profile / "config" / "rex-gui" / "settings.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    current = json.loads(path.read_text()) if path.exists() else {}
    # Without this, the first window opens the onboarding session, which
    # greets the account by name.
    current.setdefault("onboarded", True)
    current.update(json.loads(settings) if settings else {})
    path.write_text(json.dumps(current, indent=2) + "\n")
    # Keep teardown from replacing the lab display while the GUI connects.
    with lab.state_lock(), backend(lab, gnome_timeout=gnome_timeout) as display:
        probe = bounds if isinstance(bounds, Path) else lab.dir / "bounds.jsonl"
        open_log = profile / "open.log" if actor else lab.dir / "logs" / "open.log"
        env = lab.env(REX_GUI_MOTION=motion, REX_GUI_OPEN_LOG=open_log, REX_TAB_DRAG_TRACE=int(tab_drag_trace),
                      **({"REX_GUI_BOUNDS": probe} if bounds else {}), **display_env(lab),
                      **({"REX_TERM_BENCH_LOG": terminal_trace} if terminal_trace else {}),
                      **api_revision_env(api_revision), **private)
        configure_vulkan_driver(env, vulkan_driver if vulkan_driver is not None else lab_vulkan_driver())
        if x11_session_bus:
            address = lab.load().get("dbus", "")
            if (env["XDG_SESSION_TYPE"] != "x11" or not lab.running("dbus")
                    or address.split(",", 1)[0] != f"unix:path={lab.run}/bus"):
                raise SystemExit("the lab has no private X11 session bus")
            env["DBUS_SESSION_BUS_ADDRESS"] = address
        warn_default(env, timeout=font_timeout)
        if gui_path is not None:
            # PATH lookup can skip an unexecutable fixture (including on noexec mounts).
            env["PATH"] = str(gui_path)
        server = server or (f"unix://{profile}/rex/server.sock" if actor else endpoint(lab, relay))
        if relay_as_local:
            if not relay or actor:
                raise ValueError("the local relay must be the workspace's starting endpoint")
            env["REX_SOCKET"] = server
        argv = [binary] if bare else [binary, "-S", server] + ([session] if session else [])
        proc = lab.spawn(role, argv, env)
        window = display.wait_for_window(WORKSPACE_TITLES_WITH_LEGACY if legacy_title else WORKSPACE_TITLE, proc.pid)
    if actor:
        return proc, window
    # The window takes a moment to attach and draw its first frame.
    time.sleep(3)
    print(f"rex-gui started; settings {path}")
    if bounds:
        print(f"control bounds in {probe}")


@contextmanager
def backend(lab: Lab, *, gnome_timeout: float | None = None):
    d = lab.load().get("display")
    if not d:
        raise SystemExit(f"no display in lab {lab.name}")
    if d["kind"] == "x11":
        from xtest import X11
        with lab.state_lock():
            lab.require_xvfb(d)
            conn = X11(d["name"], authority=lab.xauthority)
        with closing(conn) as display:
            yield display
    else:
        from gnome import Gnome
        yield Gnome(lab, eval_timeout=gnome_timeout)


def shot(lab: Lab, name: str | None, *, deadline: float | None = None) -> Path:
    d = lab.load().get("display")
    if not d:
        raise SystemExit(f"no display in lab {lab.name}")
    lab.shots.mkdir(exist_ok=True)
    name = name or time.strftime("%H%M%S")
    out = lab.shots / f"{name}.png"
    if d["kind"] == "x11":
        time.sleep(min(0.4, time_left(deadline)) if deadline is not None else 0.4)
        with lab.state_lock():
            lab.require_xvfb(d)
            subprocess.run(["import", "-display", d["name"], "-window", "root", str(out)], check=True,
                           env=lab.env(XAUTHORITY=lab.xauthority), timeout=time_left(deadline))
    else:
        from gnome import Gnome
        Gnome(lab).shot(str(out), deadline=deadline)
    return out


class TuiServerChecks:
    """Read the private server directly, not through the client or its relay."""

    def __init__(self, lab, env, relay):
        self.lab, self.env, self.relay = lab, env, relay
        self.blocks = {}
        self.relay_offset = None
        self.relay_phase = None

    def rex_json(self, deadline, *args):
        from tui import TuiError, left

        try:
            argv = rex_command(self.lab, ["--timeout", "500ms", *args])
        except SystemExit:
            return None
        end = min(deadline, time.monotonic() + 0.75)
        with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                              env=self.env) as child:
            data = bytearray()
            try:
                fd = child.stdout.fileno()
                while left(end) and select.select([fd], [], [], left(end))[0]:
                    chunk = os.read(fd, 16384)
                    if not chunk:
                        return json.loads(data) if child.wait(timeout=left(end)) == 0 else None
                    data.extend(chunk)
                    if len(data) > 1024 * 1024:
                        raise TuiError("the server check returned too much data")
                return None
            except subprocess.TimeoutExpired:
                return None
            finally:
                if child.poll() is None:
                    child.kill()

    @staticmethod
    def exact_id(value, resource):
        if not re.fullmatch(rf"{resource}:[0-9a-f]{{8}}(?:-[0-9a-f]{{4}}){{3}}-[0-9a-f]{{12}}", value):
            raise ValueError
        return value

    def check(self, kind, arg):
        from tui import TuiError

        if kind in ("relay-drop", "wait-relay"):
            if not self.relay or not self.lab.running("relay"):
                raise TuiError("start the lab relay and pass --relay")
            path = self.lab.dir / "logs" / "relay.log"
            if kind == "relay-drop":
                if not re.fullmatch(r"[a-z][a-z0-9_.]*", arg):
                    raise ValueError
                self.relay_offset = path.stat().st_size
                self.relay_phase = "armed"
                arm_drop_reply(self.lab, arg)
            elif arg == "cut" and self.relay_phase == "armed":
                self.relay_phase = "cut"
            elif arg == "open" and self.relay_phase == "cut":
                self.relay_phase = "open"
            else:
                raise TuiError("arm a new drop, then check for the cut and the next connection in order")
            needle = {"armed": rb"drop-reply armed", "cut": rb"conn \d+ control down drop-reply cut",
                      "open": rb"conn \d+ control opened"}[self.relay_phase]

            def phase(_):
                with path.open("rb") as log:
                    log.seek(self.relay_offset)
                    data = log.read(64 * 1024 + 1)
                if len(data) > 64 * 1024:
                    raise TuiError("the relay wrote too much after the gate was armed")
                match = re.search(rb"(?m)^\d\d:\d\d:\d\d " + needle + rb"\n", data)
                if match:
                    self.relay_offset += match.end()
                    return True
                return False

            return phase

        if kind == "wait-session":
            sid = self.exact_id(arg, "session")
            return lambda end: any(s.get("session_id") == sid for s in
                                   (self.rex_json(end, "session", "list", "--json") or {}).get("sessions", []))

        name = marker = None
        if kind == "wait-split":
            name, _, arg = arg.partition("=")
            if not re.fullmatch(r"[a-zA-Z][\w-]{0,31}", name, re.ASCII) or name in self.blocks:
                raise ValueError
        elif kind == "wait-capture":
            arg, _, marker = arg.partition("=")
            if not marker:
                raise ValueError
        sid, wid, bid = arg.split(",")
        self.exact_id(sid, "session")
        self.exact_id(wid, "window")
        if bid.startswith("$"):
            bid = self.blocks[bid[1:]]
        self.exact_id(bid, "block")

        def target(end):
            view = self.rex_json(end, "window", "list", "-s", sid, "--json")
            if not view or view.get("session_id") != sid:
                return False
            win = next((w for w in view.get("windows", []) if w.get("window_id") == wid), None)
            if not win:
                return False
            blocks = {b.get("block_id") for layer in win.get("layers", []) for b in layer.get("blocks", [])}
            if bid not in blocks:
                return False
            if marker is not None:
                # Cap the capture on the server too; a truncated capture can
                # prove presence, but never absence beyond the returned text.
                capture = self.rex_json(end, "block", "call", "-s", sid, "-w", wid, "-b", bid, "format",
                                        '{"format":"text","trim":true,"max_bytes":65536}')
                return marker in (capture or {}).get("content", "")
            if view.get("active_window_id") != wid:
                return False
            focused = win.get("focused_block_id")
            if name is not None:
                if len(blocks) == 2 and focused in blocks - {bid}:
                    self.blocks[name] = self.exact_id(focused, "block")
                    return True
                return False
            return focused == bid

        return target


def tui_output_name(name):
    if name in ("", ".", "..") or "/" in name or "\\" in name or not name.isprintable():
        raise argparse.ArgumentTypeError("use a plain filename stem for --out")
    return name


def tui(lab: Lab, args, parser):
    from tui import TuiError, dimensions, drive, seconds

    if args.script and args.tokens:
        parser.error("use tokens or --script, not both")
    if not args.grid_bin and args.host != "silent":
        parser.error("--host needs --grid-bin")
    try:
        cols, rows = dimensions(args.size)
        timeout = seconds(args.timeout)
        if timeout == 0:
            raise ValueError
    except ValueError:
        parser.error("use --size COLSxROWS (up to 40,000 cells) and --timeout greater than 0 and at most 300 seconds")
    tokens = args.tokens
    if args.script:
        with open(args.script, encoding="utf-8") as source:
            tokens = [ln.rstrip("\n") for ln in source if ln.strip() and not ln.startswith("#")]
    out = lab.dir / args.out
    argv = [str(Path(args.bin).resolve()), "-S", endpoint(lab, args.relay)] + ([args.session] if args.session else [])
    env = lab.env(TERM="xterm-256color", **api_revision_env(args.api_revision))
    grid_bin = Path(args.grid_bin).resolve() if args.grid_bin else None

    def interrupted(_signum, _frame):
        raise TuiError("the lab run was interrupted")

    previous = {sig: signal.signal(sig, interrupted) for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT)}
    try:
        status = drive(argv, env, tokens, out, cols, rows, grid_bin=grid_bin, profile=args.host, timeout=timeout,
                       capture=not args.no_capture, synthetic=args.synthetic, seed=args.seed,
                       server=TuiServerChecks(lab, env, args.relay))
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)
    print(f"PTY checks {'failed' if status else 'passed'}; results: {out}.result.json")
    return status


def down(lab: Lab) -> int:
    with lab.require_unreserved():
        return _down(lab)


def _down(lab: Lab) -> int:
    """Tear down the lab while the caller holds the lab name lock."""
    with lab.state_lock():
        stop_recording(lab)
        state = lab.load()
        for role in ROLES_IN_STOP_ORDER:
            proc = state["procs"].get(role)
            if proc and role in IDENTIFIED_HELPERS:
                stop_helper_group(proc)
            elif proc and (role != "xvfb" or matches_process(proc)):
                kill_group(proc["pid"])
        lab.save({"procs": {}, **{k: v for k, v in state.items() if k == "rex"}})
        for sock in (lab.sock, lab.relay_sock):
            sock.unlink(missing_ok=True)
    return check(lab)


def check(lab: Lab) -> int:
    left = lab.leftovers()
    if left:
        print("still running:\n  " + "\n  ".join(left))
        return 1
    print(f"nothing left running in lab {lab.name}")
    return 0


def parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="lab.py", description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("name")
    sub = p.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("server")
    s.add_argument("action", choices=["start", "stop"])
    s.add_argument("--rex")
    s.add_argument("--restore", action="store_true", help="enable session restore for this server run")
    s.add_argument("--extra-listen", action="append", default=[], metavar="ENDPOINT",
                   help="also listen on ENDPOINT, such as lab://alpha for the plugin rex-net-lab")
    s.add_argument("--net-plugin", action="append", default=[], type=net_plugin, metavar="NAME=PATH",
                   help="install PATH as the network plugin rex-net-NAME")
    s.add_argument("--allow-anonymous", action="store_true",
                   help="admit anonymous callers on the extra TCP listeners, which only the sandbox can reach")
    s.add_argument("--device-policy", metavar="FILE", help="run the server under the device policy in FILE")

    r = sub.add_parser("rex")
    r.add_argument("--relay", action="store_true")
    r.add_argument("args", nargs=argparse.REMAINDER)

    se = sub.add_parser("session")
    se.add_argument("label")
    se.add_argument("command", nargs=argparse.REMAINDER)

    rl = sub.add_parser("relay")
    rl.add_argument("action", choices=["start", "stop", "stall", "delay", "rate", "hold", "drop-reply", "clear"])
    rl.add_argument("values", nargs="*")
    rl.add_argument("--only", choices=["all", "control", "data"], default="all")
    rl.add_argument("--nth", type=int, default=1)
    rl.add_argument("--audit-resume", action="store_true", help="log scrubbed Program Resume wire metadata")

    x = sub.add_parser("x11")
    x.add_argument("action", choices=["start", "stop"])
    x.add_argument("--display")
    x.add_argument("--size", default="1280x800")

    g = sub.add_parser("gnome")
    g.add_argument("action", choices=["start", "stop", "extension"])
    g.add_argument("values", nargs="*", metavar="ARG", help="for extension: enable|disable UUID")
    g.add_argument("--size", default="1400x900")
    g.add_argument("--extension", dest="extensions", action="append", default=[], metavar="DIR",
                   help="an unpacked extension to install and enable; repeat for more")

    gu = sub.add_parser("gui")
    gu.add_argument("action", choices=["start", "stop"])
    gu.add_argument("--bin")
    gu.add_argument("--session")
    gu.add_argument("--relay", action="store_true")
    gu.add_argument("--settings")
    gu.add_argument("--bare", action="store_true")
    gu.add_argument("--motion", choices=("natural", "snappy", "off"), default="off")
    gu.add_argument("--bounds", action="store_true", help="report control bounds in bounds.jsonl")
    gu.add_argument("--legacy-title", action="store_true", help="also accept the older Rex workspace title")

    sm = sub.add_parser("smoke", help="click through rex-gui and report PASS or FAIL per step")
    sm.add_argument("--bin", required=True)
    sm.add_argument("--rex", required=True)
    sm.add_argument("--backend", choices=("x11", "gnome"), default="x11", help="display backend (default: x11)")
    sm.add_argument("--keep", help="where to save a screenshot of each failure")

    lr = sub.add_parser("lost-reply", help="check rex-gui recovery after a lost create reply")
    lr.add_argument("--bin", required=True)
    lr.add_argument("--rex", required=True)
    lr.add_argument("--backend", choices=("x11", "gnome"), default="x11")

    mh = sub.add_parser("multi-host", help="check rex-gui handoffs between two lab servers")
    mh.add_argument("--case", choices=("baseline", "outage", "handoff", "soak", "all"), default="all")
    mh.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    mh.add_argument("--bin", required=True)
    mh.add_argument("--local-rex", required=True)
    mh.add_argument("--remote-rex", required=True)
    mh.add_argument("--expect-revisions", required=True, type=revision_pair)
    mh.add_argument("--out", required=True)
    mh.add_argument("--x11-display", help="use this private X display (default: automatic)")
    mh.add_argument("--cycles", type=int, help="run this many soak cycles instead of using the time limit")
    mh.add_argument("--seconds", type=int, help="soak cycle budget in seconds (default: 1800)")
    mh.add_argument("--no-fault", action="store_true", help="run only healthy soak cycles")
    path_mode = mh.add_mutually_exclusive_group()
    path_mode.add_argument("--expect-path-wake", action="store_true",
                           help="require Unix path restoration to refresh metadata within five seconds")
    path_mode.add_argument("--routed-path", choices=("hint", "timer"),
                           help="run the outage in a private network namespace with a TCP relay")

    rec = sub.add_parser("record", help="record the lab's X11 display to recordings/OUT.mp4")
    rec.add_argument("out", type=output_name)
    rec.add_argument("--seconds", required=True, type=positive_seconds)
    rec.add_argument("--fps", default=60, type=positive_fps)
    rec.add_argument("--crop", type=parse_crop)
    rec.add_argument("--input", dest="tokens", nargs="+", default=[])

    i = sub.add_parser("input")
    i.add_argument("tokens", nargs="+")

    sh = sub.add_parser("shot")
    sh.add_argument("shot_name", nargs="?")

    sub.add_parser("windows")
    a = sub.add_parser("activate")
    a.add_argument("window_id", type=int)

    t = sub.add_parser("tui")
    t.add_argument("--bin", required=True)
    t.add_argument("--session")
    t.add_argument("--relay", action="store_true")
    t.add_argument("--out", type=tui_output_name, default="tui")
    t.add_argument("--script")
    t.add_argument("--grid-bin")
    t.add_argument("--host", choices=("silent", "legacy", "color", "kitty", "sync"), default="silent")
    t.add_argument("--size", default="120x40")
    t.add_argument("--timeout", default="15")
    t.add_argument("--seed", type=int, default=0)
    t.add_argument("--synthetic", action="store_true", help="save text and grids on failure for synthetic fixtures")
    t.add_argument("--no-capture", action="store_true", help="save counts and checks only; no text, bytes or grids")
    t.add_argument("tokens", nargs="*")

    for client in (gu, t, sm, lr, mh):
        client.add_argument("--api-revision", type=api_revision, help="cap the highest Rex API revision the client offers")

    from perf import add_arguments
    from perf_verdict import add_arguments as verdict_arguments

    add_arguments(sub.add_parser("perf", help="measure release client launch and memory"))
    verdict_arguments(sub.add_parser("perf-verdict", help="compare complete perf reports"))
    sub.add_parser("down")
    sub.add_parser("check")
    sub.add_parser("path")
    return p


def main():
    p = parser()
    args = p.parse_args()
    if args.cmd == "perf":
        from perf import command

        return command(args)
    if args.cmd == "perf-verdict":
        from perf_verdict import command

        return command(args)
    if args.cmd == "multi-host":
        from multi_host import run, run_in_network_namespace, validate_options

        validate_options(p, args)
        if args.routed_path:
            run_in_network_namespace(args)
        sys.exit(run(args.name, args))
    lab = Lab(args.name)

    if args.cmd == "path":
        print(lab.dir)
        return
    if args.cmd == "smoke":
        from smoke import run

        sys.exit(run(lab, args.bin, args.rex, args.keep, backend=args.backend, api_revision=args.api_revision))
    if args.cmd == "lost-reply":
        from lost_reply import run

        sys.exit(run(lab, args.bin, args.rex, backend=args.backend, api_revision=args.api_revision))
    if args.cmd == "down":
        sys.exit(down(lab))
    if args.cmd == "server" and args.action == "start":
        if not args.rex:
            raise SystemExit("server start needs --rex PATH")
        server_start(lab, args.rex, restore=args.restore, extra_listen=args.extra_listen,
                     net_plugins=args.net_plugin, allow_anonymous=args.allow_anonymous,
                     device_policy=args.device_policy)
        return
    with lab.require_unreserved():
        return _run_command(lab, args, p)


def _run_command(lab: Lab, args, p: argparse.ArgumentParser):
    if args.cmd == "server":
        if args.restore or args.extra_listen or args.net_plugin or args.allow_anonymous or args.device_policy:
            p.error("--restore, --extra-listen, --net-plugin, --allow-anonymous and --device-policy "
                    "are only valid with server start")
        with lab.state_lock():
            lab.stop("server")
            lab.sock.unlink(missing_ok=True)
    elif args.cmd == "rex":
        rest = args.args[1:] if args.args[:1] == ["--"] else args.args
        sys.exit(rex_cli(lab, rest, args.relay))
    elif args.cmd == "session":
        cmd = args.command[1:] if args.command[:1] == ["--"] else args.command
        sys.exit(rex_cli(lab, ["new", args.label, "-c", str(lab.home)] + (["--", *cmd] if cmd else [])))
    elif args.cmd == "relay":
        relay(lab, args)
    elif args.cmd == "x11":
        if args.action == "start":
            x11_start(lab, args.display, args.size)
        else:
            with lab.state_lock():
                stop_recording(lab)
                lab.stop("xvfb")
                with lab.edit_state() as state:
                    if state.get("display", {}).get("kind") == "x11":
                        state.pop("display")
    elif args.cmd == "gnome":
        from gnome import Gnome
        if args.action == "extension":
            if args.extensions:
                p.error("--extension is only valid with gnome start")
            if len(args.values) != 2 or args.values[0] not in ("enable", "disable"):
                p.error("gnome extension takes enable or disable and a UUID")
            Gnome(lab).extension(*args.values)
        elif args.action == "start":
            if args.values:
                p.error("gnome start takes no arguments")
            lab.make()
            Gnome(lab).start(args.size, args.extensions)
            print(f"headless GNOME up on Wayland display {lab.load()['display']['name']}")
        else:
            if args.extensions or args.values:
                p.error("gnome stop takes no arguments and no --extension")
            Gnome(lab).stop()
    elif args.cmd == "gui":
        if args.action == "start":
            if not args.bin:
                raise SystemExit("gui start needs --bin PATH")
            gui_start(lab, args.bin, args.session, args.relay, args.settings, args.bare, args.motion, args.bounds,
                      api_revision=args.api_revision, legacy_title=args.legacy_title)
        else:
            if args.api_revision is not None:
                p.error("--api-revision is only valid with gui start, tui, smoke or lost-reply")
            if args.legacy_title:
                p.error("--legacy-title is only valid with gui start")
            lab.stop("gui")
    elif args.cmd == "record":
        print(record(lab, args.out, args.seconds, args.fps, args.crop, args.tokens))
    elif args.cmd == "input":
        with backend(lab) as display:
            display.run(args.tokens)
    elif args.cmd == "shot":
        print(shot(lab, args.shot_name))
    elif args.cmd in ("windows", "activate"):
        with backend(lab) as display:
            if args.cmd == "windows":
                for wid, title in display.windows():
                    print(wid, title)
            else:
                display.activate(args.window_id)
    elif args.cmd == "tui":
        return tui(lab, args, p)
    elif args.cmd == "check":
        warn_default(lab.env())
        sys.exit(check(lab))


if __name__ == "__main__":
    sys.exit(main())
