"""Run the installed entry points against a private Rex session."""

import argparse
import hashlib
import os
from pathlib import Path
from threading import Event, Thread
import re
import secrets
import signal
import subprocess
import sys
import time
from contextlib import contextmanager, redirect_stderr, redirect_stdout

from core import Lab, is_installed_rex, prepare_private_directory, reap_owned_group, time_left
from lab import (ROLES_IN_STOP_ORDER, _server_start, api_revision, api_revision_env, backend, check,
                 gui_start, rex_command, shot, x11_start)
from prompt_pixels import Screen
from recording import record
from tui import drive

SESSION = "installed-prompts"
PACKAGE_SESSION = "package-demo"
PACKAGE_COMMAND = r"printf 'package ok\n'; "
PACKAGE_RESULT = "package ok"
PROMPT = "rex-check$ "
SIGNALS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
TOOL_TIMEOUT = 5


class Failed(Exception):
    pass


class Interrupt:
    signum = None

    def request(self, signum, _frame):
        # No exception can split a launch or reap from its bookkeeping.
        self.signum = signum

    def check(self):
        if self.signum is not None:
            raise KeyboardInterrupt


class GuiMaps:
    """Keep unique file mappings from GUI startup through the final prompt frame."""

    def __init__(self, pid, dest):
        self.source = Path(f"/proc/{pid}/maps")
        self.dest = dest
        self.rows = set()
        self.done = Event()
        self.error = None
        self.sample()
        self.thread = Thread(target=self.collect, daemon=True)
        self.thread.start()

    def sample(self):
        self.rows.update(line for line in self.source.read_text().splitlines()
                         if len(line.split(maxsplit=5)) == 6)

    def collect(self):
        try:
            while not self.done.wait(0.02):
                self.sample()
        except OSError as error:
            self.error = error

    def finish(self):
        self.done.set()
        self.thread.join()
        try:
            if self.error:
                raise self.error
            self.sample()
        finally:
            self.dest.write_text("\n".join(sorted(self.rows)) + "\n")


class PromptLab(Lab):
    """Stop only children still owned by this run, never PIDs from a journal."""

    def __init__(self, name, interrupt, capture_gui_maps=False):
        super().__init__(name)
        self.children = {}
        self.interrupt = interrupt
        self.capture_gui_maps = capture_gui_maps
        self.gui_maps = None

    def load(self):
        state = super().load()
        state["procs"] = state.pop("prompt_procs", {})
        return state

    def save(self, state):
        # Only this run owns the children. Standalone stop/down must not
        # signal journal PIDs, even if a failed write leaves one behind.
        super().save({**state, "prompt_procs": state["procs"], "procs": {}})

    def spawn(self, role, *args, **kwargs):
        self.interrupt.check()
        child = super().spawn(role, *args, **kwargs)
        self.children[role] = child
        if role == "gui" and self.capture_gui_maps:
            self.gui_maps = GuiMaps(child.pid, self.dir / "gui-maps.txt")
        return child

    def forget(self, role, pid):
        # Keep a reaped child around if the journal update needs a retry.
        super().forget(role, pid)
        child = self.children.get(role)
        if child and child.pid == pid and child.returncode is not None:
            del self.children[role]

    def stop(self, role):
        if role == "gui" and self.gui_maps is not None:
            tracker, self.gui_maps = self.gui_maps, None
            try:
                tracker.finish()
            finally:
                self.stop(role)
            return
        child = self.children.get(role)
        if child:
            if child.returncode is None:
                reap_owned_group(child)
            self.forget(role, child.pid)

    def cleanup(self):
        clean = True
        for role in dict.fromkeys(("record", *ROLES_IN_STOP_ORDER, *self.children)):
            try:
                try:
                    self.stop(role)
                except OSError:
                    child = self.children.get(role)
                    if child is None or child.returncode is None:
                        raise
                    self.forget(role, child.pid)
            except (OSError, subprocess.SubprocessError) as error:
                print(f"FAIL: Could not stop {role}: {error}")
                clean = False
        if clean:
            self.sock.unlink(missing_ok=True)
        return check(self) == 0 and clean


@contextmanager
def step(log, failure):
    with redirect_stdout(log), redirect_stderr(log):
        try:
            yield
        except (Failed, OSError, ValueError, subprocess.SubprocessError, SystemExit) as reason:
            print(repr(reason), file=log, flush=True)
            if isinstance(reason, subprocess.CalledProcessError) and reason.stderr:
                print(reason.stderr, file=log, flush=True)
            if isinstance(reason, subprocess.TimeoutExpired):
                command = reason.cmd if isinstance(reason.cmd, str) else reason.cmd[0]
                failure += f" {Path(command).name} did not finish before its deadline."
            elif isinstance(reason, SystemExit) and isinstance(reason.code, str):
                failure += f" {reason.code}"
            raise Failed(failure) from None


def executable(path, label):
    if not path.is_absolute() or not path.is_file() or not os.access(path, os.X_OK):
        raise Failed(f"{label} is not an executable file. Give its absolute path.")
    return path.resolve(strict=True)


def challenge():
    a, b = (1000 + secrets.randbelow(9000) for _ in range(2))
    return f"$(({a}*10000+{b}))", a * 10000 + b


def gui_challenge(before):
    for _ in range(100):
        expr, nonce = challenge()
        result = bytes(70 + nonce // scale % 151 for scale in (1, 151, 22801))
        prompt = bytes(290 - c for c in result)
        if result != prompt and all(max(c) >= 110 and not before.has_strip(c) for c in (result, prompt)):
            return expr, nonce, result, prompt
    raise Failed("could not choose unused terminal colors")


def output(argv, env, *, text=True, timeout=15):
    return subprocess.run(argv, env=env, stdin=subprocess.DEVNULL, capture_output=True, check=True,
                          timeout=timeout, text=text).stdout


def version(lab, log, binary, name, expected_version, expected_commit):
    with step(log, f"{name} did not report its version. See the lab log for the launch error."):
        lab.interrupt.check()
        actual = output([binary, "--version"], lab.env()).strip()
        print(actual, file=log)
    match = re.fullmatch(rf"{name} {re.escape(expected_version)} \(([0-9a-f]{{7,40}})\)", actual)
    if not match or not expected_commit.startswith(match[1]):
        raise Failed(f"{name} did not report the expected version and commit. Check the file and try again.")
    with binary.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    return f"{actual}  sha256={digest}  {binary}"


def rex(lab, *args):
    lab.interrupt.check()
    return output(rex_command(lab, ["--timeout=5s", *args]), lab.env())


def session_name(args):
    return PACKAGE_SESSION if args.package_demo else SESSION


def capture(lab, args):
    return rex(lab, "capture", "-s", session_name(args), "--trim")


def require_fresh_capture(lab, args, marker, prompt):
    prior = capture(lab, args)
    if marker in prior or prompt in prior:
        raise Failed("the result or new prompt was already present before input")


def frame(lab, name, matches):
    due = time.monotonic() + 20
    while time_left(due) > 0:
        lab.interrupt.check()
        path = shot(lab, name, deadline=due)
        with path.open("rb") as png:
            header = png.read(24)
        if header[:8] != b"\x89PNG\r\n\x1a\n" or header[12:16] != b"IHDR":
            raise Failed("the screenshot is not a PNG")
        width, height = (int.from_bytes(header[i:i + 4], "big") for i in (16, 20))
        pixels = output(["convert", path, "-depth", "8", "rgb:-"], lab.env(), text=False,
                        timeout=time_left(due))
        if len(pixels) != width * height * 3:
            raise Failed("the screenshot did not decode to one RGB frame")
        screen = Screen(width, height, pixels)
        if matches(screen):
            return screen
    raise Failed("the terminal rows did not appear before the screenshot deadline")


def gui_prompt(lab, log, args, binary):
    with step(log, "The desktop client did not open. Check the display and the client logs."):
        if args.backend == "x11":
            x11_start(lab, None, "1280x800")
        else:
            from gnome import Gnome
            Gnome(lab, eval_timeout=TOOL_TIMEOUT).start("1400x900", setup_timeout=TOOL_TIMEOUT)
        lab.interrupt.check()
        gui_start(lab, str(binary), session_name(args), False, None, False, "off", api_revision=args.api_revision,
                  gnome_timeout=TOOL_TIMEOUT, font_timeout=TOOL_TIMEOUT, vulkan_driver=args.vulkan_driver,
                  legacy_title=True)
    with step(log, "The desktop client did not show the shell. See the lab screenshot and log."):
        before = frame(lab, "gui-before", Screen.terminal_origin)

    expr, nonce, result_color, prompt_color = gui_challenge(before)
    marker, prompt = f"GUI-{nonce}", f"GUI-NEXT-{nonce}$"
    command = (f"x={expr}; "
               r"printf '\033[30;48;2;%d;%d;%dm GUI-%d \033[0m\n' "
               '"$((70+x%151))" "$((70+x/151%151))" "$((70+x/22801%151))" "$x"; '
               r"PS1=$(printf '\033[30;48;2;%d;%d;%dm GUI-NEXT-%d$ \033[0m ' "
               '"$((220-x%151))" "$((220-x/151%151))" "$((220-x/22801%151))" "$x")')
    with step(log, "The desktop client did not show the command result and new prompt. See the lab screenshot and log."):
        require_fresh_capture(lab, args, marker, prompt)
        # Use one shell input line so an intermediate prompt and command echo cannot split the results.
        if args.package_demo:
            command = PACKAGE_COMMAND + command
        tokens = [f"text:{command}", "enter"]
        if args.record:
            # Include the paced X11 typing and leave time for the final frame.
            record(lab, "gui-input.mp4", 10, 30, None, ["sleep:0.4", *tokens], probe_timeout=TOOL_TIMEOUT)
        else:
            with backend(lab, gnome_timeout=TOOL_TIMEOUT) as display:
                display.run(tokens)
        origin = before.terminal_origin()
        frame(lab, "gui-after", lambda screen: screen.shows_prompt(
            origin, (result_color, len(marker)), (prompt_color, len(prompt))))
        verify_capture(lab, args, "gui", f" {marker}", f" {prompt}")
        lab.stop("gui")
    print("PASS: The desktop client showed the command result and returned to a prompt.")
    return prompt, nonce


def verify_capture(lab, args, name, marker, prompt):
    captured = capture(lab, args)
    (lab.dir / f"{name}-capture.txt").write_text(captured)
    lines = captured.splitlines()
    if args.package_demo:
        if lines[-3:] != [PACKAGE_RESULT, marker, prompt]:
            raise Failed("the server capture did not end with package ok, the computed result and the new prompt")
    else:
        lines = [line.strip() for line in lines]
        if (marker.strip(), prompt.strip()) not in zip(lines, lines[1:]):
            raise Failed("the server did not capture the computed result followed by the new prompt")


def tui_prompt(lab, log, args, binary, initial_prompt, gui_nonce):
    expr, nonce = challenge()
    while args.package_demo and nonce == gui_nonce:
        expr, nonce = challenge()
    command = rf"""printf 'TUI-%d\n' "{expr}"; PS1=$(printf 'NEXT-%d$ ' "{expr}")"""
    marker, prompt = f"TUI-{nonce}", f"NEXT-{nonce}$"
    if args.package_demo:
        command = PACKAGE_COMMAND + command
    typed = (command.encode() + b"\r").hex()
    tokens = [f"wait-grid:{initial_prompt}", f"bytes:{typed}", f"wait-grid-lines:{marker}\\n{prompt}",
              "detach", "wait-exit:0"]
    with step(log, "The terminal client did not show the command result and new prompt. See the lab grid and log."):
        require_fresh_capture(lab, args, marker, prompt)
        env = lab.env(TERM="xterm-256color", **api_revision_env(args.api_revision))
        status = drive([str(binary), "-S", f"unix://{lab.sock}", session_name(args)], env, tokens,
                       lab.dir / "tui", timeout=15, synthetic=True, grid_bin=args.grid_bin,
                       checkpoint=lab.interrupt.check)
        if status:
            raise Failed("the terminal grid did not show the result followed by the new prompt")
        verify_capture(lab, args, "tui", marker, prompt)
    print("PASS: The terminal client showed the command result and returned to a prompt.")


def fixture_path(lab, path):
    tools = lab.dir / "fixtures"
    tools.mkdir()
    for name in ("rex-gui", "rex-tui", "tailscale"):
        stub = tools / name
        stub.write_text(f"#!/bin/sh\nprintf '%s\\n' 'Installed prompt check: refusing PATH lookup of {name}' >&2\nexit 97\n")
        stub.chmod(0o700)
        preflight = subprocess.run([stub], env=lab.env(), stdin=subprocess.DEVNULL, capture_output=True, timeout=5)
        if preflight.returncode != 97:
            raise Failed(f"the {name} PATH guard did not return its expected status")
    os.environ["PATH"] = f"{tools}{os.pathsep}{path}"


def run(lab, args, gui, tui, fixture):
    status = 1
    try:
        path = os.environ.get("PATH", os.defpath)
        tmp = lab.dir.parent.parent
        os.environ.clear()
        os.environ.update(PATH=path, LANG="C.UTF-8", TMPDIR=str(tmp), HOME=str(lab.home),
                          FLATPAK_USER_DIR=str(lab.dir / "data" / "flatpak"))
        lab.make()
        with (lab.dir / "logs" / "installed-prompts.log").open("w", buffering=1) as log:
            with step(log, "Cannot run the PATH guards. Use an executable scratch directory."):
                fixture_path(lab, path)
            lab.interrupt.check()
            identity = [version(lab, log, binary, name, args.version, args.commit)
                        for binary, name in ((gui, "rex-gui"), (tui, "rex-tui"))]
            (lab.dir / "clients.txt").write_text("\n".join(identity) + "\n")
            print(f"PASS: Both clients reported version {args.version} and the expected commit.")
            with step(log, "The private shell did not start. Check the dedicated Rex fixture and lab log."):
                _server_start(lab, str(fixture))
                startup = r"printf '\033[30;48;2;37;211;157m Ready \033[0m\n'; "
                startup += 'PS1="$1" exec /bin/sh -i'
                session = session_name(args)
                print(rex(lab, "new", session, "-c", str(lab.home), "--", "/bin/sh", "-c",
                          startup, session, PROMPT), file=log)
            initial_prompt, gui_nonce = gui_prompt(lab, log, args, gui)
            tui_prompt(lab, log, args, tui, initial_prompt, gui_nonce)
            status = 0
    except Failed as reason:
        print(f"FAIL: {reason}", file=sys.stderr)
    except KeyboardInterrupt:
        pass
    finally:
        try:
            if not lab.cleanup():
                status = 1
        finally:
            print(f"Lab files: {lab.dir}")
    if lab.interrupt.signum is not None:
        print("FAIL: The prompt check was interrupted.", file=sys.stderr)
        return 128 + lab.interrupt.signum
    return status


def main():
    parser = argparse.ArgumentParser(prog="check-installed-prompts.sh",
                                     description="Check both installed clients against a private shell.")
    parser.add_argument("name", help="unused lab name")
    parser.add_argument("--gui", required=True, type=Path, help="absolute path to installed rex-gui")
    parser.add_argument("--tui", required=True, type=Path, help="absolute path to installed rex-tui")
    parser.add_argument("--grid-bin", required=True, type=Path, help="absolute path to the lab_grid example")
    parser.add_argument("--rex", required=True, type=Path, help="absolute path to a dedicated Rex fixture")
    parser.add_argument("--version", required=True, help="expected client version, X.Y.Z")
    parser.add_argument("--commit", required=True, help="expected full commit or the abbreviation printed by the clients")
    parser.add_argument("--backend", required=True, choices=("x11", "gnome"), help="private display backend")
    parser.add_argument("--api-revision", type=api_revision, help="cap the revision both clients offer")
    parser.add_argument("--vulkan-driver", type=Path, help="absolute driver manifest in the guest")
    parser.add_argument("--record", action="store_true", help="record the desktop input on X11")
    parser.add_argument("--package-demo", action="store_true",
                        help="check that each installed client prints package ok before its result (X11 only)")
    parser.add_argument("--gui-maps", action="store_true", help="sample the live GUI's /proc maps during the check")
    args = parser.parse_args()
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", args.name):
        parser.error("choose a lab name with letters, digits, hyphens or underscores")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", args.version) or not re.fullmatch(r"[0-9a-f]{7,40}", args.commit):
        parser.error("give a numeric X.Y.Z version and a lowercase commit of 7 to 40 hex digits")
    if args.record and args.backend != "x11":
        parser.error("recording is only available on X11")
    if args.package_demo and args.backend != "x11":
        parser.error("the package demo is only available on X11")
    if args.vulkan_driver and (not args.vulkan_driver.is_absolute() or not args.vulkan_driver.is_file()):
        parser.error("give the absolute path to a Vulkan driver manifest in the guest")
    try:
        gui = executable(args.gui, "rex-gui")
        tui = executable(args.tui, "rex-tui")
        args.grid_bin = executable(args.grid_bin, "lab_grid")
        fixture = executable(args.rex, "The Rex fixture")
        interrupt = Interrupt()
        lab = PromptLab(args.name, interrupt, args.gui_maps)
        directories = (lab.dir, os.environ.get("TMPDIR", ""), args.rex.parent, fixture.parent)
        if any(os.pathsep in str(path) for path in directories):
            raise Failed(f"Lab scratch and Rex fixture directories must not contain the PATH separator {os.pathsep!r}.")
        if is_installed_rex(fixture):
            raise Failed("The Rex fixture is the installed server. Supply a separate Rex binary for the lab.")
        prepare_private_directory(lab.dir.parent)
        prepare_private_directory(lab.dir.parent / ".locks")
        with lab.try_lock_name() as reserved:
            if not reserved or os.path.lexists(lab.dir):
                raise Failed("That lab already exists or is in use. Choose a fresh name.")
            for sig in SIGNALS:
                signal.signal(sig, interrupt.request)
            lab.dir.mkdir(mode=0o700)
            return run(lab, args, gui, tui, fixture)
    except Failed as reason:
        print(f"FAIL: {reason}", file=sys.stderr)
    except (OSError, ValueError, RuntimeError, SystemExit) as reason:
        print(f"FAIL: Could not run the private lab: {reason}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
