#!/usr/bin/env -S python3 -I -B
"""Check toolbar roles, focus and activation on the lab's private AT-SPI bus."""

import argparse
import json
from pathlib import Path
import re
import shutil
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from atspi_probe import PrivateAtspi, children, speech_since
from core import WORKSPACE_TITLE
from smoke import Failed, Rect, Smoke

FIRST = "First lab tab"
SECOND = "Second lab tab"
TOOLBAR = "Workspace toolbar"
SESSION = "Change Session"
CLOSE = f"Close Tab: {SECOND}"
CONFIRM = f"Confirm Close Tab: {SECOND}"


class ToolbarProbe(Smoke):
    SESSION = "Toolbar Lab"

    def __init__(self, lab, args):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.revision)
        self.args = args
        self.bus = None
        self.report = []
        self.speech = None

    def open_gui(self, settings, *, relay):
        if not hasattr(self, "first"):
            self.cli(["window", "new", "-s", self.SESSION])
            self.first, self.second = self.wait_tabs(2)
            for tab, label in [(self.first, FIRST), (self.second, SECOND)]:
                self.cli(["window", "rename", "-s", self.SESSION, tab, label])
            self.cli(["window", "focus", "-s", self.SESSION, self.first])
            self.wait_active(self.first)
        if self.backend == "x11" and not self.lab.running("dbus"):
            log = self.lab.dir / "logs/dbus-address"
            with log.open("wb") as out:
                self.lab.spawn("dbus", ["/usr/bin/dbus-daemon", "--session", "--nofork", "--print-address=1",
                                        f"--address=unix:path={self.lab.run}/bus"], self.lab.env(), stdout=out)
            with self.lab.edit_state() as state:
                state["dbus"] = self.wait_for("private X11 session bus", lambda: log.read_text().strip())
        if self.bus is None:
            env = kit.display_env(self.lab) | {"DBUS_SESSION_BUS_ADDRESS": self.lab.load()["dbus"]}
            self.bus = PrivateAtspi(self.lab, env)
            self.bus.start(self.wait_for)
            self.bus.start_reader()
            self.atspi = self.bus.atspi
            if self.args.orca:
                self.speech = self.bus.start_orca(self.wait_for)
        kit.gui_start(self.lab, self.binary, self.SESSION, relay, json.dumps(settings), False, "off",
                      bounds=self.bounds.path, api_revision=self.api_revision, gui_path=self.gui_path,
                      x11_session_bus=self.backend == "x11")
        self.pid = self.lab.load()["procs"]["gui"]["pid"]
        window = self.display.wait_for_window(WORKSPACE_TITLE, self.pid)
        self.display.activate(window)
        if self.backend == "gnome":
            x, y, w, h = self.display.window_buffer_rect(window)
            self.place = (x, y)
            # The virtual pointer can drop one axis on its first diagonal move.
            park = f"move:{x + 3 * w // 4},{y + h // 2}"
            self.display.run([park, park])
        else:
            self.place = self.display.window_place(window)
        self.app = self.wait_for("exact GUI PID on the private registry", lambda: self.bus.app(self.pid))
        audit = self.lab.dir / "logs/relay.log"
        revisions = self.wait_for("GUI welcome", lambda: re.findall(r"conn \d+ control down welcome r(\d+)",
                                                                  audit.read_text()))
        assert set(revisions) == {str(self.api_revision)}, revisions
        self.report.append(f"PASS {self.backend}, {self.args.layout} toolbar, private registry, negotiated r{self.api_revision}")

    def toolbar(self):
        self.bus.dispatch()
        self.app.clear_cache()
        for frame in children(self.app):
            frame.clear_cache()
            for node in children(frame):
                if node.get_role() == self.atspi.Role.TOOL_BAR and node.get_name() == TOOLBAR:
                    return node

    def nodes(self, root, depth=0):
        root.clear_cache()
        yield root, depth
        for child in children(root):
            yield from self.nodes(child, depth + 1)

    def named(self, name):
        root = self.toolbar()
        if root is not None:
            return next((node for node, _ in self.nodes(root) if node.get_name() == name), None)

    def state(self, node, flag):
        node.clear_cache()
        return node.get_state_set().contains(getattr(self.atspi.StateType, flag))

    def wait_named(self, name, *flags):
        def matches():
            node = self.named(name)
            return node if node is not None and all(self.state(node, flag) for flag in flags) else None

        return self.wait_for(f"{name!r} with {', '.join(flags) or 'a node'}", matches)

    def selected(self, name):
        track = self.wait_named("Tabs")
        assert track.get_role() == self.atspi.Role.PAGE_TAB_LIST

        def selection():
            track.clear_cache()
            if self.atspi.Selection.get_n_selected_children(track) != 1:
                return False
            child = self.atspi.Selection.get_selected_child(track, 0)
            return child is not None and child.get_name() == name and self.state(child, "SELECTED")

        self.wait_for(f"only {name!r} selected", selection)

    def grab(self, name):
        node = self.wait_named(name, "FOCUSABLE")
        assert self.atspi.Component.grab_focus(node), name
        return self.wait_named(name, "FOCUSED")

    def click_a11y(self, node):
        assert self.atspi.Action.get_n_actions(node) == 1, node.get_name()
        assert self.atspi.Action.do_action(node, 0), node.get_name()

    def checkpoint(self, label, image=None):
        flags = ("ENABLED", "SENSITIVE", "FOCUSABLE", "FOCUSED", "SELECTABLE", "SELECTED",
                 "EXPANDABLE", "EXPANDED", "COLLAPSED", "PRESSED")
        self.report.append(f"\n{label}")
        for node, depth in self.nodes(self.toolbar()):
            state = node.get_state_set()
            states = " ".join(flag.lower() for flag in flags if state.contains(getattr(self.atspi.StateType, flag)))
            self.report.append(f"{'  ' * depth}{node.get_role_name()} {node.get_name()!r} {states}".rstrip())
        if image and self.args.out:
            shutil.copyfile(kit.shot(self.lab, image), self.args.out / f"{image}.png")

    def terminal_tab(self):
        def capture():
            return self.cli(["capture", "-s", self.SESSION, "-b", block, "--trim"]).splitlines()

        block = self.focused_block()
        self.keys("text:stty -icanon -echo; printf 'tab-%s-ready\\n' lab; od -An -tu1 -N1; stty sane", "enter")
        self.wait_for("terminal input fixture", lambda: "tab-lab-ready" in capture())
        self.keys("tab")
        self.wait_for("the PTY to receive byte 9", lambda: any(line.strip() == "9" for line in capture()))

    def overflow(self):
        for _ in range(16):
            self.cli(["window", "new", "-s", self.SESSION])
        last = self.wait_tabs(18)[-1]
        self.cli(["window", "focus", "-s", self.SESSION, last])
        self.wait_active(last)

        def rect(node):
            return self.atspi.Component.get_extents(node, self.atspi.CoordType.WINDOW)

        track = rect(self.wait_named("Tabs"))

        def clipped():
            tab = self.named(FIRST)
            return tab if tab is not None and rect(tab).x < track.x else None

        first = self.wait_for("first tab present past the left edge of the strip", clipped)
        self.keys("ctrl+shift+p", "text:focus toolbar tabs", "enter")
        self.wait_for("selected last tab focused", lambda: any(
            self.state(n, "FOCUSED") and self.state(n, "SELECTED") for n, _ in self.nodes(self.toolbar())
            if n.get_role() == self.atspi.Role.PAGE_TAB))
        for _ in range(40):
            if self.state(self.wait_named(FIRST), "FOCUSED"):
                break
            self.keys("left")
        self.wait_named(FIRST, "FOCUSED")

        def visible(flag):
            tab = self.named(FIRST)
            if tab is not None and self.state(tab, flag):
                bounds = rect(tab)
                return tab if track.x <= bounds.x and bounds.x + bounds.width <= track.x + track.width else None

        shown = self.wait_for("focused tab to scroll fully into view", lambda: visible("FOCUSED"))
        assert first.path == shown.path
        assert self.active_tab() == last
        self.report.append("PASS focus scrolled a clipped tab into view without selecting it")

        self.keys("esc")
        self.cli(["window", "focus", "-s", self.SESSION, self.first])
        self.wait_active(self.first)
        self.selected(FIRST)
        self.wait_for("selected tab to come into view before scrolling", lambda: visible("SELECTED"))
        self.hover(Rect(track.x, track.y, track.width, track.height))
        self.keys("scroll:8")
        self.wait_for("selected tab clipped by the wheel", clipped)
        self.grab(FIRST)
        self.wait_for("focused selected tab to scroll fully into view", lambda: visible("FOCUSED"))
        self.selected(FIRST)
        self.report.append("PASS focus scrolled the selected tab back into view after wheel scrolling")
        self.cli(["window", "close", "-s", self.SESSION, self.first])
        self.wait_tabs(17)
        self.wait_for("closed tab to leave the toolbar", lambda: self.named(FIRST) is None)
        self.terminal_tab()
        self.report.append("PASS closing the focused tab returned keyboard input to the pane")

    def focus_second(self):
        if self.speech:
            offset = self.speech.stat().st_size
        self.keys("right")
        second = self.wait_named(SECOND, "FOCUSED")
        if self.speech:
            self.wait_for("Orca to speak the focused tab", lambda: any(
                SECOND in line for line in speech_since(self.speech, offset)))
            self.report.append("PASS Orca requested speech for the second tab before activation")
        return second

    def run(self):
        if self.backend == "gnome":
            from gnome import run_checked

            # Headless GNOME's screen-lock notice can cover the Above toolbar.
            self.lab.make()
            run_checked(["gsettings", "set", "org.gnome.desktop.notifications", "show-banners", "false"],
                        self.lab.env(GSETTINGS_BACKEND="keyfile"))
        settings = {"toolbar_layout": self.args.layout, "show_back_forward_buttons": True}
        self.start(settings, relay=True)
        if self.args.behavior != "always":
            self.lab.stop("gui")
            self.open_gui(settings | {"toolbar_behavior": self.args.behavior}, relay=True)
            self.keys("ctrl+shift+p", "text:focus toolbar tabs", "enter")
            self.wait_named(FIRST, "FOCUSED", "SELECTED")
            time.sleep(4)
            self.wait_named(FIRST, "FOCUSED", "SELECTED")
            self.focus_second()
            self.selected(FIRST)
            self.keys("esc")
            self.wait_for("Escape returned focus to the pane",
                          lambda: (node := self.named(SECOND)) is None or not self.state(node, "FOCUSED"))
            self.report.append(f"PASS {self.args.behavior} toolbar stays open for keyboard traversal and Escape")
            return
        self.wait_for("named toolbar", self.toolbar)
        self.checkpoint("Initial state")
        for name in ("Navigate Back", SESSION, "Show Activity", "Command Palette", "New Tab"):
            role = self.atspi.Role.TOGGLE_BUTTON if name == "Show Activity" else self.atspi.Role.PUSH_BUTTON
            assert self.wait_named(name, "ENABLED", "FOCUSABLE").get_role() == role, name
        forward = self.wait_named("Navigate Forward")
        assert forward.get_role() == self.atspi.Role.PUSH_BUTTON
        assert not any(self.state(forward, flag) for flag in ("ENABLED", "SENSITIVE", "FOCUSABLE"))
        assert "Action" not in forward.get_interfaces()
        for name in (FIRST, SECOND):
            assert self.wait_named(name, "FOCUSABLE", "SELECTABLE").get_role() == self.atspi.Role.PAGE_TAB
        self.selected(FIRST)

        self.click(f"pill:{self.second}")
        self.wait_active(self.second)
        self.selected(SECOND)
        assert not self.state(self.wait_named(SECOND), "FOCUSED"), "pointer click left keyboard focus on the tab"
        self.report.append("PASS pointer click selected a tab and kept keyboard focus in the pane")
        self.cli(["window", "focus", "-s", self.SESSION, self.first])
        self.wait_active(self.first)
        self.selected(FIRST)

        self.grab(TOOLBAR)
        self.keys("tab")
        self.wait_named("Navigate Back", "FOCUSED")
        self.keys("tab")
        self.wait_named(SESSION, "FOCUSED", "COLLAPSED")
        self.keys("space")
        self.wait_named(SESSION, "EXPANDED")
        self.checkpoint("Space opened the session switcher")
        self.keys("esc")
        self.wait_named(SESSION, "COLLAPSED")

        self.keys("ctrl+shift+p", "text:focus toolbar tabs", "enter")
        self.wait_named(FIRST, "FOCUSED", "SELECTED")
        self.keys("esc")
        self.wait_for("Escape returned focus to the pane",
                      lambda: not self.state(self.wait_named(FIRST), "FOCUSED"))
        self.selected(FIRST)
        self.report.append("PASS Focus Toolbar Tabs enters the selected tab and Escape leaves it selected")

        self.keys("ctrl+shift+p", "text:focus toolbar tabs", "enter")
        self.wait_named(FIRST, "FOCUSED", "SELECTED")
        second = self.focus_second()
        self.selected(FIRST)
        assert self.active_tab() == self.first
        self.checkpoint("Right focused the second tab while the first stayed selected", "focused")
        self.keys("enter")
        self.wait_active(self.second)
        self.selected(SECOND)
        self.wait_for("Enter returned focus to the pane",
                      lambda: not self.state(self.wait_named(SECOND), "FOCUSED"))
        self.checkpoint("Enter selected the focused tab and returned to the pane", "selected")
        self.click_a11y(self.wait_named(FIRST))
        self.wait_active(self.first)
        self.selected(FIRST)
        self.click_a11y(second)
        self.wait_active(self.second)
        self.selected(SECOND)

        self.grab(SECOND)
        self.keys("tab")
        close = self.wait_named(CLOSE, "FOCUSED")
        self.keys("space")
        confirm = self.wait_named(CONFIRM, "FOCUSED")
        assert confirm.path == close.path
        assert self.tab_ids() == [self.first, self.second]
        self.checkpoint("Space armed close and kept focus on the same button", "confirm")
        self.click_a11y(confirm)
        self.wait_tabs(1)
        self.selected(FIRST)
        self.terminal_tab()
        self.checkpoint("AT-SPI confirmed close and Tab reached the remaining pane as byte 9")

        self.click_a11y(self.grab("New Tab"))
        self.wait_tabs(2)
        self.keys("esc")
        self.wait_for("Escape to leave toolbar focus", lambda: not self.state(self.wait_named("New Tab"), "FOCUSED"))
        self.report.append("PASS New Tab created exactly one tab and Escape returned focus to the pane")

        self.click_a11y(self.grab("Show Activity"))
        self.wait_named("Show Activity", "PRESSED")
        self.keys("esc")
        self.wait_for("Activity to close on Escape", lambda: not self.state(self.wait_named("Show Activity"), "PRESSED"))
        self.report.append("PASS Show Activity reported pressed while its panel was open")

        # Sample the same process at rest and during repeated keyboard focus changes.
        def cpu_ticks():
            stat = Path(f"/proc/{self.pid}/stat").read_text().rsplit(")", 1)[1].split()
            return int(stat[11]) + int(stat[12])

        self.grab("Command Palette")
        start = cpu_ticks()
        time.sleep(3)
        idle = cpu_ticks() - start
        start = cpu_ticks()
        for _ in range(10):
            self.keys("tab")
            self.wait_named("New Tab", "FOCUSED")
            self.keys("shift+tab")
            self.wait_named("Command Palette", "FOCUSED")
        self.report.append(f"CPU ticks: {idle} over 3 seconds idle, {cpu_ticks() - start} over 20 focus updates")
        if self.args.overflow:
            self.keys("esc")
            self.overflow()

    def finish(self):
        try:
            if self.bus:
                self.bus.close()
        finally:
            status = super().finish()
        return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="fresh lab name")
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--layout", choices=("above", "below"), default="above")
    parser.add_argument("--behavior", choices=("always", "hover", "hidden"), default="always")
    parser.add_argument("--revision", required=True, type=kit.api_revision)
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--out", type=Path, help="new evidence directory")
    parser.add_argument("--orca", action="store_true", help="check focus speech on the private bus")
    parser.add_argument("--overflow", action="store_true", help="also test focus on clipped tabs")
    args = parser.parse_args()
    lab = kit.Lab(args.name)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            parser.error("a fresh lab name is required")
        if args.out:
            args.out.mkdir(parents=True)
        probe = ToolbarProbe(lab, args)
        try:
            probe.run()
        except Failed as error:
            print(f"FAIL {error}", file=sys.stderr)
            return 1
        finally:
            cleaned = probe.finish() == 0
            report = "\n".join(probe.report) + "\n"
            print(report, end="")
            if args.out:
                (args.out / "tree.txt").write_text(report)
            if cleaned and lab.dir.exists():
                shutil.rmtree(lab.dir)
        return 0 if cleaned else 1


if __name__ == "__main__":
    raise SystemExit(main())
