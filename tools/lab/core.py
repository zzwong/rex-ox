"""The lab's directory, environment and processes.

A lab is a directory, `$TMPDIR/rex-lab/NAME`, holding everything one test
run needs: the server's socket and state, a HOME and XDG directories for
every process the lab starts, logs, screenshots, and `lab.json`, which
records what is running. Nothing a lab starts may reach the
installed Rex server, the real rex-gui settings, or `/tmp`.
"""

import fcntl
import json
import os
import pwd
import shutil
import signal
import stat
import subprocess
import tempfile
import time
from contextlib import contextmanager, suppress
from pathlib import Path

from fonts import write_config

# Keep the caller's tools and locale, but not its service endpoints,
# desktop identity, or configuration paths. Display launchers opt back in
# with values from the lab, never the caller.
SCRUBBED = {
    "REX_SESSION", "REX_BLOCK", "REX_SERVER", "REX_SOCKET", "REX_RUNTIME_DIR", "REX_HOME", "REX_CONFIG",
    "REX_SSH_COMMAND", "REX_OX_API_REVISION", "OSC7577_TOKEN",
    "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "XAUTHORITY", "ICEAUTHORITY", "SESSION_MANAGER",
    "DESKTOP_SESSION", "DESKTOP_STARTUP_ID", "GDMSESSION", "MATE_DESKTOP_SESSION_ID",
    "SWAYSOCK", "I3SOCK", "HYPRLAND_INSTANCE_SIGNATURE",
    "DBUS_SESSION_BUS_ADDRESS", "DBUS_SESSION_BUS_PID", "DBUS_SESSION_BUS_WINDOWID", "DBUS_SYSTEM_BUS_ADDRESS",
    "AT_SPI_BUS_ADDRESS", "PIPEWIRE_RUNTIME_DIR", "PIPEWIRE_REMOTE", "PULSE_SERVER",
    "XDG_RUNTIME_DIR", "XDG_CURRENT_DESKTOP", "XDG_MENU_PREFIX", "XDG_ACTIVATION_TOKEN",
    "XDG_SEAT", "XDG_SEAT_PATH", "XDG_VTNR", "XDG_CONFIG_DIRS", "XDG_DATA_DIRS",
    "SSH_AUTH_SOCK", "SSH_AGENT_PID", "SSH_ASKPASS", "SSH_ASKPASS_REQUIRE", "SSH_SK_PROVIDER", "GNUPGHOME",
    "GTK_USE_PORTAL", "GIO_USE_PORTALS", "QT_USE_PORTAL", "QT_QPA_PLATFORMTHEME",
    "FONTCONFIG_FILE", "FONTCONFIG_PATH", "GSETTINGS_BACKEND", "GSETTINGS_SCHEMA_DIR", "DCONF_PROFILE",
    "BASH_ENV", "ZDOTDIR",
}
SCRUBBED_PREFIXES = (
    "XDG_SESSION_", "GNOME_", "GDM_", "KDE_", "DBUS_STARTER_", "GPG_", "GNUPG_",
    "KEYRING_", "PAM_KWALLET", "XDG_DESKTOP_PORTAL_", "XDG_PORTAL_", "LIBPORTAL_", "PORTAL_",
)

LAVAPIPE = "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json"
IDENTIFIED_HELPERS = frozenset(("save-watch", "clipboard", "registry", "accessibility"))
WORKSPACE_TITLE = "Rex Ox"
WORKSPACE_TITLES_WITH_LEGACY = (WORKSPACE_TITLE, "Rex")


def matches_host_title(name: str | None, title: str) -> bool:
    return name is not None and (name == title or name.startswith(f"{title} — "))


def is_workspace_title(title: str | None) -> bool:
    return matches_host_title(title, WORKSPACE_TITLE)


def is_installed_rex(path: Path) -> bool:
    account_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    candidates = ("/usr/bin/rex", "/usr/local/bin/rex", account_home / ".local/bin/rex",
                  Path.home() / ".local/bin/rex", shutil.which("rex"))
    return any(p and Path(p).is_file() and path.samefile(p) for p in candidates)


def scratch_root() -> Path:
    root = Path(os.environ.get("TMPDIR") or "/var/tmp").resolve()
    # /tmp is RAM on this machine and shared with everything else.
    if root == Path("/tmp") or Path("/tmp") in root.parents:
        raise SystemExit(f"TMPDIR is {root}; set it to a directory outside /tmp, such as /var/tmp")
    return root / "rex-lab"


def prepare_private_directory(root: Path):
    # A private leaf can still be replaced through a shared-writable parent.
    for path in (*reversed(root.parents), root):
        try:
            info = path.lstat()
        except FileNotFoundError:
            path.mkdir(mode=0o700, exist_ok=True)
            info = path.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid not in (0, os.geteuid()):
            raise ValueError(f"{path}: expected a directory owned by you or root")
        if path == root:
            if info.st_uid != os.geteuid() or info.st_mode & 0o022:
                raise ValueError(f"{path} must be owned by you and not writable by others")
        elif info.st_mode & 0o022 and not info.st_mode & stat.S_ISVTX:
            raise ValueError(f"{path}: shared-writable without the sticky bit")


class Lab:
    def __init__(self, name: str):
        if not name or "/" in name or name.startswith("."):
            raise SystemExit(f"bad lab name {name!r}")
        self.name = name
        self.dir = scratch_root() / name
        self.state_file = self.dir / "lab.json"
        self._state_locked = False

    # Paths every part of the lab shares.
    @property
    def home(self) -> Path:
        return self.dir / "home"

    @property
    def run(self) -> Path:
        return self.dir / "run"

    @property
    def xauthority(self) -> Path:
        return self.run / "xvfb.auth"

    @property
    def rex_run(self) -> Path:
        return self.dir / "rex-run"

    @property
    def sock(self) -> Path:
        # Where REX_RUNTIME_DIR puts the local server's socket, so a client
        # given no server finds the lab's server as This Computer.
        return self.rex_run / "server.sock"

    @property
    def relay_sock(self) -> Path:
        return self.dir / "relay.sock"

    @property
    def shots(self) -> Path:
        return self.dir / "shots"

    def make(self):
        for sub in ("home", "config", "data", "state", "cache", "shots", "logs"):
            (self.dir / sub).mkdir(parents=True, exist_ok=True)
        self.run.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.rex_run.mkdir(mode=0o700, parents=True, exist_ok=True)
        # rex-tui under a pty, and shells in the lab's panes, start here.
        zshrc = self.home / ".zshrc"
        if not zshrc.exists():
            zshrc.write_text("PS1='lab$ '\n")

    def load(self) -> dict:
        if self.state_file.exists():
            return json.loads(self.state_file.read_text())
        return {"procs": {}}

    @contextmanager
    def try_lock_name(self, *, exclusive: bool = True):
        # Smoke removes its directory on success. Keep the lock inode outside
        # that directory and don't unlink it while another command may open it.
        locks = self.dir.parent / ".locks"
        locks.mkdir(mode=0o700, parents=True, exist_ok=True)
        mode = fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH
        with (locks / self.name).open("a") as lock:
            try:
                fcntl.flock(lock, mode | fcntl.LOCK_NB)
            except BlockingIOError:
                yield False
            else:
                yield True

    @contextmanager
    def require_unreserved(self):
        # Ordinary commands can overlap (for example, down can stop record).
        # None can run while smoke holds the name exclusively.
        with self.try_lock_name(exclusive=False) as locked:
            if not locked:
                raise SystemExit(f"lab {self.name} is reserved")
            yield

    @contextmanager
    def state_lock(self):
        # Lock a separate file so readers always see a complete lab.json,
        # including while another command replaces it.
        if self._state_locked:
            yield
            return
        with (self.dir / "lab.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self._state_locked = True
            try:
                yield
            finally:
                self._state_locked = False

    @contextmanager
    def edit_state(self):
        with self.state_lock():
            state = self.load()
            yield state
            self.save(state)

    def save(self, state: dict):
        with tempfile.NamedTemporaryFile(mode="w", dir=self.dir, prefix=".lab-", delete=False) as out:
            pending = Path(out.name)
            try:
                out.write(json.dumps(state, indent=1) + "\n")
                out.close()
                pending.replace(self.state_file)
            finally:
                pending.unlink(missing_ok=True)

    def inherited_env(self) -> dict:
        return {k: v for k, v in os.environ.items() if k not in SCRUBBED and not k.startswith(SCRUBBED_PREFIXES)}

    def env(self, **extra) -> dict:
        """The environment for anything the lab starts: the caller's, less
        whatever could leave the lab, with HOME and XDG inside it."""
        env = self.inherited_env()
        env.update(
            HOME=str(self.home),
            XDG_CONFIG_HOME=str(self.dir / "config"),
            XDG_DATA_HOME=str(self.dir / "data"),
            XDG_STATE_HOME=str(self.dir / "state"),
            XDG_CACHE_HOME=str(self.dir / "cache"),
            XDG_RUNTIME_DIR=str(self.run),
            REX_RUNTIME_DIR=str(self.rex_run),
            TMPDIR=str(self.dir),
            SHELL="/bin/sh",
            ENV="",
            # Keep system bashrc defaults from overwriting fixture-set pane titles.
            PROMPT_COMMAND=":",
            PS1="lab$ ",
            FONTCONFIG_FILE=str(write_config(self.dir)),
        )
        env.update({k: str(v) for k, v in extra.items()})
        return env

    def spawn(self, role: str, argv: list, env: dict, log: str | None = None, *, state_fields: dict | None = None,
              **kw) -> subprocess.Popen:
        """Starts `argv` in a process group of its own and records it under
        `role`, so `stop` and `down` can end it and everything it started."""
        with self.state_lock():
            state = self.load()
            if role in state["procs"] and alive(state["procs"][role]["pid"]):
                raise SystemExit(f"{role} is already running in lab {self.name} (pid {state['procs'][role]['pid']})")
            with (self.dir / "logs" / (log or f"{role}.log")).open("ab") as out:
                p = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=kw.pop("stdout", out),
                                     stderr=out, start_new_session=True, **kw)
            try:
                proc = {**(state_fields or {}), "pid": p.pid, "argv": argv}
                if role in IDENTIFIED_HELPERS:
                    proc["identity"] = helper_group_identity(p.pid)
                    if proc["identity"] is None:
                        raise RuntimeError(f"could not identify lab helper {role}")
                state["procs"][role] = proc
                self.save(state)
            except BaseException:
                # The caller cannot stop a child we failed to register.
                with suppress(ProcessLookupError):
                    os.killpg(p.pid, signal.SIGKILL)
                p.wait()
                raise
            return p

    def stop(self, role: str):
        with self.state_lock():
            state = self.load()
            proc = state["procs"].pop(role, None)
            if proc:
                self.save(state)
                if role in IDENTIFIED_HELPERS:
                    stop_helper_group(proc)
                elif role != "xvfb" or matches_process(proc):
                    kill_group(proc["pid"])

    def forget(self, role: str, pid: int):
        """Remove a reaped process without disturbing a replacement or teardown."""
        with self.state_lock():
            state = self.load()
            if state["procs"].get(role, {}).get("pid") == pid:
                del state["procs"][role]
                self.save(state)

    def running(self, role: str) -> bool:
        proc = self.load()["procs"].get(role)
        return bool(proc) and alive(proc["pid"])

    def require_xvfb(self, display: dict):
        state = self.load()
        if state.get("display") != display or not matches_process(state["procs"].get("xvfb")):
            raise SystemExit(f"the lab's Xvfb on {display['name']} is not running; run `x11 start` first")

    def leftovers(self) -> list[str]:
        """Processes still running that belong to this lab: recorded ones,
        and any whose command line or working directory is inside it."""
        mine = []
        here = str(self.dir)
        # The shell that ran this script names the lab on its command line.
        ours = ancestors(os.getpid())
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit() or int(entry.name) in ours:
                continue
            try:
                cmd = (entry / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace").strip()
                cwd = os.readlink(entry / "cwd")
            except OSError:
                continue
            # A lab whose name starts with this one's isn't this one.
            if inside(here, cmd) or cwd == here or cwd.startswith(here + "/"):
                mine.append(f"{entry.name} {cmd[:160]}")
        return mine


def matches_process(proc: dict | None) -> bool:
    # kill(pid, 0) accepts zombies and reused PIDs. Match the recorded
    # command; for Xvfb it includes this lab's Xauthority path.
    if proc and proc.get("argv"):
        expected = b"\0".join(os.fsencode(arg) for arg in proc["argv"]) + b"\0"
        with suppress(OSError):
            return Path(f"/proc/{proc['pid']}/cmdline").read_bytes() == expected
    return False


def inside(lab_dir: str, cmd: str) -> bool:
    """Whether `cmd` names `lab_dir` or a path within it."""
    at = cmd.find(lab_dir)
    while at >= 0:
        end = at + len(lab_dir)
        if end == len(cmd) or cmd[end] in "/ ":
            return True
        at = cmd.find(lab_dir, at + 1)
    return False


def ancestors(pid: int) -> set[int]:
    seen = set()
    while pid > 1 and pid not in seen:
        seen.add(pid)
        try:
            stat = Path(f"/proc/{pid}/stat").read_text()
        except OSError:
            break
        # The command name, in parentheses, may itself hold spaces.
        pid = int(stat.rsplit(")", 1)[1].split()[1])
    return seen


def alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def helper_group_identity(pid: int) -> list | None:
    # The start time survives exec, unlike argv. Boot ID distinguishes stale
    # records left on disk across a reboot.
    try:
        boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
        stat = Path(f"/proc/{pid}/stat").read_bytes().rsplit(b")", 1)[1].split()
        group, session, start = (int(stat[i]) for i in (2, 3, 19))
    except (OSError, IndexError, ValueError):
        return None
    return [boot, start] if boot and pid > 1 and group == session == pid else None


def stop_helper_group(proc: dict):
    pid, identity = proc["pid"], proc.get("identity")
    if identity is not None:
        kill_group(pid, owns_group=lambda: helper_group_identity(pid) == identity)


def kill_group(pid: int, grace: float = 3.0, *, owns_group=None):
    """Ends the process group `pid` leads: TERM, then KILL after `grace`."""
    for sig in (signal.SIGTERM, signal.SIGKILL):
        # A savable process record does not pin a group ID across the grace period.
        if owns_group is not None and not owns_group():
            return
        try:
            os.killpg(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.time() + grace
        while time.time() < deadline:
            try:
                os.killpg(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.1)


def time_left(deadline: float | None) -> float | None:
    return None if deadline is None else max(0, deadline - time.monotonic())


def group_running(pgid):
    # killpg(pgid, 0) also sees the zombie leader that pins the group ID.
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            state, _, group, _ = path.read_bytes().rsplit(b")", 1)[1].split(maxsplit=3)
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        if int(group) == pgid and state not in (b"Z", b"X"):
            return True
    return False


def stop_owned_group(pid):
    """Stop an unreaped child's group without releasing its group ID."""
    for sig in (signal.SIGTERM, signal.SIGKILL):
        # WNOWAIT leaves even a zombie leader in place, pinning the PGID.
        os.waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        with suppress(ProcessLookupError):
            os.killpg(pid, sig)
        deadline = time.monotonic() + 3
        while group_running(pid) and time_left(deadline):
            time.sleep(0.05)
    if group_running(pid):
        raise subprocess.TimeoutExpired(f"owned group {pid}", 6)


def reap_owned_group(child):
    """Terminate and reap a child created with start_new_session."""
    stop_owned_group(child.pid)
    child.wait(timeout=1)


def wait_for(path: Path, timeout: float, what: str):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if path.exists():
            return
        time.sleep(0.1)
    raise SystemExit(f"{what} didn't appear at {path} within {timeout:.0f} s")
