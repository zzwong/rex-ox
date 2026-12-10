#!/usr/bin/env -S python3 -I
"""Update rex-gui from About Rex Ox by pointer, between candidates from about_update_candidates.py.

usage: check_about_update.py NAME --rex REX --candidates DIR --tags A B [C] --evidence DIR

A and B are working candidates with different workspace versions. C's
clients report their version but never open. Without C, the check ends
after the restart into B, then confirms B with the store's recovery script:
use that for a B the release workflow built, whose helper only changes
production installs. For the full disk, the candidates' helper reads the
install's free space from a file the check writes, because an unprivileged
lab cannot mount a small filesystem that supports the installer's atomic
renames. A loopback stand-in serves the release listing and downloads on
the port the candidates' status helper was built with.

The steps: install A with the fixture installer, then from About check,
install and cancel mid-download, check again from a second instance during
an install (busy), install B, restart, keep, install C with an altered
archive (refused), install C on a full disk (refused), install C, restart
into it (it never opens), then Use previous version in the recovery window.
Each switch records /proc/PID/exe for rex-gui and the server, session and
shell PIDs with their start times. Sessions must survive every switch.
"""

import argparse
from contextlib import ExitStack, suppress
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True
KIT = Path(__file__).resolve().parent
SCRIPTS = KIT.parents[1] / "scripts"
sys.path[:0] = [str(KIT), str(SCRIPTS / "fixtures"), str(SCRIPTS)]

from core import Lab, is_installed_rex, prepare_private_directory  # noqa: E402
from lab import _down, _server_start, backend, gui_start, rex_command, shot, x11_start  # noqa: E402
from smoke import BoundsFile, Failed, Rect  # noqa: E402
from update_feed_fixture import Response, listing, recorder  # noqa: E402

SESSION = "about-update"
ABOUT = "About Rex Ox"
RECOVERY = "Rex Ox update"
STORE = ".rex-ox-releases-v1"
LATEST = ("api.github.com", "/repos/zzwong/rex-ox/releases/latest")
DOWNLOAD = "/zzwong/rex-ox/releases/download"
TIMEOUT = 30


def log(line):
    print(line, flush=True)


def start_tick(pid):
    return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19]


def exited(pid):
    # The lab started the first rex-gui, so it stays a zombie until the lab reaps it.
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] == "Z"
    except FileNotFoundError:
        return True


class Candidates:
    def __init__(self, root, tags):
        self.root = root
        self.state = json.loads((root / "candidates.json").read_text())
        self.arch = self.state["arch"]
        for tag in tags:
            if tag not in self.state["candidates"]:
                raise SystemExit(f"{tag} is not among the prepared candidates")

    def names(self, tag):
        base = f"rex-ox-{tag[1:]}-linux-{self.arch}"
        return f"{base}.tar.gz", f"{base}.manifest-v1.json", f"{base}.manifest-v1.json.sigstore.json"

    def files(self, tag):
        return {name: (self.root / "release" / tag / name).read_bytes() for name in self.names(tag)}


class Feed:
    """The listing and download stand-in. Only the socket differs from GitHub."""

    def __init__(self, server, candidates):
        self.server = server
        self.candidates = candidates

    def offer(self, tag, *, archive=None, seconds=0.0):
        tar, manifest, proof = self.candidates.names(tag)
        files = self.candidates.files(tag)
        body = files[tar] if archive is None else archive
        routes = {LATEST: listing(tag, [tar, manifest, proof])}
        for name in (manifest, proof):
            routes["github.com", f"{DOWNLOAD}/{tag}/{name}"] = Response(body=files[name])
        piece = 256 * 1024
        pause = seconds / max(1, len(body) // piece)
        routes["github.com", f"{DOWNLOAD}/{tag}/{tar}"] = Response(body=body, piece=piece, pause=pause)
        self.server.routes.clear()
        self.server.routes.update(routes)
        self.server.drain_requests()

    def archive_requested(self, tag):
        tar = self.candidates.names(tag)[0]
        return any(path.endswith(f"/{tag}/{tar}") for _, path, _, _ in list(self.server.requests))


class Check:
    def __init__(self, args):
        self.args = args
        self.lab = Lab(args.name)
        self.peer = Lab(f"{args.name}-peer")
        self.candidates = Candidates(args.candidates, args.tags)
        self.evidence = args.evidence
        self.stack = ExitStack()
        self.started = []  # rex-gui processes the lab does not record, started by an update restart

    # Setup.

    def install_env(self):
        lab = self.lab
        return {"PATH": f"{self.candidates.root / 'tools'}:{self.tools}:/usr/bin:/bin", "HOME": str(lab.home),
                "TMPDIR": str(lab.dir), "XDG_DATA_HOME": str(lab.dir / "data"),
                "XDG_CONFIG_HOME": str(lab.dir / "config"), "XDG_CACHE_HOME": str(lab.dir / "cache"),
                "XDG_STATE_HOME": str(lab.dir / "state"), "XDG_RUNTIME_DIR": str(lab.run),
                "REX_OX_BIN": str(self.bin)}

    def installer(self, *args):
        result = subprocess.run(["/bin/sh", self.candidates.root / "installer.sh", *args], env=self.install_env(),
                                capture_output=True, text=True, timeout=300)
        if result.returncode:
            raise Failed(f"installer {' '.join(args)} failed: {result.stderr.strip()}")
        return result.stdout

    def recovery(self, action):
        result = subprocess.run([self.bin / STORE / "recovery-v1.sh", action], env=self.install_env(),
                                capture_output=True, text=True, timeout=60)
        return result.returncode, result.stdout + result.stderr

    def free_space(self, size):
        """Have the candidates' helper see `size` bytes free for the install, or the real figure for None."""
        stand_in = self.candidates.root / "free-space-bytes"
        if size is None:
            stand_in.unlink(missing_ok=True)
        else:
            stand_in.write_text(str(size))

    def setup(self):
        lab = self.lab
        for each in (lab, self.peer):
            prepare_private_directory(each.dir.parent)
            if each.dir.exists():
                raise SystemExit(f"choose a fresh lab name; {each.dir} exists")
        self.stack.callback(self.remove)
        _server_start(lab, str(self.args.rex))
        self.stack.callback(self.teardown)
        lab.home.mkdir(parents=True, exist_ok=True)
        self.rex("new", SESSION, "-c", str(lab.home), "--", "/usr/bin/env", "PS1=lab$ ", "/bin/sh", "-i")
        x11_start(lab, None, "1280x800")
        self.display = self.stack.enter_context(backend(lab))
        self.stack.callback(self.display.release_held)
        self.tools = lab.dir / "gui-tools"
        self.tools.mkdir()
        cosign = shutil.which("cosign")
        if cosign is None:
            raise SystemExit("Put the pinned Cosign 3.1.6 on PATH; the helper and installer need it.")
        (self.tools / "cosign").symlink_to(Path(cosign).resolve())
        self.bin = lab.home / ".local/bin"
        self.free_space(None)
        self.stack.callback(self.free_space, None)
        self.bounds = BoundsFile(lab.dir / "bounds.jsonl")

    def rex(self, *args):
        result = subprocess.run(rex_command(self.lab, list(args)), env=self.lab.env(), capture_output=True,
                                text=True, timeout=20)
        if result.returncode:
            raise Failed(f"rex {' '.join(args)}: {result.stderr.strip()}")
        return result.stdout

    def teardown(self):
        for pid in self.started:
            with suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        for each in (self.peer, self.lab):
            if each.dir.is_dir():
                _down(each)

    def remove(self):
        if self.args.keep:
            return
        for each in (self.peer, self.lab):
            if each.dir.is_dir() and not each.leftovers():
                # The installed release directories are read-only.
                for directory, _, _ in os.walk(each.dir):
                    with suppress(OSError):
                        os.chmod(directory, 0o700)
                shutil.rmtree(each.dir)

    # Reading what changed.

    def selected(self):
        return os.readlink(self.bin / STORE / "current")

    def selected_payload(self):
        return Path(os.readlink(self.bin / STORE / self.selected() / "payload")).name

    def objects(self):
        return sorted(p.name for p in (self.bin / STORE).glob("object-*"))

    def gui_pid(self):
        """The rex-gui running from this install: the lab's, or one an update restart started."""
        store = str(self.bin / STORE)
        found = []
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit():
                continue
            with suppress(OSError):
                if os.readlink(entry / "exe").startswith(store) and entry.name != str(os.getpid()):
                    cmdline = (entry / "cmdline").read_bytes().split(b"\0")
                    if b"--internal-update-supervisor" not in cmdline:
                        found.append(int(entry.name))
        found = [pid for pid in found if self.environ_home(pid) == str(self.lab.home)]
        return found[0] if len(found) == 1 else None

    @staticmethod
    def environ_home(pid):
        with suppress(OSError):
            for item in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0"):
                if item.startswith(b"HOME="):
                    return item[5:].decode()
        return None

    def wait(self, what, read, timeout=TIMEOUT):
        deadline = time.monotonic() + timeout
        while True:
            value = read()
            if value:
                return value
            if time.monotonic() > deadline:
                raise Failed(f"no {what} within {timeout} s")
            time.sleep(0.2)

    def marker(self, label):
        self.display.run([f"text:printf 'about-%s-%s\\n' {label} \"$$\"", "enter"])

        def seen():
            text = self.rex("capture", "-s", SESSION, "--trim")
            lines = [line for line in text.splitlines() if line.startswith(f"about-{label}-")]
            return lines[-1] if lines else None

        return self.wait(f"the {label} marker in the session", seen)

    def snapshot(self, label):
        """Record the running rex-gui and that the server, session and shell are unchanged."""
        gui = self.wait("the running rex-gui", self.gui_pid)
        exe = os.readlink(f"/proc/{gui}/exe")
        self.focus_workspace()
        line = self.marker(label)
        shell = int(line.rsplit("-", 1)[1])
        server = json.loads((self.lab.dir / "lab.json").read_text())["procs"]["server"]["pid"]
        session = next(s["session_id"] for s in json.loads(self.rex("session", "list", "--json"))["sessions"]
                       if s["label"] == SESSION)
        facts = {"gui": gui, "exe": exe, "server": server, "server_start": start_tick(server), "session": session,
                 "shell": shell, "shell_start": start_tick(shell), "selected": self.selected()}
        log(f"{label}: rex-gui {gui} runs {Path(exe).relative_to(self.bin)}; server {server} (start {facts['server_start']}); "
            f"session {session}; shell {shell} (start {facts['shell_start']}); selected {facts['selected']}")
        if hasattr(self, "first"):
            same = {key: facts[key] for key in ("server", "server_start", "session", "shell", "shell_start")}
            if same != {key: self.first[key] for key in same}:
                raise Failed(f"the server, session or shell changed: {same} after {self.first}")
        else:
            self.first = facts
        return facts

    # Windows and the pointer.

    def window(self, title, timeout=TIMEOUT):
        def find():
            matches = [wid for wid, name in self.display.windows() if name == title]
            return matches[-1] if matches else None
        return self.wait(f"a {title!r} window", find, timeout)

    def focus_workspace(self):
        wid = self.wait("the workspace window", lambda: next(
            (wid for wid, name in self.display.windows() if name and name.startswith("Rex Ox")
             and name not in (ABOUT, RECOVERY)), None))
        self.display.activate(wid)

    def click(self, control, title=ABOUT, timeout=TIMEOUT):
        rect = self.bounds.wait_for(control, timeout)
        wid = self.window(title)
        x, y = self.display.window_place(wid)
        cx, cy = rect.center
        self.display.run([f"move:{x + cx},{y + cy}"])
        time.sleep(0.15)
        self.display.run(["click"])
        log(f"clicked {control}")

    def shot(self, name):
        shutil.copyfile(shot(self.lab, name), self.evidence / f"{name}.png")

    def open_about(self):
        self.focus_workspace()
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.display.run([f"text:{ABOUT}", "sleep:0.3"])
        rect = self.bounds.wait_for("palette-row-0")
        wid = self.wait("the workspace window", lambda: next(
            (wid for wid, name in self.display.windows() if name and name.startswith("Rex Ox")
             and name not in (ABOUT, RECOVERY)), None))
        x, y = self.display.window_place(wid)
        self.display.run([f"move:{x + rect.center[0]},{y + rect.center[1]}", "sleep:0.15", "click"])
        self.window(ABOUT)

    def close_about(self):
        self.display.activate(self.window(ABOUT))
        self.click("about-close")
        self.wait("About to close", lambda: all(name != ABOUT for _, name in self.display.windows()))

    def launch(self, bare=True):
        gui_start(self.lab, str(self.bin / "rex-gui"), None if bare else SESSION, False, None, bare, "off",
                  bounds=True, gui_path=self.tools)

    # The steps.

    def check_offer(self, feed, tag):
        """Check for updates and wait for the offer of `tag`, after its signed metadata was fetched."""
        self.click("about-check-updates")
        proof = self.candidates.names(tag)[2]
        self.wait("the signed metadata request", lambda: any(
            path.endswith(f"/{tag}/{proof}") for _, path, _, _ in list(feed.server.requests)), 60)
        self.bounds.wait_for("about-install-update", 60)

    def install(self):
        """Choose Install update and wait for it to finish: ready to restart, or back to a check."""
        self.click("about-install-update")
        self.bounds.wait_gone("about-install-update", 30)

        def finished():
            state = self.bounds.read()
            if "about-restart" in state:
                return "installed"
            if "about-check-updates" in state and "about-cancel-install" not in state:
                return "refused"
            return None

        return self.wait("the install to finish", finished, 180)

    def run(self):
        a, b, c = (*self.args.tags, None)[:3]
        feed = Feed(self.stack.enter_context(recorder(self.candidates.state["port"])), self.candidates)
        log(self.installer(a).strip())
        initial = self.selected()
        # The first launch names the session so a bare launch reopens it. A
        # restart is offered only to a copy started without arguments.
        self.launch(bare=False)
        self.lab.stop("gui")
        self.launch()
        before = self.snapshot("before")
        self.shot("01-running-a")

        # Check, install, and cancel while the archive downloads.
        feed.offer(b, seconds=60)
        self.open_about()
        self.check_offer(feed, b)
        self.shot("02-available")
        self.click("about-install-update")
        self.bounds.wait_for("about-cancel-install", 30)
        self.wait("the archive download to start", lambda: feed.archive_requested(b), 60)
        time.sleep(2)
        self.shot("03-downloading")
        self.click("about-cancel-install")
        self.wait("the install to stop", lambda: "about-cancel-install" not in self.bounds.read(), 60)
        if self.selected() != initial:
            raise Failed("Cancel install switched the install")
        self.shot("04-canceled")
        log(f"canceled: selected {self.selected()} is still {initial}")

        # A second instance checks while this one installs.
        feed.offer(b, seconds=45)
        self.check_offer(feed, b)
        self.click("about-install-update")
        self.wait("the archive download to start", lambda: feed.archive_requested(b), 60)
        self.contend()
        self.bounds.wait_for("about-restart", 180)
        if self.selected() == initial:
            raise Failed("the install finished without switching")
        running = os.readlink(f"/proc/{before['gui']}/exe")
        if running != before["exe"]:
            raise Failed(f"the running rex-gui changed to {running} before the restart")
        self.shot("06-ready-to-restart")

        # Restart into B, then keep it.
        after_b = self.restart("after-restart-b")
        if after_b["exe"] == before["exe"]:
            raise Failed("the restart reopened the earlier rex-gui")
        if c is None:
            code, output = self.recovery("--confirm")
            log(f"recovery --confirm ({code}): {output.strip()}")
            log("PASS: check, cancel, busy, install and restart kept the same server, session and shell.")
            return
        self.open_about()
        self.click("about-keep-version")
        self.bounds.wait_gone("about-keep-version", 60)
        code, output = self.recovery("--status")
        log(f"recovery --status after keep ({code}): {output.strip()}")
        self.shot("08-kept")
        kept = self.selected()
        kept_payload = self.selected_payload()

        # An archive that does not match its signed manifest is refused.
        tar = self.candidates.names(c)[0]
        altered = bytearray(self.candidates.files(c)[tar])
        altered[len(altered) // 2] ^= 0xff
        feed.offer(c, archive=bytes(altered))
        self.check_offer(feed, c)
        if self.install() != "refused" or self.selected() != kept:
            raise Failed("an altered archive was installed")
        self.shot("09-altered-refused")
        log(f"altered archive refused: selected {self.selected()}")

        # A full disk is refused before the download.
        self.free_space(1024 * 1024)
        feed.offer(c)
        self.check_offer(feed, c)
        if self.install() != "refused" or self.selected() != kept:
            raise Failed("an install on a full disk switched the install")
        self.shot("10-disk-full")
        self.free_space(None)
        log(f"full disk refused: selected {self.selected()}; archive requested: {feed.archive_requested(c)}")

        # C installs, but its rex-gui never opens.
        feed.offer(c, seconds=5)
        self.check_offer(feed, c)
        if self.install() != "installed":
            raise Failed(f"{c} did not install")
        self.shot("11-c-ready")
        self.restart_into_broken()
        after = self.snapshot("after-previous-version")
        if after["exe"] != after_b["exe"]:
            raise Failed(f"Use previous version opened {after['exe']}, not {after_b['exe']}")
        # A rollback selects a new view of the kept release's files.
        if self.selected_payload() != kept_payload:
            raise Failed("Use previous version did not select the kept release")
        self.shot("13-previous-version")
        code, output = self.recovery("--status")
        log(f"recovery --status at the end ({code}): {output.strip()}")
        log("PASS: check, cancel, busy, install, restart, keep, altered archive, full disk, failed restart and "
            "Use previous version kept the same server, session and shell.")

    def contend(self):
        """A second copy of the same install opens About while the first installs, and is told it is busy."""
        peer = self.peer
        _server_start(peer, str(self.args.rex))
        x11_start(peer, None, "1280x800")
        subprocess.run(rex_command(peer, ["new", "peer", "-c", str(peer.home)]), env=peer.env(), check=True,
                       capture_output=True, timeout=20)
        bounds = BoundsFile(peer.dir / "bounds.jsonl")
        # The install is identified by its bin and data directories, so the
        # second copy runs as the same user would: same home, data, state and
        # cache, on its own display and server.
        lab = self.lab
        same_user = {"HOME": lab.home, "XDG_DATA_HOME": lab.dir / "data", "XDG_STATE_HOME": lab.dir / "state",
                     "XDG_CACHE_HOME": lab.dir / "cache"}
        gui_start(peer, str(self.bin / "rex-gui"), "peer", False, None, False, "off", bounds=True,
                  gui_path=self.tools, user_dirs=same_user)
        with backend(peer) as display:
            wid = next(wid for wid, name in display.windows() if name and name.startswith("Rex Ox"))
            display.activate(wid)
            display.run(["ctrl+shift+p"])
            bounds.wait_for("palette")
            display.run([f"text:{ABOUT}", "sleep:0.3"])
            rect = bounds.wait_for("palette-row-0")
            x, y = display.window_place(wid)
            display.run([f"move:{x + rect.center[0]},{y + rect.center[1]}", "sleep:0.15", "click"])
            about = self.wait("the peer's About window", lambda: next(
                (wid for wid, name in display.windows() if name == ABOUT), None))
            # While the first copy changes the install, the status read says
            # another update is running and About offers no check. If the read
            # landed between the install's steps, a check is offered instead
            # and must answer that another update is running.
            deadline = time.monotonic() + 10
            while "about-check-updates" not in bounds.read() and time.monotonic() < deadline:
                time.sleep(0.2)
            rect = bounds.read().get("about-check-updates")
            if rect:
                x, y = display.window_place(about)
                display.run([f"move:{x + rect.center[0]},{y + rect.center[1]}", "sleep:0.15", "click"])
                time.sleep(3)
            if "about-install-update" in bounds.read():
                raise Failed("the second instance was offered an install while another ran")
            path = shot(peer, "05-second-instance-busy")
            shutil.copyfile(path, self.evidence / "05-second-instance-busy.png")
        how = "its check was answered" if rect else "About offered no check"
        log(f"second instance: {how}, and no install was offered while the first installs")
        _down(peer)

    def restart(self, label):
        old = self.wait("the running rex-gui", self.gui_pid)
        # The restarted window opens its own bounds file at this path.
        self.click("about-restart")
        self.click("about-restart-confirm")
        self.bounds.path.rename(self.bounds.path.with_name(f"bounds-{label}-before.jsonl"))
        self.bounds = BoundsFile(self.lab.dir / "bounds.jsonl")
        self.wait("the earlier rex-gui to exit", lambda: exited(old), 60)
        pid = self.wait("the restarted rex-gui", self.gui_pid, 60)
        self.started.append(pid)
        self.bounds.wait_for("toolbar-new-tab", 60)
        time.sleep(2)
        facts = self.snapshot(label)
        self.shot(f"07-{label}")
        return facts

    def restart_into_broken(self):
        old = self.wait("the running rex-gui", self.gui_pid)
        self.click("about-restart")
        self.click("about-restart-confirm")
        self.bounds.path.rename(self.bounds.path.with_name("bounds-broken-before.jsonl"))
        self.bounds = BoundsFile(self.lab.dir / "bounds.jsonl")
        self.wait("the earlier rex-gui to exit", lambda: exited(old), 60)
        self.window(RECOVERY, 60)
        self.shot("12-restart-failed")
        self.click("recovery-previous", RECOVERY, 30)
        pid = self.wait("the earlier rex-gui to reopen", self.gui_pid, 60)
        self.started.append(pid)
        self.bounds.wait_for("toolbar-new-tab", 60)
        time.sleep(2)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("name", help="a fresh lab name; NAME-peer is used for the second instance")
    parser.add_argument("--rex", type=Path, required=True, help="a dedicated lab server binary")
    parser.add_argument("--candidates", type=Path, required=True, help="the directory about_update_candidates.py made")
    parser.add_argument("--tags", nargs="+", required=True, metavar="TAG", help="A B, or A B C")
    parser.add_argument("--evidence", type=Path, required=True, help="a private directory for screenshots")
    parser.add_argument("--keep", action="store_true", help="leave the stopped labs on disk to inspect")
    args = parser.parse_args()
    if not os.environ.get("TMPDIR") or os.environ["TMPDIR"].startswith("/tmp"):
        raise SystemExit("Set TMPDIR to a private directory outside /tmp.")
    if not all(p.is_absolute() for p in (args.rex, args.candidates, args.evidence)):
        raise SystemExit("Use absolute paths.")
    if not args.rex.is_file() or is_installed_rex(args.rex):
        raise SystemExit("Supply a dedicated local lab server, not the installed server.")
    if len(args.tags) not in (2, 3):
        raise SystemExit("Give two or three candidate tags.")
    args.evidence.mkdir(mode=0o700, parents=True, exist_ok=True)
    check = Check(args)
    with check.stack:
        try:
            check.setup()
            check.run()
        except Failed as failure:
            with suppress(Exception):
                check.shot("failure")
            log(f"FAIL: {failure}")
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
