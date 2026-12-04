#!/usr/bin/env -S python3 -I -B
"""Check Compose isolation across tab-menu dismissal on a private display."""

import argparse
from ctypes import c_int, c_uint, c_void_p
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from core import Lab, is_installed_rex, wait_for
from gnome import Gnome
from ownership_audit import workspace_welcomes
from smoke import Failed, Smoke, tailscale_fixture

COMPOSE = '<Multi_key> <apostrophe> <e> : "é" eacute\n<dead_acute> <e> : "é" eacute\n'
PENDING = "lab$ echo SHIFT"
REPEAT_DELAY = 1200
REPEAT_INTERVAL = 1700


def set_repeat(display, enabled):
    rate = display.x.XkbSetAutoRepeatRate
    rate.argtypes, rate.restype = [c_void_p, c_uint, c_uint, c_uint], c_int
    if not rate(display.dpy, 0x100, REPEAT_DELAY, REPEAT_INTERVAL):  # XkbUseCoreKbd
        raise Failed("could not set the private X server's repeat rate")
    toggle = display.x.XAutoRepeatOn if enabled else display.x.XAutoRepeatOff
    toggle.argtypes = [c_void_p]
    toggle(display.dpy)
    display.x.XSync(display.dpy, 0)


class ComposeCheck(Smoke):
    SESSION = "compose-lab"

    def setup(self, revision):
        lab = self.lab
        kit._server_start(lab, self.rex)
        self.cli(["new", self.SESSION, "-c", str(lab.home)])
        compose_file = lab.home / ".XCompose"
        compose_file.write_text(COMPOSE)
        os.environ.update(LC_CTYPE="C.UTF-8", XCOMPOSEFILE=str(compose_file), XMODIFIERS="@im=none")
        if self.backend == "x11":
            kit.x11_start(lab, None, "1280x800")
        else:
            for key, value in (("sources", "[('xkb', 'us')]"), ("xkb-options", "['compose:menu']")):
                subprocess.run(["gsettings", "set", "org.gnome.desktop.input-sources", key, value],
                               env=lab.env(GSETTINGS_BACKEND="keyfile"), check=True, timeout=10)
            Gnome(lab).start("1400x900")
        self.display = self.display_connection.enter_context(kit.backend(lab))
        if self.backend == "x11":
            self.display_connection.callback(self.display.release_held)
        control = lab.dir / "relay.json"
        control.write_text("{}\n")
        lab.spawn("relay", [sys.executable, "-I", "-B", str(Path(kit.__file__).with_name("relay.py")),
                            str(lab.relay_sock), str(lab.sock), str(control), "--audit-ownership"], lab.env())
        wait_for(lab.relay_sock, 10, "private relay listener")
        self.gui_path = tailscale_fixture(lab.dir)
        self.open_gui({"toolbar_layout": "left", "sidebar_width": 320}, relay=True)
        self.wait_attached(self.session_id())
        self.pane = self.focused_block()
        _, self.tab_rect = self.bounds.find(suffix="w:" + self.active_tab())
        self.bounds.wait_for("pane-split-right:" + self.pane)
        audit = (lab.dir / "logs/relay.log").read_text()
        pid = lab.load()["procs"]["gui"]["pid"]
        revisions = {rev for conn, rev, _, peer, state in workspace_welcomes(audit)
                     if peer == pid and state == "fresh" and f"conn {conn} control up request session.attach " in audit}
        if revisions != {revision}:
            raise Failed(f"expected workspace revision r{revision}, saw {sorted(revisions)}")
        print(f"PASS {self.backend} workspace selected r{revision}", flush=True)
        self.wait_line("lab$")

    def capture(self):
        return self.cli(["capture", "-s", self.SESSION, "-b", self.pane, "--trim"]).strip().splitlines()

    def wait_line(self, *expected):
        last = []

        def read():
            nonlocal last
            last = self.capture()
            return last if last and last[-1] in expected else None

        try:
            return self.wait_for(f"pane line among {expected!r}", read, timeout=5)
        except Failed as error:
            raise Failed(f"{error}; pane read {last!r}") from None

    def open_menu(self):
        self.hover(self.tab_rect)
        if self.backend == "gnome":
            self.display.held_click(3, 0.16)
        else:
            self.keys("rclick")

    def click_pane(self):
        x, y = self.place
        self.keys(f"move:{x + 625},{y + 355}")
        if self.backend == "gnome":
            self.display.held_click(1, 0.16)
        else:
            self.keys("click")

    def prepare_line(self):
        self.click_pane()
        self.keys("ctrl+u", "text:echo SHIFT")
        return self.wait_line(PENDING)

    def physical(self, code):
        if self.backend == "x11":
            self.display.key(code + 8, True)
            self.display.key(code + 8, False)
            self.display._flush(0.08)
        else:
            self.display.result(
                "let t = imports.gi.GLib.get_monotonic_time();"
                f" global._labKb.notify_key(t, {code}, imports.gi.Clutter.KeyState.PRESSED);"
                f" global._labKb.notify_key(t + 1000, {code}, imports.gi.Clutter.KeyState.RELEASED);"
                " JSON.stringify(true)")

    def x11_case(self, layout, mode, save):
        display = self.display
        set_repeat(display, mode != "repeat-off")
        pending = self.prepare_line()
        self.open_menu()
        save("menu")
        intl = layout == "altgr"
        if intl:
            self.physical(127)  # Menu is Compose with compose:menu.
        # Send the physical key, not the keysym that changes when the modifier is released.
        modifier, key = (108, 48) if intl else (50, 118)
        display.key(modifier, True)
        display.key(key, True)
        started = time.monotonic()
        display._flush(0.08)
        self.click_pane()
        display.key(modifier, False)
        display._flush(0.05)
        if mode in ("focus-held", "focus-released"):
            display.x.XSetInputFocus(display.dpy, 0, 0, 0)  # None, not the pointer's window.
            display._flush(0.12)
            if mode == "focus-released":
                display.key(key, False)
                display._flush(0.08)
            self.focus_main_window()
        if mode != "focus-released":
            # Wait for one real server repeat, with the modifier already up.
            elapsed = time.monotonic() - started
            if elapsed >= REPEAT_DELAY / 1000:
                raise Failed("click or focus change did not finish before the repeat deadline")
            time.sleep(1.8 - elapsed)
            display.key(key, False)
            display._flush(0.12)
        if self.capture() != pending:
            raise Failed("the held key changed the pane before the next fresh key")
        if not intl:
            self.physical(40)
        self.physical(18)
        expected = PENDING + ("e" if intl else "'e")
        after = self.wait_line(expected, PENDING + "é")
        save("typed")
        # A new press of the same physical key must still start Compose.
        self.physical(40 if intl else 110)
        if not intl:
            self.physical(40)
        self.physical(18)
        self.wait_line(after[-1] + "é")
        save("fresh-compose")
        ok = after == [*pending[:-1], expected]
        print(f"{'PASS' if ok else 'FAIL'} {layout} {mode}: {after[-1]!r}, expected {expected!r}; fresh press produced é",
              flush=True)
        return ok

    def wayland_case(self, save):
        pending = self.prepare_line()
        self.open_menu()
        save("menu")
        self.physical(127)
        self.physical(40)
        self.click_pane()
        if self.capture() != pending:
            raise Failed("menu input changed the pane before the next fresh key")
        self.physical(18)
        self.wait_line(PENDING + "e")
        save("typed")
        for code in (127, 40, 18):
            self.physical(code)
        self.wait_line(PENDING + "eé")
        save("fresh-compose")
        print("PASS Wayland menu Compose stays out of the pane; fresh Compose produces é", flush=True)
        return True


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name")
    p.add_argument("--bin", required=True, type=Path)
    p.add_argument("--rex", required=True, type=Path)
    p.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    p.add_argument("--revision", required=True, type=kit.api_revision, help="expected workspace revision")
    p.add_argument("--api-revision", type=kit.api_revision, help="optional client revision cap")
    p.add_argument("--shots", type=Path, help="existing directory for screenshots")
    args = p.parse_args()
    if not args.rex.is_file() or is_installed_rex(args.rex):
        p.error("use a separate Rex server fixture")
    if not args.bin.is_file():
        p.error("use a built rex-gui binary")
    lab = Lab(args.name)
    if args.shots and (not args.shots.is_dir() or args.shots.resolve().is_relative_to(lab.dir)):
        p.error("put screenshots in an existing directory outside the lab")

    def run_case(name, func):
        def save(step):
            if args.shots:
                stem = f"{lab.name}-{name}-{step}"
                shutil.copyfile(kit.shot(lab, stem), args.shots / (stem + ".png"))
        return func(save)

    def interrupted(signum, _frame):
        raise SystemExit(128 + signum)

    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, interrupted)
    check = ComposeCheck(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.api_revision)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            p.error("use a fresh lab name")
        try:
            check.setup(args.revision)
            if args.backend == "gnome":
                return 0 if run_case("compose", check.wayland_case) else 1
            results = []
            for layout, variant, option in (("altgr", "intl", "menu"), ("insert", "basic", "ins")):
                subprocess.run(["setxkbmap", "-layout", "us", "-variant", variant, "-option", "",
                                "-option", "compose:" + option], env=lab.env(**kit.display_env(lab)),
                               check=True, timeout=10)
                time.sleep(0.3)
                for mode in ("repeat-off", "repeat-on", "focus-held", "focus-released"):
                    results.append(run_case(f"{layout}-{mode}", lambda save: check.x11_case(layout, mode, save)))
            return 0 if all(results) else 1
        finally:
            if check.finish():
                raise Failed("lab processes survived teardown")
            shutil.rmtree(lab.dir)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Failed as error:
        sys.exit(f"FAIL {error}")
