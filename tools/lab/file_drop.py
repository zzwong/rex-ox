#!/usr/bin/env -S python3 -I -B
"""Drop synthetic files onto an unfocused pane using native desktop drag events."""

import argparse
import base64
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import lab as kit
from core import Lab, is_installed_rex, prepare_private_directory
from gnome import Gnome
from smoke import Failed, Smoke, tailscale_fixture

SOURCE_TITLE = "File Drop Source"
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aUuoAAAAASUVORK5CYII="
)
READER = """import os, signal, sys, termios, tty
def shell(*_):
    termios.tcsetattr(0, termios.TCSANOW, cooked)
    os.write(1, b'\\x1b[2J\\x1b[H')
    os.execvpe('bash', ['bash', '--noprofile', '--norc', '-i'], {**os.environ, 'PS1': 'lab $ '})
signal.signal(signal.SIGUSR1, lambda *_: os.write(1, b'\\x1b[?2004h'))
signal.signal(signal.SIGUSR2, shell)
with open(sys.argv[1], 'wb', buffering=0) as log:
    cooked = termios.tcgetattr(0)
    with open(sys.argv[1] + '.pid', 'w') as pid:
        pid.write(str(os.getpid()))
    tty.setraw(0)
    log.write(b'ready\\n')
    os.write(1, sys.argv[2].encode() + b'\\r\\n\\r\\n')
    while chunk := os.read(0, 4096):
        log.write(chunk)
        os.write(1, chunk)
"""


# The outline's blue over the light theme's background.
OUTLINE = "#80b2fa"
# From this revision rex-gui asks the pane's terminal to copy a drop on a remote pane.
TERMINAL_DROP = 51


def typed(paths):
    """The text Rex Ox types for these paths."""
    return "".join(re.sub(r"([\x20-\x7e])", lambda c: c[0] if re.match(r"[\w/.,:@%+-]", c[0]) else "\\" + c[0], str(p)) + " "
                   for p in paths).encode()


def contents(path):
    """A file's bytes, or those of every file in a folder."""
    if not path.is_dir():
        return path.read_bytes()
    return {str(p.relative_to(path)): p.read_bytes() if p.is_file() else None for p in path.rglob("*")}


def require(condition, message):
    if not condition:
        raise Failed(message)


class Panes(Smoke):
    def __init__(self, lab, args, label):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.api_revision, legacy_title=args.baseline)
        self.revision = args.revision
        self.SESSION = label
        self.left = lab.dir / "left.input"
        self.right = lab.dir / "right.input"
        self.cwd = lab.home / "work"

    def seed(self):
        kit._server_start(self.lab, self.rex)
        kit.relay_start(self.lab, audit_resume=True)
        self.cwd.mkdir()

        def reader(log, caption):
            return ["--", sys.executable, "-I", "-B", "-c", READER, str(log), caption]

        options = ["--shell=none", "-c", str(self.cwd)]
        self.cli(["new", self.SESSION, *options, *reader(self.left, "Focused pane: should stay empty")])
        focus = self.focused_block()
        self.cli(["split", "-s", self.SESSION, "--focus=false", *options,
                  *reader(self.right, "Drop target: waiting for file paths")])
        require(len(self.pane_ids()) == 2, "expected two terminal panes")
        self.focus = focus
        self.wait_for("two raw PTY readers", lambda: all(
            path.exists() and path.read_bytes() == b"ready\n" for path in (self.left, self.right)))

    def upload_requests(self):
        trace = (self.lab.dir / "logs" / "relay.log").read_text()
        return tuple(trace.count(f"control up request com.superlogical.{method} block=")
                     for method in ("terminal.upload_begin", "fs.upload_begin", "terminal.drop"))

    def signal_target(self, number):
        os.kill(int(Path(f"{self.right}.pid").read_text()), number)
        time.sleep(0.5)

    def uploads(self):
        return set((self.lab.dir / "server-state" / "uploads").rglob("*"))

    def snapshot(self):
        return (self.left.read_bytes(), self.right.read_bytes()), self.upload_requests()

    def untouched(self):
        require(self.left.read_bytes() == b"ready\n", "a drop reached the focused pane")
        require(self.focused_block() == self.focus, "a drop changed server focus")

    def wait_for_gui(self, window, *, relay=True):
        window.bounds.wait_for("toolbar-new-tab")
        self.wait_for("the GUI to attach", lambda: self.attached_session() == self.session_id())
        if not relay:
            print(f"Workspace attached to {self.SESSION} on the server's own socket")
            return
        log = self.lab.dir / "logs" / "relay.log"

        def workspace_revision():
            trace = log.read_text()
            for connection in re.findall(r"conn (\d+) control up request session\.attach block=-", trace):
                if f"conn {connection} control down welcome r{self.revision}\n" in trace:
                    return True
            return False

        self.wait_for(f"workspace connection at r{self.revision}", workspace_revision)
        print(f"Workspace attached to {self.SESSION} at r{self.revision}")


class Drops:
    def __init__(self, local, remote, args):
        self.local, self.remote, self.args = local, remote, args
        self.selection = local.lab.dir / "selection.uris"
        self.offers = local.lab.dir / "logs" / "drag-source.log"

    def open(self):
        local, remote = self.local, self.remote
        if local.backend == "gnome":
            Gnome(local.lab).start("1400x900")
        else:
            kit.x11_start(local.lab, None, "1280x800")
        local.display = local.display_connection.enter_context(kit.backend(local.lab))
        if local.backend == "x11":
            local.display_connection.callback(local.display.release_held)
        local.gui_path = tailscale_fixture(local.lab.dir)
        local.open_gui({
            "toolbar_layout": "left", "sidebar_width": 230,
            "remote_hosts": [{"id": "drop-remote", "name": "Remote Lab", "address": kit.endpoint(remote.lab, True)}],
        }, relay=self.args.baseline, relay_as_local=self.args.baseline)
        local.wait_for_gui(local, relay=self.args.baseline)
        gui = local.rex_window()
        env = local.lab.env(**kit.display_env(local.lab), GDK_BACKEND="wayland" if local.backend == "gnome" else "x11",
                            GTK_A11Y="none", GSETTINGS_BACKEND="memory")
        self.source_process = local.lab.spawn(
            "drag-source", ["gjs", str(HERE / "file_drop_source.js"), str(self.selection)], env)
        self.source = local.display.wait_for_window(SOURCE_TITLE, self.source_process.pid)
        if local.backend == "gnome":
            clients = local.display.result("JSON.stringify(global.get_window_actors().map(a => a.meta_window)"
                                           ".filter(w => w.get_client_type() === imports.gi.Meta.WindowClientType.WAYLAND)"
                                           ".map(w => w.get_id()))")
            require(gui in clients and self.source in clients,
                    "the drag source and Rex must both be native Wayland windows")
            local.display.eval("global.get_window_actors().map(a => a.meta_window)"
                               f".find(w => w.get_id() === {gui}).move_resize_frame(true, 260, 70, 1110, 770); true")
            local.display.eval("global.get_window_actors().map(a => a.meta_window)"
                               f".find(w => w.get_id() === {self.source}).move_frame(true, 24, 260); true")
        else:
            local.display.resize_window(gui, 258, 50, 980, 700)
            local.display.resize_window(self.source, 24, 260, 200, 100)
        time.sleep(0.4)
        x, y, self.width, self.height = self.rect(gui)
        local.place = (x, y)
        sx, sy, sw, sh = self.rect(self.source)
        require(sx + sw < x, "the drag source overlaps Rex; use a larger lab display")
        self.start = (sx + sw // 2, sy + sh // 2)
        self.entry = (x + self.width * 2 // 5, y + self.height // 2)
        self.finish = (x + self.width * 4 // 5, y + self.height // 2)
        local.display.activate(gui)

    def rect(self, window):
        display = self.local.display
        if self.local.backend == "gnome":
            return display.window_buffer_rect(window)
        return (*display.window_place(window), *display.window_size(window))

    def drag(self, paths):
        self.selection.write_bytes(("\r\n".join(path.as_uri() for path in paths) + "\r\n").encode())
        local = self.local
        before = self.offers.read_text().splitlines().count("offer")
        local.display.activate(self.source)
        sx, sy = self.start
        ex, ey = self.entry
        tx, ty = self.finish
        local.keys(f"move:{sx},{sy}", f"move:{sx},{sy}", "press:1", f"move:{sx+35},{sy}", "sleep:0.25",
                   f"move:{ex},{ey}", "sleep:0.25", f"move:{tx},{ty}", "sleep:0.25",
                   f"move:{tx+10},{ty}", "sleep:0.25", "release:1")
        local.wait_for("one native GTK offer", lambda: self.offers.read_text().splitlines().count("offer") == before + 1)

    def select_remote(self):
        remote = self.remote
        sock = str(remote.lab.relay_sock)
        self.local.click_tab_row(remote.session_id(), remote.active_tab(), host=f"host:{len(sock.encode())}:{sock}:",
                                 log=remote.lab.dir / "logs" / "relay.log")
        remote.wait_for_gui(self.local)

    def delayed_x11(self, path, switch):
        local = self.local
        source = local.lab.dir / "xdnd-source"
        if not source.exists():
            subprocess.run(["cc", "-Wall", "-Wextra", "-Werror", str(HERE / "file_drop_x11.c"),
                            "-o", str(source), "-lX11"], check=True)
        gate = local.lab.dir / "selection-gate"
        gate.unlink(missing_ok=True)
        log = local.lab.dir / "logs" / "xdnd-source.log"
        log.unlink(missing_ok=True)
        drag = local.lab.spawn("xdnd-source", [str(source), str(local.rex_window()), *map(str, self.finish),
                                             str(gate), path.as_uri() + "\r\n"],
                               local.lab.env(**kit.display_env(local.lab)))
        local.wait_for("drop event with the file list held", lambda: log.exists() and "holding file list" in log.read_text())
        if switch:
            self.select_remote()
        gate.touch()
        require(drag.wait(timeout=5) == 0, "X11 did not finish the drop after receiving the file list")
        local.lab.forget("xdnd-source", drag.pid)

    def delayed_wayland(self, path, switch):
        self.selection.write_text(path.as_uri() + "\r\n")
        local = self.local
        before = self.offers.read_text().splitlines().count("drag-begin")
        local.display.activate(self.source)
        sx, sy = self.start
        tx, ty = self.finish
        local.keys(f"move:{sx},{sy}", f"move:{sx},{sy}", "press:1", f"move:{sx+35},{sy}")
        local.wait_for("Wayland drag started over the source",
                       lambda: self.offers.read_text().splitlines().count("drag-begin") == before + 1)
        # Let GTK start the drag, then hold the file list by pausing the source
        # before the pointer reaches the target.
        time.sleep(0.15)
        self.source_process.send_signal(signal.SIGSTOP)
        try:
            local.keys(f"move:{tx},{ty}", "sleep:0.25", f"move:{tx+10},{ty}", "sleep:0.25", "release:1")
            if switch:
                self.select_remote()
        finally:
            self.source_process.send_signal(signal.SIGCONT)
        local.wait_for("Wayland source finished the drop",
                       lambda: self.offers.read_text().splitlines().count("drag-end") == before + 1)

    def snapshots(self):
        return self.local.snapshot(), self.remote.snapshot()

    def delayed(self, path, *, switch):
        self.local.bounds.wait_gone("toast")
        before = self.snapshots()
        drag = self.delayed_x11 if self.local.backend == "x11" else self.delayed_wayland
        if not switch:
            self.originals("late-list", [path], drag=lambda _: drag(path, False))
            require(self.remote.snapshot() == before[1], "late file list reserved an upload or reached the other host")
            return
        drag(path, True)

        def refused():
            state = self.local.bounds.read()
            require("palette" not in state, "late selection opened a confirmation")
            require(self.snapshots() == before, "late selection reserved an upload or reached a terminal")
            return "toast" in state

        self.local.wait_for("a notice rejecting the late file list", refused)
        time.sleep(0.35)
        for pane in (self.local, self.remote):
            pane.untouched()
        refused()
        print("PASS delayed file list with host switch: toast, no upload or input")

    def shot(self, name):
        image = kit.shot(self.local.lab, name)
        shutil.copyfile(image, self.args.evidence / f"{self.local.lab.name}-{name}.png")

    def record(self):
        local = self.local
        d = local.lab.load()["display"]
        out = local.lab.dir / "drop.mp4"
        p = local.lab.spawn("drop-clip", [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-nostdin", "-f", "x11grab", "-framerate", "20",
            "-video_size", d["size"], "-draw_mouse", "1", "-i", d["name"], "-an", "-t", "4",
            "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", str(out),
        ], local.lab.env(**kit.display_env(local.lab)))
        time.sleep(0.6)
        return p, out

    def originals(self, label, paths, *, drag=None, bracketed=False):
        """A drop on the server's own socket types the paths of the files themselves."""
        local = self.local
        self.local.bounds.wait_gone("toast")
        offset, uploads, remote = len(local.right.read_bytes()), local.uploads(), self.remote.snapshot()
        text = typed(paths)
        if bracketed:
            text = b"\x1b[200~" + text + b"\x1b[201~"
        (drag or self.drag)(paths)
        local.wait_for("the original paths in the target PTY", lambda: len(local.right.read_bytes()) >= offset + len(text))
        time.sleep(0.35)
        require(local.right.read_bytes()[offset:] == text, "expected the original paths in one paste and no Enter")
        require(local.uploads() == uploads, "a drop on the server's own machine copied a file")
        require(not {"palette", "toast"} & self.local.bounds.read().keys(), "a drop on this machine asked or warned")
        require(self.remote.snapshot() == remote, "a drop on this machine reached the other server")
        local.untouched()
        self.shot(label)
        print(f"PASS {label}: {len(paths)} original paths in one paste, no copy, no Enter")

    def prompt(self, host, label, paths, expected=None):
        """Runs a command with the dropped paths, and compares what the shell read."""
        log = host.right.read_bytes()
        pane = next(block for block in host.pane_ids() if block != host.focus)
        send = ["send", "-s", host.SESSION, "-b", pane]
        out = host.lab.dir / f"{label}.args"
        last = paths[-1].name.replace(" ", "\\ ")

        def shown():
            # A path wraps at the pane's edge.
            return host.cli(["capture", "-s", host.SESSION, "-b", pane]).replace("\n", "").count(last)

        host.cli([*send, "printf '%s\\0' "])
        before = shown()
        self.drag(paths)
        self.local.wait_for("the paths at the prompt", lambda: shown() > before)
        require(not out.exists(), "a drop pressed Enter")
        self.shot(label)
        host.cli([*send, f"> {out}\r"])
        self.local.wait_for("the shell to run the command",
                            lambda: out.exists() and out.read_bytes().count(b"\0") >= len(paths))
        read = [Path(os.fsdecode(path)) for path in out.read_bytes().split(b"\0")[:-1]]
        if expected is not None:
            require(out.read_bytes() == b"".join(os.fsencode(p) + b"\0" for p in expected), "the shell read different paths")
        require(host.right.read_bytes() == log and host.focused_block() == host.focus, "a drop moved the focus")
        print(f"PASS {label}: Bash read {len(paths)} paths")
        return read

    def outline(self, label):
        """How many pixels of the right pane have the outline's color."""
        x, y = self.local.place
        image = kit.shot(self.local.lab, label)
        area = f"{self.width // 2}x{self.height}+{x + self.width // 2}+{y}"
        count = subprocess.run(["magick", str(image), "-crop", area, "+repage", "-alpha", "off", "-fuzz", "3%",
                                "-fill", "black", "+opaque", OUTLINE, "-fill", "white", "-opaque", OUTLINE,
                                "-format", "%[fx:round(mean*w*h)]", "info:"], check=True, capture_output=True, text=True)
        shutil.copyfile(image, self.args.evidence / f"{self.local.lab.name}-{label}.png")
        return int(count.stdout)

    def hover(self, paths):
        """The outline follows a held drag, and goes when the drag leaves, is cancelled or ends elsewhere."""
        local = self.local
        self.selection.write_bytes(("\r\n".join(path.as_uri() for path in paths) + "\r\n").encode())
        before = self.snapshots()
        (sx, sy), (ex, ey), (tx, ty) = self.start, self.entry, self.finish
        plain = self.outline("outline-before")
        local.display.activate(self.source)
        lift = [f"move:{sx},{sy}", f"move:{sx},{sy}", "press:1", f"move:{sx+35},{sy}", "sleep:0.25"]
        over = [f"move:{ex},{ey}", "sleep:0.25", f"move:{tx},{ty}", "sleep:0.25", f"move:{tx+10},{ty}", "sleep:0.4"]
        away = [f"move:{sx},{sy+80}", "sleep:0.4"]

        def shown(label, wanted):
            extra = self.outline(label) - plain
            require((extra > self.height) if wanted else (extra < 50),
                    f"{label}: {extra} outline pixels, expected {'an outline' if wanted else 'none'}")

        local.keys(*lift, *over)
        shown("outline-over", True)
        local.keys(*away)
        shown("outline-left", False)
        local.keys(*over)
        shown("outline-back", True)
        if local.backend == "gnome":
            local.keys("Escape", "sleep:0.4")
            shown("outline-escape", False)
        else:
            # GTK 4 ignores Escape during an X11 drag without a window manager.
            local.keys(*away)
        local.keys("release:1", "sleep:0.4")
        local.keys(*lift, *over, *away, "release:1", "sleep:0.4")
        shown("outline-outside", False)
        require(self.snapshots() == before, "a cancelled drag sent something")
        cleared = "leaving, Escape" if local.backend == "gnome" else "leaving"
        print(f"PASS outline: shown over the pane, gone after {cleared} and a release outside")

    def files(self, pane, label, paths, *, record=False, drag=None):
        self.local.bounds.wait_gone("toast")
        offset = len(pane.right.read_bytes())
        before = pane.upload_requests()
        if record:
            clip, video = self.record()
        (drag or self.drag)(paths)
        source_names = [p.name for p in paths]

        def delivery():
            data = pane.right.read_bytes()[offset:]
            if not data.endswith(b" "):
                return None
            try:
                names = shlex.split(data.decode())
            except (UnicodeError, ValueError):
                return None
            return data if len(names) >= len(paths) else None

        received = self.local.wait_for("the dropped paths in the target PTY", delivery)
        uploaded = [Path(name) for name in shlex.split(received.decode())]
        require([p.name for p in uploaded] == source_names, "wrong name order or duplicate paths")
        expected = " ".join(str(p).replace(" ", "\\ ") for p in uploaded) + " "
        require(received == expected.encode(), "expected escaped paths, one trailing space and no Enter")
        for dst, src in zip(uploaded, paths, strict=True):
            require(dst.is_relative_to(pane.lab.dir / "server-state" / "uploads"),
                    "a path did not come from the intended lab server")
            require(contents(dst) == contents(src), "the server's copy differs from the source")
        time.sleep(0.35)
        require(pane.right.read_bytes()[offset:] == received, "extra input after the drop")
        require(not {"palette", "transfer", "toast"} & self.local.bounds.read().keys(),
                "a finished drop left a question, a card or a notice")
        sent = tuple(now - then for then, now in zip(before, pane.upload_requests(), strict=True))
        require(sent == ((0, 0, 1) if pane.revision >= TERMINAL_DROP else (len(paths), 0, 0)), f"requests sent: {sent}")
        pane.untouched()
        self.shot(label)
        if record:
            require(clip.wait(timeout=8) == 0, "X11 recording failed")
            self.local.lab.forget("drop-clip", clip.pid)
            shutil.copyfile(video, self.args.evidence / f"{self.local.lab.name}-drop.mp4")
        print(f"PASS {label}: {len(paths)} exact paths, ordered bytes, one trailing space, no Enter or confirmation")

    def slow(self, pane, label, paths, *, meanwhile=None, cancel=False):
        """Holds a copy back until its card shows, then lets it finish or cancels it.

        A file dropped meanwhile must be uploaded without waiting for the copy."""
        local, offset = self.local, len(pane.right.read_bytes())
        kit.relay_settings(pane.lab, rate_kib=512, only="data")
        self.drag(paths)
        local.bounds.wait_for("transfer-cancel")
        time.sleep(1)
        self.shot(label)
        require(pane.right.read_bytes()[offset:] == b"", "a path was typed before everything arrived")
        if meanwhile:
            before = pane.upload_requests()
            self.drag([meanwhile])
            uploaded = typed([meanwhile.name])
            local.wait_for("the file dropped meanwhile", lambda: pane.right.read_bytes()[offset:].endswith(b"/" + uploaded))
            require(pane.upload_requests() == (before[0] + 1, *before[1:]), "the second drop wasn't one upload")
            require("transfer-cancel" in local.bounds.read(), "the copy ended before the second drop")
            offset = len(pane.right.read_bytes())
        if cancel:
            local.click("transfer-cancel")
            local.bounds.wait_for("transfer-close")
        kit.relay_settings(pane.lab, rate_kib=0, only="data")
        if cancel:
            time.sleep(1.5)
            require(pane.right.read_bytes()[offset:] == b"", "a cancelled drop typed a path")
            self.shot(f"{label}-ended")
            self.close_card()
        else:
            local.wait_for("the dropped paths", lambda: pane.right.read_bytes()[offset:].count(b" ") >= len(paths))
            local.bounds.wait_gone("transfer")
        pane.untouched()
        ended = "nothing typed after Cancel" if cancel else "paths typed only at the end, and the card went"
        print(f"PASS {label}: {ended}")

    def close_card(self):
        self.local.display.activate(self.local.rex_window())
        self.local.click("transfer-close")
        self.local.bounds.wait_gone("transfer")

    def terminal_drops(self, pane, note, folder, limit):
        """Folders, mixes and many files on a remote pane, in a program and at a prompt."""
        self.files(pane, "remote-folder", [folder])
        self.files(pane, "remote-mixed", [note, folder])
        self.files(pane, "remote-many", limit)
        large = note.with_name("sample project")
        large.mkdir()
        for part in range(8):
            (large / f"part{part}.bin").write_bytes(os.urandom(1 << 20))
        self.slow(pane, "remote-slow", [large], meanwhile=note)
        self.slow(pane, "remote-cancel", [large], cancel=True)
        require(not list(pane.cwd.iterdir()), "a drop on a program wrote in the shell's folder")

        pane.signal_target(signal.SIGUSR2)
        for label, taken in (("remote-prompt", ""), ("remote-prompt-taken", " 2")):
            names = [f"sample notes{taken}.txt", f"{folder.name}{taken}"]
            read = self.prompt(pane, label, [note, folder])
            require([p.name for p in read] == names, f"the shell read {read}")
            require(all(contents(pane.cwd / name) == contents(src) for name, src in zip(names, (note, folder), strict=True)),
                    "the copy in the shell's folder differs from the source")

        # Rex can't copy into this folder. A file falls back to the upload, and a folder can't.
        pane.cwd.chmod(0o555)
        try:
            (stored,) = self.prompt(pane, "remote-refused-file", [note])
            require(stored.is_relative_to(pane.lab.dir / "server-state" / "uploads"), f"the file went to {stored}")
            require(contents(stored) == contents(note), "the uploaded file differs from the source")
            before = self.snapshots()
            self.drag([folder])
            self.local.bounds.wait_for("transfer-close")
            self.shot("remote-refused-folder")
            require([a[:2] for _, a in self.snapshots()] == [b[:2] for _, b in before], "a refused folder was uploaded")
            self.close_card()
        finally:
            pane.cwd.chmod(0o755)
        print("PASS remote refusals: the file was uploaded, and the folder's card gave the reason")

    def confirmation(self, pane, label, paths):
        self.local.bounds.wait_gone("toast")
        before = self.snapshots()
        self.drag(paths)
        self.local.bounds.wait_for("palette-row-1")
        require(self.snapshots() == before and not list(pane.cwd.iterdir()),
                "a drop uploaded, copied or typed before confirmation")
        pane.untouched()
        self.shot(label)
        self.local.display.activate(self.local.rex_window())
        self.local.click("palette-row-0")
        self.local.bounds.wait_gone("palette")
        time.sleep(0.35)
        require(self.snapshots() == before and not list(pane.cwd.iterdir()),
                "cancelling the confirmation uploaded, copied or typed files")
        for target in (self.local, self.remote):
            target.untouched()
        print(f"PASS {label}: no upload or input on either server before confirmation or after Cancel")

    def rejected(self, pane, label, paths):
        self.local.bounds.wait_gone("toast")
        before = self.snapshots()
        uploads = pane.lab.dir / "server-state" / "uploads"
        published = set(uploads.rglob("*"))
        self.drag(paths)
        self.local.bounds.wait_for("toast")
        require("palette" not in self.local.bounds.read(), "a refused drop opened a confirmation")
        require(self.snapshots() == before and set(uploads.rglob("*")) == published and not list(pane.cwd.iterdir()),
                "a refused drop uploaded, copied or typed files")
        pane.untouched()
        self.shot(label)
        print(f"PASS {label}: toast with no copy or input")

    def run(self):
        self.open()
        local, remote = self.local, self.remote
        files = local.lab.dir / "files"
        files.mkdir()
        png = files / "sample.png"
        png.write_bytes(PNG)
        note = files / "sample notes.txt"
        note.write_text("Synthetic note\n")
        data = files / "sample.bin"
        data.write_bytes(bytes(range(256)))
        folder = files / "sample folder"
        (folder / "nested").mkdir(parents=True)
        (folder / "nested" / "inner notes.txt").write_text("Synthetic nested note\n")
        limit = [files / f"item{i:02}.txt" for i in range(17)]
        for p in limit:
            p.write_bytes(b"synthetic")

        if self.args.baseline:
            self.rejected(local, "local-file", [png])
            self.rejected(local, "local-folder", [folder])
            self.select_remote()
        else:
            odd = files / "it's $HOME & ~ -rf !.txt"
            odd.write_text("Synthetic\n")
            self.originals("local-single", [png])
            self.originals("local-files", [note, png, data, odd])
            self.originals("local-folder", [folder])
            self.originals("local-mixed-folder", [note, folder])
            self.originals("local-limit", limit)
            self.hover([folder])
            self.delayed(png, switch=False)
            local.signal_target(signal.SIGUSR1)
            for label, paths in (("file", [png]), ("folder", [folder]), ("mixed", [note, folder]), ("limit", limit)):
                self.originals(f"bracketed-{label}", paths, bracketed=True)
            local.signal_target(signal.SIGUSR2)
            self.prompt(local, "prompt", [note, folder, odd, *limit], [note, folder, odd, *limit])
            self.delayed(png, switch=True)
        if self.args.baseline:
            self.confirmation(remote, "remote-file", [png])
            self.confirmation(remote, "remote-limit", limit)
        else:
            self.files(remote, "remote-single", [png], record=self.args.record)
            self.files(remote, "remote-files", [note, png, data])
        if not self.args.baseline and remote.revision >= TERMINAL_DROP:
            return self.terminal_drops(remote, note, folder, limit)
        if not self.args.baseline:
            self.rejected(remote, "remote-limit", limit)
        if remote.revision < 23:
            self.rejected(remote, "remote-folder", [note, folder])
        else:
            self.confirmation(remote, "remote-folder-only", [folder])
            self.confirmation(remote, "remote-mixed-folder", [note, folder])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name", help="fresh lab name (prefix for local and remote labs)")
    p.add_argument("--bin", type=Path, required=True)
    p.add_argument("--rex", type=Path, required=True)
    p.add_argument("--revision", type=kit.api_revision, required=True, help="expected negotiated revision")
    p.add_argument("--api-revision", type=kit.api_revision, help="cap the client's offered revision")
    p.add_argument("--backend", choices=("x11", "gnome"), required=True)
    p.add_argument("--evidence", type=Path, required=True)
    p.add_argument("--baseline", action="store_true", help="verify the original file-copying drop behavior")
    p.add_argument("--record", action="store_true", help="record the remote single-file drop (X11 only)")
    args = p.parse_args()
    if not args.rex.is_file() or is_installed_rex(args.rex):
        p.error("--rex must name a dedicated lab server")
    if not args.bin.is_file() or not args.evidence.is_dir():
        p.error("--bin must exist and --evidence must be an existing directory")
    if args.record and (args.backend != "x11" or args.baseline):
        p.error("--record needs the candidate on X11")
    local = Panes(Lab(args.name + "-local"), args, "Local Drop Lab")
    remote = Panes(Lab(args.name + "-remote"), args, "Remote Drop Lab")
    prepare_private_directory(local.lab.dir.parent)
    with local.lab.try_lock_name() as local_lock, remote.lab.try_lock_name() as remote_lock:
        if not local_lock or not remote_lock or local.lab.dir.exists() or remote.lab.dir.exists():
            p.error("use a fresh lab name")
        clean = 0
        try:
            for pane in (local, remote):
                pane.seed()
            Drops(local, remote, args).run()
        finally:
            try:
                if local.lab.dir.exists():
                    local.lab.stop("drop-clip")
                    local.lab.stop("xdnd-source")
                    local.lab.stop("drag-source")
                clean |= local.finish()
            finally:
                clean |= remote.finish()
        if clean:
            return clean
    return 0


if __name__ == "__main__":
    sys.exit(main())
