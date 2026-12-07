#!/usr/bin/env -S python3 -I -B
"""Check Settings search landing with a real window and a private AT-SPI bus."""

import argparse
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from atspi_probe import PrivateAtspi, walk
from core import WORKSPACE_TITLE, WORKSPACE_TITLES_WITH_LEGACY
from recording import record
from smoke import Failed, Smoke


def output_path(path):
    resolved = path.resolve()
    account_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    disallowed = [Path("/tmp"), account_home / ".config", Path.home() / ".config"]
    if any(resolved.is_relative_to(root.resolve()) for root in disallowed):
        raise ValueError("--out must be outside /tmp and the user's ~/.config")
    return resolved


def defunct(error):
    return "Unknown object" in str(error) or "org.freedesktop.DBus.Error.UnknownObject" in str(error)


def read_exact_app(bus, pid, wait, error_type, what, read, *, optional=False):
    def attempt():
        try:
            root = bus.app(pid)
            if root is not None:
                result = read(root)
                return (result,) if optional or result is not None else None
        except error_type as error:
            if not defunct(error):
                raise
        return None

    return wait(what, attempt)[0]


class SearchLab(kit.Lab):
    def env(self, **extra):
        return super().env(**({"FLATPAK_USER_DIR": str(self.dir / "data/flatpak"),
                               "GSETTINGS_BACKEND": "keyfile"} | extra))


class SearchProbe(Smoke):
    SESSION = "Settings Lab"
    SWITCH = "Tailscale sign-in"
    THEME = "Spotlight Preview A"

    def __init__(self, lab, args):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.revision,
                         legacy_title=getattr(args, "baseline", False) or getattr(args, "baseline_evidence", False))
        self.args = args
        self.bus = None
        self.events = []
        self.passed = 0

    def open_gui(self, settings, *, relay):
        if self.backend == "x11":
            log = self.lab.dir / "logs/dbus-address"
            with log.open("wb") as out:
                self.lab.spawn("dbus", ["/usr/bin/dbus-daemon", "--session", "--nofork", "--print-address=1",
                                       f"--address=unix:path={self.lab.run}/bus"], self.lab.env(), stdout=out)
            with self.lab.edit_state() as state:
                state["dbus"] = self.wait_for("private X11 session bus", lambda: log.read_text().strip())
        env = kit.display_env(self.lab) | {"DBUS_SESSION_BUS_ADDRESS": self.lab.load()["dbus"]}
        self.bus = PrivateAtspi(self.lab, env)
        self.bus.start(self.wait_for)
        self.bus.start_reader()
        from gi.repository import GLib
        self.atspi_error = GLib.Error
        self.atspi = self.bus.atspi
        # Smoke restricts the GUI's PATH to its fixture. Expose only the
        # desktop preference reader, not other host tools or a real Tailscale CLI.
        gsettings = Path("/usr/bin/gsettings")
        if gsettings.is_file():
            (self.gui_path / "gsettings").symlink_to(gsettings)
        if self.args.reduce_motion:
            setting = subprocess.check_output(
                [self.gui_path / "gsettings", "get", "org.gnome.desktop.interface", "enable-animations"],
                env=self.lab.env(), text=True, timeout=5,
            ).strip()
            assert setting == "false", "the GUI's private desktop did not disable animations"
        kit.gui_start(self.lab, self.binary, self.SESSION, relay, json.dumps(settings), False, self.args.motion,
                      bounds=self.bounds.path, api_revision=self.api_revision, gui_path=self.gui_path,
                      x11_session_bus=self.backend == "x11", legacy_title=self.legacy_title)
        self.pid = self.lab.load()["procs"]["gui"]["pid"]
        self.read_app("exact GUI PID on the private registry", lambda root: root)
        audit = self.lab.dir / "logs/relay.log"
        revisions = self.wait_for("GUI welcome", lambda: re.findall(r"conn \d+ control down welcome r(\d+)",
                                                                  audit.read_text()))
        assert set(revisions) == {str(self.api_revision)}, revisions
        self.pass_check(f"private registry, {self.backend}, negotiated r{self.api_revision}")

    def pass_check(self, description):
        self.passed += 1
        print(f"PASS {self.passed}: {description}", flush=True)

    def read_app(self, what, read, *, optional=False):
        return read_exact_app(self.bus, self.pid, self.wait_for, self.atspi_error, what, read, optional=optional)

    def find_named(self, root, name, flags):
        return next((node for node, _ in walk(root) if node.get_name() == name
                     and all(self.state(node, flag) for flag in flags)), None)

    def named(self, name, *flags):
        return self.read_app(repr(name), lambda root: self.find_named(root, name, flags), optional=True)

    def state(self, node, flag):
        node.clear_cache()
        return node.get_state_set().contains(getattr(self.atspi.StateType, flag))

    def wait_named(self, name, *flags):
        return self.read_app(f"{name!r} with {', '.join(flags) or 'a node'}",
                             lambda root: self.find_named(root, name, flags))

    def shot(self, name):
        if self.args.out:
            shutil.copyfile(kit.shot(self.lab, name), self.args.out / f"{name}.png")

    def search(self, query):
        self.keys("ctrl+f")
        self.wait_named("Search Settings", "FOCUSED")
        self.keys(f"text:{query}")

    def focus_event(self, event):
        try:
            if event.detail1 and event.source.get_process_id() == self.pid:
                self.events.append(event.source.get_name())
        except self.atspi_error as error:
            if not defunct(error):
                raise

    def run(self):
        self.lab.make()
        if self.args.reduce_motion:
            self.disable_animations()
        if self.backend == "gnome":
            count = subprocess.run(
                ["sh", "-c", 'for p in /proc/[0-9]*; do ls -l "$p/fd" 2>/dev/null; done | grep -c inotify'],
                check=True, capture_output=True, text=True, timeout=15,
            ).stdout.strip()
            if int(count) >= 80:
                raise Failed(f"private GNOME not started: {count} inotify instances")
            shells = subprocess.run(["pgrep", "-a", "gnome-shell"], capture_output=True, text=True, timeout=5)
            if any("--headless" in line for line in shells.stdout.splitlines()):
                raise Failed("another headless GNOME is running")
            print(f"GNOME preflight: {count} inotify instances, no headless shell", flush=True)
            for schema, field, value in [("session", "idle-delay", "0"), ("screensaver", "lock-enabled", "false"),
                                         ("notifications", "show-banners", "false")]:
                subprocess.run(["gsettings", "set", f"org.gnome.desktop.{schema}", field, value],
                               env=self.lab.env(), check=True, timeout=5)
        profile = {"color_scheme": self.args.appearance, "tint_with_theme": not self.args.untinted,
                   "highlight_active_pane": self.args.swatch}
        if self.args.regressions:
            themes = self.lab.dir / "config/rex-gui/themes"
            themes.mkdir(parents=True)
            for name, color in ((self.THEME, "#252a32"), ("Spotlight Preview B", "#21242e")):
                (themes / name).write_text(f"background = {color}\nforeground = #f4f4f4\n")
            profile.update(theme_dark=self.THEME, font_family="DejaVu Sans Mono")
        self.start(profile, relay=True)
        self.keys("ctrl+shift+comma")
        settings = self.display.wait_for_window("Settings", self.pid)
        self.display.activate(settings)
        if self.backend == "x11":
            self.place = self.display.window_place(settings)
        else:
            self.place = tuple(self.display.window_buffer_rect(settings)[:2])
        if self.args.out and not self.args.clip and not self.args.search_only:
            self.evidence_pages()
        if self.args.matched_offset:
            self.click_named("Notifications", self.atspi.Role.LIST_ITEM)
            x, y = self.place
            token = f"move:{x + 590},{y + 350}"
            self.keys(token, token, "scroll:45", "sleep:0.25")
            self.shot("notifications-before-search")
        self.listener = self.atspi.EventListener.new(self.focus_event)
        self.listener.register("object:state-changed:focused")
        self.search(self.SWITCH)
        self.shot("query")
        if self.args.clip:
            x, y = self.place
            try:
                clip = record(self.lab, "choose.mp4", 3, 60, (880, 640, x, y), ["sleep:0.40", "enter"])
            finally:
                capture_log = self.lab.dir / "logs/record.log"
                if capture_log.is_file() and capture_log.stat().st_size:
                    shutil.copyfile(capture_log, self.args.out / "record.log")
            shutil.copyfile(clip, self.args.out / "choose.mp4")
        else:
            self.keys("down", "up", "enter", "sleep:0.23")
            self.shot("landed")
            if self.args.reduce_during_cue:
                self.disable_animations()
                self.keys("sleep:0.15")
                self.shot("reduced-during-cue")
            time.sleep(2)
        self.shot("settled")
        switch = self.wait_named(self.SWITCH, "ENABLED")
        assert switch.get_role() == self.atspi.Role.TOGGLE_BUTTON, switch.get_role_name()
        assert self.state(switch, "PRESSED"), "choosing a result changed the preference"
        if self.args.baseline:
            print(f"BASELINE switch focused: {self.state(switch, 'FOCUSED')}")
            self.search("Label")
            self.keys("enter", "sleep:0.23")
            self.shot("label-landed")
            label = self.wait_named("Label", "EDITABLE")
            print(f"BASELINE Label focused: {self.state(label, 'FOCUSED')}", flush=True)
            if self.args.extended:
                for query, name, up_down in [
                    ("Font size", "font-size-landed", []),
                    ("Show window on launch", "disabled-landed", []),
                    ("Serve over Tailscale", "unavailable", []),
                    ("Use extended theme palette", "duplicate-label-landed", ["down"]),
                ]:
                    self.search(query)
                    self.keys(*up_down, "enter", "sleep:0.23")
                    self.shot(name)
            if self.args.swatch:
                self.swatch_check()
            return
        assert self.state(switch, "FOCUSED"), "the destination switch did not receive keyboard focus"
        assert self.events.count(self.SWITCH) == 1, self.events
        self.pass_check("off-screen switch focused exactly once, still on after the cue")
        self.keys("space")
        self.wait_for("one Space toggled the switch off", lambda: not self.state(switch, "PRESSED"))
        time.sleep(0.15)
        assert not self.state(switch, "PRESSED") and self.state(switch, "FOCUSED")
        self.pass_check("Space toggled the actual switch once and kept focus")
        self.search("Label")
        self.keys("enter", "sleep:0.23")
        self.shot("label-landed")
        label = self.wait_named("Label", "FOCUSED", "EDITABLE")
        assert self.events.count("Label") == 1, self.events
        assert label.get_role() in (self.atspi.Role.ENTRY, self.atspi.Role.TEXT), label.get_role_name()
        time.sleep(1.25)
        assert self.state(label, "FOCUSED"), "Label lost focus when the cue expired"
        assert self.events.count("Label") == 1, self.events
        self.keys("ctrl+a", "text:Settings fixture")
        self.wait_for("typing edits the focused Label", lambda: self.atspi.Text.get_text(label, 0, -1) == "Settings fixture")
        self.pass_check("Label kept focus after the cue and accepted typing without a pointer click")
        self.keys("tab")
        self.wait_for("Tab moved away from Label", lambda: not self.state(label, "FOCUSED"))
        self.keys("shift+tab")
        self.wait_named("Label", "FOCUSED")
        self.pass_check("Tab and Shift+Tab traverse from and back to Label")
        if self.args.swatch:
            self.swatch_check()
        if self.args.regressions:
            self.review_checks(settings)
        if self.args.extended:
            self.extra_checks(settings)

    def swatch_check(self):
        self.search("Highlight color")
        self.keys("enter", "sleep:0.23")
        self.shot("swatch-landed")
        accent = self.wait_named("Accent", "ENABLED")
        if self.args.baseline:
            print(f"BASELINE Accent swatch focused: {self.state(accent, 'FOCUSED')}", flush=True)
            return
        assert accent.get_role() == self.atspi.Role.RADIO_BUTTON
        assert self.state(accent, "CHECKED") and self.state(accent, "FOCUSED")
        self.keys("tab")
        self.wait_named("Red", "FOCUSED")
        self.keys("space")
        self.wait_named("Red", "FOCUSED", "CHECKED")
        self.pass_check("color result focused the selected swatch; Tab and Space selected the next one")

    def extents(self, node):
        return self.atspi.Component.get_extents(node, self.atspi.CoordType.WINDOW)

    def x11_pixel(self, x, y):
        x, y = self.place[0] + x, self.place[1] + y
        with self.lab.state_lock():
            display = self.lab.load()["display"]
            self.lab.require_xvfb(display)
            return subprocess.check_output(
                ["import", "-display", display["name"], "-window", "root", "-crop", f"1x1+{x}+{y}",
                 "-depth", "8", "rgb:-"], env=self.lab.env(XAUTHORITY=self.lab.xauthority), timeout=5,
            )

    def server_landing_checks(self):
        self.search("Remote Address")
        audit = self.lab.dir / "logs/relay.log"
        before = audit.stat().st_size

        def status_audit():
            with audit.open() as log:
                log.seek(before)
                return log.read()

        kit.relay_settings(self.lab, hold={"method": "server.status", "nth": 1, "ms": 4000})
        try:
            self.keys("sleep:0.20")  # Let the relay read the hold before sending the request.
            self.click_named("Remote Address", self.atspi.Role.LIST_ITEM)
            held = self.wait_for("held Settings status reply", lambda: re.search(
                r"(conn \d+ control) up holding the reply to server\.status", status_audit()))
            self.wait_named("Pair", "FOCUSED", "ENABLED")
            released = f"{held[1]} down released the held reply"
            assert released not in status_audit(), "Pair waited for the held status reply"
            self.pass_check("Remote Address focused Pair with the status reply still held")

            self.search("Tailscale")
            self.click_named("Tailscale", self.atspi.Role.LIST_ITEM)
            heading = self.wait_named("Server", "FOCUSED")
            assert "Checking the server" in heading.get_description(), heading.get_description()
            assert released not in status_audit(), "the status reply arrived before the loading focus check"
            self.pass_check("pointer selection focused the Server heading and reported that status was loading")
            self.wait_for("release of the Settings status reply", lambda: released in status_audit())
        finally:
            kit.relay_settings(self.lab, hold=None)
        self.wait_named("Enable Tailscale", "FOCUSED", "ENABLED")
        assert self.events.count("Enable Tailscale") == 1 and not self.named("Enable Built-in Tailscale", "FOCUSED")
        self.pass_check("Server landing waited for status and focused Enable Tailscale without opening a dialog")

    def tab_reveal_checks(self, settings):
        height = (self.display.window_size(settings)[1] if self.backend == "x11"
                  else self.display.window_buffer_rect(settings)[3])

        def fully_visible(name):
            def visible(root):
                control = self.find_named(root, name, ("FOCUSED",))
                if control is not None:
                    rect = self.extents(control)
                    if rect.height > 0 and 48 <= rect.y and rect.y + rect.height <= height:
                        return rect
                return None

            return self.read_app(f"{name} focused and fully in view", visible)

        self.search(self.SWITCH)
        self.keys("enter")
        fully_visible(self.SWITCH)
        for key, name in [("tab", "Tailscale device approval"), ("tab", "Tailscale failures"),
                          ("shift+tab", "Tailscale device approval")]:
            self.keys(key)
            fully_visible(name)
        self.pass_check("Tab and Shift+Tab kept detail controls visible after canceling the cue")

        self.keys("tab")
        failures = fully_visible("Tailscale failures")
        self.keys("tab", "sleep:0.15")
        self.wait_named("Search Settings", "FOCUSED")
        assert self.extents(self.wait_named("Tailscale failures")).y == failures.y, "sidebar Tab scrolled the detail page"
        self.pass_check("Tab into Search Settings preserved the detail offset")

        self.search("Prefer generated titles")
        self.keys("enter")
        fully_visible("Prefer generated titles")
        self.keys("tab")
        fully_visible("Startup command")
        self.pass_check("Tab revealed the entire Startup command field, not just its caret")

    def review_checks(self, settings):
        self.server_landing_checks()

        self.search("Dark Mode")
        self.keys("enter")
        tile = self.wait_named(self.THEME, "FOCUSED", "CHECKED")
        assert tile.get_role() == self.atspi.Role.RADIO_BUTTON
        self.keys("right")
        self.wait_named("Spotlight Preview B", "FOCUSED")
        assert self.state(tile, "CHECKED")
        self.keys("left")
        self.wait_named(self.THEME, "FOCUSED", "CHECKED")
        self.pass_check("first theme landing waited for the chosen tile; arrows moved focus without changing theme")

        self.tab_reveal_checks(settings)

        self.search("Font weight")
        self.keys("enter")
        heading = self.wait_named("Terminal", "FOCUSED")
        weight = self.wait_named("Weight")
        assert weight.get_description() in heading.get_description(), heading.get_description()
        assert "requires a variable-weight font" in heading.get_description(), heading.get_description()
        self.pass_check("disabled font weight reports the displayed value and reason")

        self.search("to: left")
        self.click_result("to: left", "Shortcuts › copy mode")
        heading = self.wait_named("Shortcuts", "FOCUSED")
        summary = heading.get_description()
        assert "←" in summary and "H" in summary, summary
        self.pass_check("read-only copy-mode landing reports the keys shown in the row")

        if self.backend != "x11" or self.args.motion == "off" or self.args.reduce_motion:
            return
        # The point is in the detail gutter, outside every row and the title/sidebar.
        width = self.display.window_size(settings)[0]
        gutter = lambda: self.x11_pixel(width - 30, 350)
        self.search("Sound volume")
        self.keys("enter", "sleep:0.14")
        slider = self.wait_named("Sound volume", "FOCUSED")
        value = self.atspi.Value.get_current_value(slider)
        before = gutter()
        deadline = time.monotonic() + 0.45
        assert self.atspi.Value.set_current_value(slider, value + 1)
        self.wait_for("sound volume changed by one stop", lambda: self.atspi.Value.get_current_value(slider) == value + 1)
        after = gutter()
        assert time.monotonic() < deadline, "pixel read missed the cancel interval"
        assert after != before, "the accessibility edit did not clear the veil"
        time.sleep(1.25)
        assert gutter() == after and self.atspi.Value.get_current_value(slider) == value + 1
        self.pass_check("AT-SPI SetValue changed one stop and removed the veil before cue expiry")

        self.search("Customize tabs")
        self.keys("enter", "sleep:0.14")
        row = self.wait_named("Customize tabs", "FOCUSED")
        rect = self.extents(row)
        x, y = rect.x + rect.width - 38, rect.y + rect.height // 2
        token = f"move:{x + self.place[0] - 10},{y + self.place[1]}"
        self.keys(token, token, "sleep:0.09")
        sidebar = lambda: self.x11_pixel(194, 400)
        hover_cue, veiled, sidebar_veiled = self.x11_pixel(x, y), gutter(), sidebar()
        time.sleep(1.55)
        assert self.x11_pixel(x, y) == hover_cue, "the veil changed the hovered target row"
        assert gutter() != veiled and sidebar() != sidebar_veiled, "hover canceled the veil or left a pane undimmed"
        self.pass_check("hover kept the target row unchanged while the detail pane and sidebar dimmed")

    def extra_checks(self, settings):
        self.search("Customize tabs")
        self.click_named("Customize tabs", self.atspi.Role.LIST_ITEM)
        button = self.wait_named("Customize tabs", "FOCUSED")
        assert button.get_role() == self.atspi.Role.PUSH_BUTTON
        assert not self.named("Tabs fill available space", "ENABLED")
        self.keys("space")
        self.wait_named("Tabs fill available space", "ENABLED")
        self.pass_check("pointer landing focused the disclosure without opening it; Space opened it")
        self.click_named("Back", self.atspi.Role.PUSH_BUTTON)
        self.wait_named("Customize tabs", "ENABLED")
        self.click_named("Forward", self.atspi.Role.PUSH_BUTTON)
        self.wait_named("Tabs fill available space", "ENABLED")
        self.search("No matching setting in this fixture")
        self.keys("esc")
        self.wait_named("Tabs fill available space", "ENABLED")
        self.pass_check("Back, Forward and Escape work after landing")

        self.search("Font size")
        self.keys("enter", "sleep:0.23")
        self.shot("font-size-landed")
        spin = self.wait_named("Font size", "FOCUSED")
        assert spin.get_role() == self.atspi.Role.SPIN_BUTTON
        value = self.atspi.Value.get_current_value(spin)
        self.keys("up")
        self.wait_for("focused Font size increased", lambda: self.atspi.Value.get_current_value(spin) > value)
        self.pass_check("specific font column and adjustable value received focus")

        self.search("Minimum size")
        self.keys("enter")
        self.wait_named("Minimum size ↔", "FOCUSED")
        self.keys("tab")
        height = self.wait_named("Minimum size ↕", "FOCUSED")
        value = self.atspi.Value.get_current_value(height)
        self.keys("up")
        self.wait_for("Up increased vertical padding", lambda: self.atspi.Value.get_current_value(height) > value)
        self.pass_check("minimum size landed on width and Tab continued to keyboard-adjustable height")

        self.search("Show window on launch")
        self.keys("enter", "sleep:0.23")
        self.shot("disabled-landed")
        heading = self.wait_named("General", "FOCUSED")
        assert "Not on Linux yet" in heading.get_description(), heading.get_description()
        assert not self.named("Show window on launch", "FOCUSABLE")
        self.pass_check("disabled setting has a reason and no operable tab stop")

        self.search("Serve over Tailscale")
        self.keys("enter", "sleep:0.23")
        self.shot("unavailable")
        heading = self.wait_named("Server", "FOCUSED")
        assert "not available in this state" in heading.get_description(), heading.get_description()
        assert not self.named("Serve over Tailscale", "FOCUSABLE")
        self.pass_check("hidden result focused the destination heading without changing server state")

        self.search("Use extended theme palette")
        self.keys("down", "enter")
        palette = self.wait_named("Use extended theme palette", "FOCUSED")
        assert palette.get_role() == self.atspi.Role.TOGGLE_BUTTON
        assert self.read_app("focused extended-palette switch count", lambda root: sum(
            node.get_name() == "Use extended theme palette" and self.state(node, "FOCUSED")
            for node, _ in walk(root))) == 1
        self.shot("duplicate-label-landed")
        self.pass_check("second extended-palette result focused one of the two identically named switches")

        self.search("Split Pane Right")
        self.keys("enter")
        slot = self.wait_for("shortcut recorder focused without recording", lambda: (
            self.named("Add Key", "FOCUSED") or self.named("Record Shortcut", "FOCUSED")))
        assert slot.get_description() == "Split Pane Right", slot.get_description()
        assert not self.named("Press keys", "FOCUSED")
        self.pass_check("shortcut landing focused the correct recorder without beginning recording")

        self.search("Tailscale sign-in")
        self.keys("enter", "sleep:0.23")
        switch = self.wait_named(self.SWITCH, "FOCUSED")
        self.shot("before-wheel")
        rect = self.atspi.Component.get_extents(switch, self.atspi.CoordType.WINDOW)
        x, y = self.place[0] + rect.x, self.place[1] + rect.y
        token = f"move:{x},{y}"
        self.keys(token, token, "scroll:-3" if self.backend == "x11" else "swipe:-35x5@18", "sleep:0.13")
        self.shot("after-wheel")
        new_rect = self.atspi.Component.get_extents(switch, self.atspi.CoordType.WINDOW)
        assert new_rect.y != rect.y, "the first scroll did not move the destination"
        time.sleep(0.95)
        assert self.atspi.Component.get_extents(switch, self.atspi.CoordType.WINDOW).y == new_rect.y
        self.pass_check("first user scroll moved the page without snap-back")

        self.search("Version")
        self.keys("enter")
        summary = self.wait_named("General", "FOCUSED")
        assert "rex-gui" in summary.get_description(), summary.get_description()
        self.pass_check("information result announces the version without an operable row")

        self.search(self.SWITCH)
        self.keys("enter")
        switch = self.wait_named(self.SWITCH, "FOCUSED")
        self.click_named(self.SWITCH, self.atspi.Role.TOGGLE_BUTTON)
        self.wait_for("first pointer click toggled the switch", lambda: self.state(switch, "PRESSED"))
        self.pass_check("the first pointer press canceled the cue without swallowing the click")

        self.search(self.SWITCH)
        self.keys("enter", "sleep:0.22")
        self.shot("before-deactivate")
        titles = WORKSPACE_TITLES_WITH_LEGACY if self.legacy_title else WORKSPACE_TITLE
        main = self.display.wait_for_window(titles, self.pid)
        self.display.activate(main)
        self.display.activate(settings)
        self.shot("after-reactivate")
        self.wait_named(self.SWITCH, "FOCUSED")
        self.pass_check("reactivating the window restored control focus without a new landing")
        self.search("Label")
        self.keys("enter")
        if self.backend == "x11":
            self.display.request_window_close(settings)
        else:
            self.keys("alt+F4")
        self.wait_for("closed Settings window", lambda: not any(t == "Settings" for _, t in self.display.windows()))
        self.pass_check("closing Settings during reveal left the main window running")

    def disable_animations(self):
        subprocess.run(["/usr/bin/gsettings", "set", "org.gnome.desktop.interface", "enable-animations", "false"],
                       env=self.lab.env(), check=True, timeout=5)

    def evidence_pages(self):
        self.click_named("Server", self.atspi.Role.LIST_ITEM)
        self.wait_named("Server", "SELECTED")
        self.keys("sleep:0.25")
        self.shot("server")
        self.click("settings-nav-remote-hosts")
        self.shot("remote-hosts")
        self.click("rh-add")
        self.wait_named("Address", "FOCUSED")
        self.keys("text:ssh://lab.example.test")
        self.shot("remote-host-add")
        self.keys("esc")

    def click_result(self, name, breadcrumb):
        self.click_named(name, self.atspi.Role.LIST_ITEM, breadcrumb)

    def click_named(self, name, role=None, description=None):
        def bounds(root):
            for node, _ in walk(root):
                if (node.get_name() == name and (role is None or node.get_role() == role)
                        and (description is None or node.get_description() == description)):
                    return self.atspi.Component.get_extents(node, self.atspi.CoordType.WINDOW)
            return None

        rect = self.read_app(f"clickable {name!r}", bounds)
        x = self.place[0] + rect.x + rect.width // 2
        y = self.place[1] + rect.y + rect.height // 2
        token = f"move:{x},{y}"
        self.keys(token, token, "sleep:0.17", "press:1", "sleep:0.17", "release:1")

    def finish(self):
        try:
            if hasattr(self, "listener"):
                self.listener.deregister("object:state-changed:focused")
            if self.bus:
                self.bus.close()
        finally:
            status = super().finish()
        return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="unused lab name")
    parser.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    parser.add_argument("--revision", required=True, type=kit.api_revision)
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--appearance", choices=("light", "dark"), default="dark")
    parser.add_argument("--motion", choices=("off", "natural", "snappy"), default="natural")
    parser.add_argument("--reduce-motion", action="store_true")
    parser.add_argument("--reduce-during-cue", action="store_true", help="capture switching the private desktop to reduced motion mid-cue")
    parser.add_argument("--clip", action="store_true")
    parser.add_argument("--extended", action="store_true", help="also exercise disclosures, adjustment, unavailable rows and scroll")
    parser.add_argument("--regressions", action="store_true", help="exercise loading, keyboard reveal and cue-cancellation regressions")
    parser.add_argument("--search-only", action="store_true", help="skip the Server and Remote Hosts stills")
    parser.add_argument("--matched-offset", action="store_true", help="start search with the target already visible")
    parser.add_argument("--untinted", action="store_true", help="use the neutral interface accent")
    parser.add_argument("--swatch", action="store_true", help="check the pane highlight color with its parent switch on")
    parser.add_argument("--baseline", action="store_true", help="capture focus on the unmodified app, without asserting landing")
    args = parser.parse_args()
    if args.clip and (args.backend != "x11" or args.out is None):
        parser.error("--clip requires X11 and --out")
    if args.reduce_during_cue and (args.clip or args.out is None or args.reduce_motion or args.motion == "off"):
        parser.error("--reduce-during-cue requires stills and starts with motion on")
    if args.out is not None:
        try:
            args.out = output_path(args.out)
        except (OSError, RuntimeError, ValueError) as error:
            parser.error(str(error))
    lab = SearchLab(args.name)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            parser.error("a fresh lab name is required")
        if args.out:
            args.out.mkdir(parents=True)
        probe = SearchProbe(lab, args)
        try:
            probe.run()
        except (Failed, AssertionError) as error:
            print(f"FAIL: {error}", file=sys.stderr)
            return 1
        finally:
            cleaned = probe.finish() == 0
            if cleaned and lab.dir.exists():
                shutil.rmtree(lab.dir)
        return 0 if cleaned else 1


if __name__ == "__main__":
    raise SystemExit(main())
