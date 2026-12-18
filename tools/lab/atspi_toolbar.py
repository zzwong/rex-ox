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
            if self.args.activity:
                # Activity groups working programs newest first.
                self.working_program(self.second)
                self.working_program(self.first)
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
        motion = "natural" if self.args.activity else "off"
        kit.gui_start(self.lab, self.binary, self.SESSION, relay, json.dumps(settings), False, motion,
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
        expected = self.args.expect_revision or self.api_revision
        assert set(revisions) == {str(expected)}, revisions
        self.report.append(f"PASS {self.backend}, {self.args.layout} layout, private registry, negotiated r{expected}")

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

    def working_program(self, tab):
        # Leave a synthetic marker in the terminal to detect accidental announcements.
        command = r"printf '\033[2J\033[H\033]7501;state=working\007activitycanary\n'; exec cat"
        self.cli(["send", "-s", self.SESSION, "-w", tab, command + "\r"])

        def working():
            reports = self.cli(["block", "call", "program_status", "-s", self.SESSION, "-w", tab])
            return any(record.get("state") == "working" for record in json.loads(reports).get("records", ()))

        self.wait_for("working program", working)
        assert "activitycanary" in self.cli(["capture", "-s", self.SESSION, "-w", tab, "--trim"])

    def activity(self):
        from gi.repository import GLib

        sidebar = self.args.layout in ("left", "right")
        role = self.atspi.Role
        selection = self.atspi.Selection
        first, second = (f"{label} · Working" for label in (FIRST, SECOND))

        def matches(selected, options, query):
            self.bus.dispatch()
            try:
                nodes = [node for node, _ in self.nodes(self.app)]
                if any("activitycanary" in (text or "") for n in nodes for text in (n.get_name(), n.get_description())):
                    raise Failed("terminal marker in the accessibility tree")
                lists = [n for n in nodes if n.get_role() == role.LIST_BOX and n.get_name() == "Activity"]
                fields = [n for n in nodes if n.get_role() == role.ENTRY and n.get_name() == "Filter Activity"]
                if options is None:
                    return not lists and not fields
                if len(lists) != 1:
                    return False
                rows = list(children(lists[0]))
                names = [row.get_name() for row in rows]
                if sorted(names) != sorted(options):
                    return False
                for row in rows:
                    active = row.get_name() == selected
                    if (row.get_role() != role.LIST_ITEM or not self.state(row, "SELECTABLE")
                            or not self.state(row, "ENABLED") or self.atspi.Action.get_n_actions(row) != 1
                            or self.state(row, "SELECTED") != active
                            or self.state(row, "FOCUSED") != (sidebar and active)):
                        return False
                if selection.get_n_selected_children(lists[0]) != int(selected is not None):
                    return False
                if selected:
                    active = selection.get_selected_child(lists[0], 0)
                    if active is None or active.get_name() != selected:
                        return False
                if sidebar:
                    return not fields
                empty = any(n.get_role() == role.STATUS_BAR and n.get_name() == "No matching activity" for n in nodes)
                return (len(fields) == 1 and self.state(fields[0], "FOCUSED")
                        and self.atspi.Text.get_text(fields[0], 0, -1) == query
                        and empty == (not options))
            except GLib.Error:
                # A query edit can replace the row during a read.
                return False

        def check(label, selected, options=(first, second), query=""):
            self.wait_for(label, lambda: matches(selected, options, query))
            self.report.append(f"PASS {label}")

        def expect_speech(offset, label):
            if not self.speech:
                return

            def count():
                return sum(label in line for line in speech_since(self.speech, offset))

            self.wait_for(f"Orca to speak {label}", count)
            # Selection and live-region events can arrive on separate callbacks.
            time.sleep(0.5)
            if count() != 1:
                raise Failed(f"Orca announced {label} more than once")
            self.report.append(f"PASS Orca requested speech once for {label}")

        def open_activity():
            if self.backend == "x11":
                self.keys("ctrl+shift+period")
                return

            # Cover the accessible toggle on Wayland and the shortcut on X11.
            def toggle():
                self.bus.dispatch()
                return next((n for n, _ in self.nodes(self.app) if n.get_role() == role.TOGGLE_BUTTON
                             and n.get_name() == "Show Activity" and self.state(n, "ENABLED")), None)

            self.click_a11y(self.wait_for("Show Activity toggle", toggle))

        def pane_input(tab, text):
            self.keys(f"text:{text}", "enter")
            self.wait_for("keyboard input in the active pane", lambda: text in self.cli(
                ["capture", "-s", self.SESSION, "-w", tab, "--trim"]))

        def move(key, label, selected):
            offset = self.speech.stat().st_size if self.speech else None
            self.keys(key)
            check(f"{key} selects {label} in Activity", selected)
            assert self.active_tab() == self.first
            expect_speech(offset, label)

        open_activity()
        check("Activity lists both working tabs and selects the first", first)
        move("down", SECOND, second)
        if self.args.out:
            shutil.copyfile(kit.shot(self.lab, "activity"), self.args.out / "activity.png")
        move("up", FIRST, first)
        if not sidebar:
            offset = self.speech.stat().st_size if self.speech else None
            self.keys("text:second")
            check("typing in the focused filter selects the only match", second, (second,), "second")
            expect_speech(offset, SECOND)
            offset = self.speech.stat().st_size if self.speech else None
            self.keys("text:x")
            check("no matches clears the selection", None, (), "secondx")
            expect_speech(offset, "No matching activity")
            self.keys("down", "up", "enter")
            check("Enter with no match keeps the filter focused", None, (), "secondx")
        self.keys("esc")
        check("Escape closes Activity", None, None)
        assert self.active_tab() == self.first
        pane_input(self.first, "afterescape")
        self.report.append("PASS Escape returned keyboard input to the original pane")
        offset = self.speech.stat().st_size if self.speech else None
        open_activity()
        check("reopening Activity shows all results", first)
        expect_speech(offset, FIRST)
        offset = self.speech.stat().st_size if self.speech else None
        if sidebar:
            self.keys("down")
            check("Down selects the second tab in the sidebar", second)
        else:
            self.keys("text:second")
            check("the filter highlights the second tab", second, (second,), "second")
        expect_speech(offset, SECOND)
        offset = self.speech.stat().st_size if self.speech else None
        self.keys("enter")
        self.wait_active(self.second)
        if sidebar:
            check("Enter keeps Activity open and releases sidebar focus", None)
        else:
            check("Enter opens the filtered tab and closes Activity", None, None)
        pane_input(self.second, "afterenter")
        self.report.append("PASS Enter switched to the second tab and returned input to its pane")
        if self.speech:
            if any(second in line for line in speech_since(self.speech, offset)):
                raise Failed("Orca returned to the Activity option after Enter")
            self.report.append("PASS Orca left the Activity option after Enter")
            assert not any("activitycanary" in line for line in speech_since(self.speech))
            self.report.append("PASS the terminal marker stayed out of speech")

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
        if self.args.activity:
            self.activity()
            return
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

        # Open a third tab so Space and an AT-SPI Click can each close one.
        self.cli(["window", "new", "-s", self.SESSION])
        third = next(tab for tab in self.wait_tabs(3) if tab not in (self.first, self.second))
        third_label = "Third lab tab"
        self.cli(["window", "rename", "-s", self.SESSION, third, third_label])
        self.cli(["window", "focus", "-s", self.SESSION, self.first])
        self.wait_active(self.first)
        self.selected(FIRST)

        self.grab(SECOND)
        self.keys("tab")
        self.wait_named(CLOSE, "FOCUSED")
        self.keys("space")
        self.wait_tabs(2)
        assert self.second not in self.tab_ids()
        self.selected(FIRST)
        self.checkpoint("Space closed the focused tab's close button", "closed")
        self.grab(third_label)
        self.keys("tab")
        self.click_a11y(self.wait_named(f"Close Tab: {third_label}", "FOCUSED"))
        self.wait_tabs(1)
        assert self.tab_ids() == [self.first]
        self.selected(FIRST)
        self.terminal_tab()
        self.checkpoint("AT-SPI Click closed the other tab and Tab reached the remaining pane as byte 9", "closed-a11y")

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
    parser.add_argument("--layout", choices=("above", "below", "left", "right"), default="above")
    parser.add_argument("--behavior", choices=("always", "hover", "hidden"), default="always")
    revisions = parser.add_mutually_exclusive_group(required=True)
    revisions.add_argument("--revision", type=kit.api_revision, help="cap and check the negotiated revision")
    revisions.add_argument("--expect-revision", type=kit.api_revision, help="check negotiation without a cap")
    parser.add_argument("--activity", action="store_true", help="check Activity navigation and filtering")
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--out", type=Path, help="new evidence directory")
    parser.add_argument("--orca", action="store_true", help="check focus speech on the private bus")
    parser.add_argument("--overflow", action="store_true", help="also test focus on clipped tabs")
    args = parser.parse_args()
    if args.layout in ("left", "right") and not args.activity:
        parser.error("side layouts require --activity")
    if args.activity and (args.overflow or args.behavior != "always"):
        parser.error("--activity checks a visible toolbar without --overflow")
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
