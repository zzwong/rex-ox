#!/usr/bin/env -S python3 -I -B
"""Check synthetic terminal viewport text on the lab's private AT-SPI bus."""

import argparse
from contextlib import suppress
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from atspi_probe import PrivateAtspi, children, speech_since
from core import WORKSPACE_TITLE
from gnome import Gnome
from smoke import Smoke, tailscale_fixture
from terminal_viewport_fixture import ALTERNATE, HISTORY, PRIMARY, UNLISTED, UPDATED

NAME = "Terminal viewport fixture"


class ViewportProbe(Smoke):
    SESSION = "Viewport Lab"

    def __init__(self, lab, args):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.revision)
        self.args = args
        self.fixture = lab.dir / "fixture"
        self.bus = None
        self.events = []
        self.report = []

    def setup(self):
        self.lab.make()
        self.fixture.mkdir()
        self.draw("primary")
        kit._server_start(self.lab, self.rex)
        command = [sys.executable, "-I", "-B", str(Path(__file__).with_name("terminal_viewport_fixture.py").resolve()),
                   str(self.fixture)]

        def tab(label, argv):
            return {"window_label": label, "layout": {"block": {
                "flavor": "com.superlogical.terminal.shell", "options": {"command": argv, "cwd": str(self.lab.home)},
            }}}

        result = json.loads(self.cli(["api", "call", "session.create", json.dumps({
            "label": self.SESSION,
            "initial_windows": [tab("Viewport", command), tab("Outside fixture", ["/usr/bin/sleep", "3600"])],
        })]))
        first, second = result["initial_windows"]
        self.tab, self.other = first["window_id"], second["window_id"]
        self.block, = first["block_ids"]
        self.cli(["window", "focus", "-s", self.SESSION, self.tab])
        self.wait_active(self.tab)
        if self.backend == "gnome":
            subprocess.run(["gsettings", "set", "org.gnome.desktop.notifications", "show-banners", "false"],
                           env=self.lab.env(GSETTINGS_BACKEND="keyfile"), check=True, timeout=5)
            Gnome(self.lab).start("1400x900")
        else:
            kit.x11_start(self.lab, None, "1280x800")
            log = self.lab.dir / "logs/dbus-address"
            with log.open("wb") as out:
                self.lab.spawn("dbus", ["/usr/bin/dbus-daemon", "--session", "--nofork", "--print-address=1",
                                        f"--address=unix:path={self.lab.run}/bus"], self.lab.env(), stdout=out)
            address = self.wait_for("private X11 session bus", lambda: log.read_text().strip())
            with self.lab.edit_state() as state:
                state["dbus"] = address
        self.display = self.display_connection.enter_context(kit.backend(self.lab))
        env = kit.display_env(self.lab) | {"DBUS_SESSION_BUS_ADDRESS": self.lab.load()["dbus"]}
        self.bus = PrivateAtspi(self.lab, env)
        self.bus.start(self.wait_for)
        self.bus.start_reader()
        self.atspi = self.bus.atspi
        self.speech = self.bus.start_orca(self.wait_for) if self.args.orca else None
        from gi.repository import GLib
        self.bus_error = GLib.Error
        kit.relay_start(self.lab, audit_resume=True)
        settings = self.lab.dir / "config/rex-gui/settings.json"
        settings.parent.mkdir(exist_ok=True)
        settings.write_text(json.dumps({"onboarded": True, "smooth_terminal_resizing": False}))
        (self.lab.run / "terminal-a11y-viewport.block").write_text(self.block + "\n")
        gui_env = self.lab.env(**env, REX_GUI_MOTION="off",
                               REX_TERMINAL_A11Y_VIEWPORT_LAB=int(not self.args.no_opt_in),
                               PATH=tailscale_fixture(self.lab.dir), **kit.api_revision_env(self.api_revision))
        kit.configure_vulkan_driver(gui_env, kit.lab_vulkan_driver())
        child = self.lab.spawn("gui", [self.binary, "-S", kit.endpoint(self.lab, True), self.SESSION], gui_env)
        self.pid = child.pid
        window = self.display.wait_for_window(WORKSPACE_TITLE, self.pid)
        self.window = window
        self.display.activate(window)
        self.place = (self.display.window_buffer_rect(window)[:2] if self.backend == "gnome"
                      else self.display.window_place(window))
        self.app = self.wait_for("exact GUI PID on private registry", lambda: self.bus.app(self.pid))
        self.wait_for("fixture's primary output", lambda: self.capture_contains(PRIMARY))
        audit = self.lab.dir / "logs/relay.log"
        revision = self.wait_for("control welcome", lambda: re.findall(r"control down welcome r(\d+)", audit.read_text()))
        assert set(map(int, revision)) == {self.api_revision}, revision

    def capture(self):
        return self.cli(["capture", "-s", self.SESSION, "-b", self.block, "--trim"])

    def capture_contains(self, text):
        return text.strip() in self.capture()

    def draw(self, screen):
        new = self.fixture / "new"
        new.write_text(screen)
        new.replace(self.fixture / "command")

    def panes(self):
        self.app.clear_cache()
        for frame in children(self.app):
            frame.clear_cache()
            for node in children(frame):
                if node.get_name() == "Panes":
                    return node
        return None

    def viewport(self):
        panes = self.panes()
        if panes is None:
            return None
        panes.clear_cache()
        matches = []
        for node in children(panes):
            node.clear_cache()
            if "Text" in node.get_interfaces():
                assert node.get_role() == self.atspi.Role.TERMINAL and node.get_name() == NAME
                matches.append(node)
        assert len(matches) <= 1
        return next(iter(matches), None)

    def present(self, label, expected):
        def read():
            with suppress(self.bus_error):
                node = self.viewport()
                if node is not None and self.atspi.Text.get_text(node, 0, -1) == expected:
                    return node
            return None

        node = self.wait_for(label, read)
        text = self.atspi.Text
        assert text.get_character_count(node) == len(expected), label
        caret = {PRIMARY: PRIMARY.index("界"), UPDATED: UPDATED.index("e\u0301"), ALTERNATE: 0}[expected]
        assert text.get_caret_offset(node) == caret, (label, text.get_caret_offset(node), caret)
        assert text.get_n_selections(node) == 0
        self.report.append(f"Read-only caret at offset {caret}")
        state = node.get_state_set()
        assert state.contains(self.atspi.StateType.FOCUSED)
        assert not state.contains(self.atspi.StateType.EDITABLE)
        self.report.append(f'{label}\n  terminal "{NAME}" focused interfaces={",".join(node.get_interfaces())}'
                           f"\n    text={expected!r}")
        return node

    def absent(self, label):
        def read():
            with suppress(self.bus_error):
                return self.panes() is not None and self.viewport() is None
            return False

        self.wait_for(label, read)
        # Keep reading after removal to catch a stale node arriving in a later frame.
        for _ in range(4):
            self.bus.dispatch()
            time.sleep(0.05)
            assert read(), label
        self.report.append(f'{label}\n  panel "Panes" has no terminal Text child')

    def geometry(self, node):
        text = self.atspi.Text
        coords = self.atspi.CoordType.WINDOW
        normal = text.get_character_extents(node, PRIMARY.index("A"), coords)
        wide = text.get_character_extents(node, PRIMARY.index("界"), coords)
        combined = text.get_character_extents(node, PRIMARY.index("e\u0301"), coords)
        line = text.get_string_at_offset(node, PRIMARY.index("界"), self.atspi.TextGranularity.LINE)
        assert line.content == "A 界 e\u0301 Z\n"
        assert normal.x < wide.x < combined.x and normal.y == wide.y == combined.y
        assert normal.width > 0 and abs(wide.width - 2 * normal.width) <= 1
        assert abs(combined.width - normal.width) <= 1
        self.report.append(f"Character extents in the same row: ordinary {normal.width}px, "
                           f"wide {wide.width}px, base plus combining mark {combined.width}px")

    def check_speech(self, line, offset):
        if self.speech:
            self.wait_for("Orca to read the fixture line", lambda: any(
                entry.startswith(f"'{line}\n") for entry in speech_since(self.speech, offset)))
            self.report.append(f"Orca requested speech for {line!r}")

    def check_private(self):
        if self.speech:
            lines = speech_since(self.speech)
            forbidden = [HISTORY.strip(), UNLISTED.strip()]
            if self.args.expect_absent or self.args.no_opt_in:
                forbidden.extend([PRIMARY.splitlines()[2], ALTERNATE.strip(), "Viewport updated", "Viewport fixture"])
            assert not any(marker in line for line in lines for marker in forbidden)
            self.report.append("No suppressed fixture lines in Orca speech output")

    def select(self, node):
        text = self.atspi.Text

        def move(char):
            r = text.get_character_extents(node, PRIMARY.index(char), self.atspi.CoordType.WINDOW)
            return f"move:{self.place[0] + r.x + r.width // 2},{self.place[1] + r.y + r.height // 2}"

        first, last = move("A"), move("e\u0301")
        self.keys(first, first, "sleep:0.3", "press:1", "sleep:0.3", move("界"),
                  "sleep:0.2", last, "sleep:0.3", "release:1")

        def selected():
            with suppress(self.bus_error):
                current = self.viewport()
                if current and text.get_n_selections(current) == 1:
                    return text.get_selection(current, 0)

        span = self.wait_for("one selection", selected)
        start, end = span.start_offset, span.end_offset
        assert PRIMARY[start:end] == "A 界 e\u0301", (start, end)
        self.report.append(f"Selection from {start} to {end} includes both wide and combined characters")
        self.keys("sleep:0.5", first, "click:1")
        self.wait_for("selection cleared", lambda: (current := self.viewport()) is not None
                      and text.get_n_selections(current) == 0)

    def shot(self, name):
        if self.args.out:
            shutil.copyfile(kit.shot(self.lab, name), self.args.out / f"{name}.png")

    def run(self):
        self.setup()
        self.report.append(f"{self.backend}, Rex API r{self.api_revision}, GUI PID confirmed on private AT-SPI bus")
        if self.args.expect_absent or self.args.no_opt_in:
            self.absent("Fixture disabled at startup")
            self.keys("ctrl+shift+a")
            self.absent("Fixture disabled after Select All in Pane")
            self.shot("selection")
            self.keys("esc")
            for screen, expected in [("alternate", ALTERNATE), ("unlisted", UNLISTED), ("updated", UPDATED)]:
                self.draw(screen)
                self.wait_for(screen, lambda: self.capture_contains(expected))
                self.absent(f"Fixture disabled on {screen}")
            self.check_private()
            return

        node = self.present("Primary screen", PRIMARY)
        self.geometry(node)
        self.select(node)
        node = self.present("Cleared selection", PRIMARY)
        self.shot("primary")
        source = (node.app.bus_name, node.path)

        def changed(event):
            if (event.source.app.bus_name, event.source.path) == source:
                self.events.append(event.type)

        listener = self.atspi.EventListener.new(changed)
        kind = "object:text-changed"
        assert listener.register(kind)
        try:
            self.draw("updated")
            updated = self.present("Updated screen", UPDATED)
            assert (updated.app.bus_name, updated.path) == source
            self.wait_for("text-change event on stable terminal object", lambda: self.bus.dispatch() or self.events)
            self.report.append("Updated text emitted AT-SPI text-changed events on the same terminal object")
        finally:
            listener.deregister(kind)

        self.keys("ctrl+shift+p")
        self.absent("Command Palette owns the keyboard")
        self.shot("palette")
        offset = self.speech.stat().st_size if self.speech else 0
        self.keys("esc")
        self.present("Escape returns focus to the viewport", UPDATED)
        self.check_speech(PRIMARY.splitlines()[2], offset)
        if self.args.record:
            video = kit.record(self.lab, "viewport-focus.mp4", 5, 18, None,
                               ["sleep:0.6", "ctrl+shift+p", "sleep:1.5", "esc"])
            shutil.copyfile(video, self.args.out / video.name)

        self.keys("ctrl+shift+comma")
        settings = self.wait_for("Settings window", lambda: next(
            (wid for wid, title in self.display.windows() if title and "Settings" in title), None))
        self.display.activate(settings)
        self.absent("Workspace window lost focus")
        self.display.activate(self.window)
        self.present("Workspace window regained focus", UPDATED)

        self.draw("unlisted")
        self.wait_for("unlisted synthetic output", lambda: self.capture_contains(UNLISTED))
        self.absent("Unlisted text is not exported")
        offset = self.speech.stat().st_size if self.speech else 0
        self.draw("alternate")
        self.present("Alternate screen", ALTERNATE)
        self.check_speech(ALTERNATE.strip(), offset)
        self.shot("alternate")
        self.draw("history")

        def history_established():
            capture = self.capture()
            return HISTORY.strip() in capture and capture.rstrip().endswith(PRIMARY.rstrip())

        self.wait_for("history marker before the restored primary screen in Rex capture", history_established)
        self.present("Primary screen with offscreen history", PRIMARY)

        self.keys(f"move:{self.place[0] + 300},{self.place[1] + 300}", "sleep:0.6", "scroll:-6", "sleep:0.6")
        self.shot("scroll")
        self.absent("Scrolled into history")
        self.keys("scroll:12")
        self.present("Back at live output", PRIMARY)

        self.lab.stop("relay")
        self.lab.relay_sock.unlink(missing_ok=True)
        self.absent("Disconnected")
        self.draw("updated")
        self.wait_for("disconnected update", lambda: self.capture_contains(UPDATED))
        self.absent("Late update during disconnect")
        kit.relay_start(self.lab, audit_resume=True)
        self.present("Reconnected", UPDATED)

        self.cli(["window", "focus", "-s", self.SESSION, self.other])
        self.wait_active(self.other)
        self.absent("Fixture tab is inactive")
        self.draw("primary")
        self.wait_for("output in the inactive fixture", lambda: self.capture_contains(PRIMARY))
        self.absent("A late update while the fixture is inactive")
        self.cli(["window", "focus", "-s", self.SESSION, self.tab])
        self.wait_active(self.tab)
        self.present("Returning to the fixture tab", PRIMARY)
        self.cli(["window", "close", "-s", self.SESSION, self.tab])
        self.wait_active(self.other)
        self.absent("Fixture tab is closed")
        self.check_private()

    def finish(self):
        try:
            if self.bus:
                self.bus.close()
        finally:
            result = super().finish()
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="fresh lab name")
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--revision", required=True, type=kit.api_revision)
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--out", type=Path, help="new evidence directory")
    parser.add_argument("--orca", action="store_true", help="check the private Orca speech log")
    parser.add_argument("--record", action="store_true", help="record the palette focus interaction on X11")
    parser.add_argument("--expect-absent", action="store_true", help="test a default build with the fixture opt-in")
    parser.add_argument("--no-opt-in", action="store_true", help="test a fixture build with the opt-in off")
    args = parser.parse_args()
    if args.record and (args.backend != "x11" or not args.out):
        parser.error("--record requires X11 and --out")
    lab = kit.Lab(args.name)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            parser.error("a fresh lab name is required")
        if args.out:
            args.out.mkdir(parents=True)
        run = ViewportProbe(lab, args)
        try:
            run.run()
        finally:
            cleaned = run.finish() == 0
            report = "\n".join(run.report) + "\n"
            print(report, end="")
            if args.out:
                (args.out / "tree.txt").write_text(report)
            if cleaned:
                shutil.rmtree(lab.dir)
        return 0 if cleaned else 1


if __name__ == "__main__":
    raise SystemExit(main())
