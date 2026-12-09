#!/usr/bin/env python3
"""Check window button preferences on a private GNOME or Xvfb desktop."""

import argparse
import ctypes as C
import json
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from core import Lab, is_installed_rex, is_workspace_title
from gnome import Gnome
from lab import backend, display_env, down, gui_start, rex_cli, rex_command, server_start, shot, x11_start
from smoke import BoundsFile

IDS = {"min", "max", "close"}


def wait(fn, what):
    end = time.monotonic() + 8
    while time.monotonic() < end:
        if value := fn():
            return value
        time.sleep(.05)
    raise AssertionError(what)


class Fixture(Lab):
    def preference(self, value):
        path = self.dir / "button-layout"
        temp = path.with_suffix(".next")
        temp.write_text(value)
        temp.replace(path)

    def env(self, **extra):
        return super().env(FLATPAK_USER_DIR=self.dir / "flatpak", **extra)

    def start_portal(self, env, *, role="portal", replace=False):
        log = self.dir / "logs" / f"{role}.log"
        ready = log.read_text().count("READY\n") if log.exists() else 0
        path = self.dir / ("button-layout" if role == "portal" else role)
        self.spawn(role, [sys.executable, "-I", "-B", str(Path(__file__).with_name("titlebar_portal.py")),
                          str(path), *(["--replace"] if replace else [])], env)
        wait(lambda: log.read_text().count("READY\n") > ready, "private settings portal")

    def spawn(self, role, argv, env, **kw):
        if role == "gnome-shell":
            self.start_portal(env)
        return super().spawn(role, argv, env, **kw)

    def start_x11(self, display):
        x11_start(self, display, "1400x900")
        address = self.dir / "logs/dbus-address"
        with address.open("wb") as log:
            self.spawn("dbus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                                f"--address=unix:path={self.run}/bus"], self.env(), stdout=log)
        bus = wait(lambda: address.read_text().strip(), "private bus")
        with self.edit_state() as state:
            state["dbus"] = bus
        self.start_portal(self.env(**display_env(self), DBUS_SESSION_BUS_ADDRESS=bus))


def advertise_csd(display):
    # Xvfb has no WM. Advertise exactly the two hints GPUI checks, on this
    # private server, without reparenting or taking over the window geometry.
    x, d = display.x, display.dpy
    root = x.XDefaultRootWindow(d)
    x.XChangeProperty.argtypes = [C.c_void_p, C.c_ulong, C.c_ulong, C.c_ulong, C.c_int, C.c_int,
                                  C.c_void_p, C.c_int]
    mk_atom = lambda name: x.XInternAtom(d, name, False)
    for prop, kind, value in ((b"_NET_SUPPORTING_WM_CHECK", 33, root),
                              (b"_NET_SUPPORTED", 4, mk_atom(b"_GTK_FRAME_EXTENTS"))):
        x.XChangeProperty(d, root, mk_atom(prop), kind, 32, 0, C.byref(C.c_ulong(value)), 1)
    x.XSync(d, False)


def run(args, lab):
    wayland = args.backend == "gnome"
    csd = args.backend != "ssd"
    lab.make()
    (lab.dir / "init.lua").write_text('''rex.action{
  name = "lab_titlebar_question", title = "Fixture question",
  run = function() return rex.ui.input{title = "Fixture question"} end,
}
''')
    server_start(lab, str(args.rex))
    lab.preference("unavailable")
    # Mark a populated first line independently of the window buttons' glyphs.
    shell = r"printf '\033[38;2;255;0;255mFIRST EDITABLE LINE '; exec /bin/sh -i"
    assert rex_cli(lab, ["new", "buttons", "-c", str(lab.home), "--", "/bin/sh", "-c", shell]) == 0
    if wayland:
        Gnome(lab).start("1400x900", private_system_bus=True)
    else:
        lab.start_x11(args.display)

    with backend(lab) as display:
        if not wayland and csd:
            advertise_csd(display)

        current = {}

        def launch(side, value, *, session="buttons", **settings):
            current.update(layout=side, folds=settings.get("toolbar_behavior", "always") != "always")
            lab.stop("gui")
            lab.preference(value)
            gui_start(lab, str(args.gui), session, False, json.dumps({"toolbar_layout": side,
                      "sidebar_width": 180., "preserve_sidebar_width": True, **settings}), False, "off",
                      True, x11_session_bus=not wayland, api_revision=args.revision)
            window = next(wid for wid, title in display.windows() if is_workspace_title(title))
            rect = (display.window_buffer_rect(window) if wayland
                    else (*display.window_place(window), *display.window_size(window)))
            return BoundsFile(lab.dir / "bounds.jsonl"), window, rect

        def click(target):
            x, y = target.center
            move = f"move:{rect[0]+x},{rect[1]+y}"
            display.run([move, "sleep:.1", move, "sleep:.12", "press:1", "sleep:.18", "release:1"])

        def expect(left, right, aligned=False):
            def matches(rows):
                buttons = sorted((name for name in IDS if name in rows), key=lambda name: rows[name].x)
                actual = tuple([name for name in buttons if (rows[name].center[0] < rect[2] / 2) == leading]
                               for leading in (True, False))
                return actual == (left, right) and rows
            rows = bounds.wait(f"buttons {left}:{right}", matches)
            if aligned:
                # A group in the sidebar's top row, or folding with it, is
                # centred on that row with the toggle. One over the stage
                # shares the pane header's row when the header is drawn.
                toggle = bounds.wait_for("toggle-sidebar").center[1]
                panes = [r for name, r in rows.items() if name.startswith("pane-close:")]
                header = min(panes, key=lambda r: r.y).center[1] if panes else toggle
                sidebar = "sidebar-new-session" in rows
                for names, side in ((left, "left"), (right, "right")):
                    in_row = current["folds"] or (sidebar and current["layout"] == side)
                    centre = toggle if in_row else header
                    assert all(abs(rows[name].center[1] - centre) <= 1 for name in names), (side, centre, rows)
            print("PASS", left, right, "aligned" if aligned else "", flush=True)
            return rows

        if not csd:
            bounds, _, rect = launch("left", "minimize:maximize,close")
            expect([], [])
            return

        bounds, _, rect = launch("left", "unavailable")
        expect(["min", "max", "close"], [], aligned=True)
        display.run(["ctrl+shift+b"])
        bounds.wait_gone("sidebar-new-session")
        expect(["min", "max", "close"], [], aligned=True)
        for side in ("left", "right"):
            bounds, window, rect = launch(side, ":close|close:")
            expect(["close"], [], aligned=True)
            for value, left, right in (("close:maximize,minimize", ["close"], ["max", "min"]),
                                       ("menu:", [], []), ("close", ["close"], []),
                                       ("close:", ["close"], []), (":close", [], ["close"]), (":", [], [])):
                lab.preference(value)
                expect(left, right, aligned=True)
                display.run(["ctrl+shift+b"])
                bounds.wait_gone("sidebar-new-session")
                expect(left, right, aligned=True)
                display.run(["ctrl+shift+b"])
                bounds.wait_for("sidebar-new-session")

        before_bad = (lab.dir / "logs/portal.log").read_text().count("sent wrong-type layout")
        lab.preference("wrong-type")
        wait(lambda: (lab.dir / "logs/portal.log").read_text().count("sent wrong-type layout") > before_bad,
             "portal sent a wrong-type layout")
        expect([], [])
        lab.preference("minimize:")
        expect(["min"], [])
        print("PASS portal still follows a valid layout after a wrong-type update", flush=True)

        if not wayland:
            bounds, window, rect = launch("above", ":minimize,maximize,close")
            expect([], ["min", "max", "close"])
            env = lab.env(**display_env(lab))
            xprop = ["xprop", "-id", hex(window)]
            prop = "_NET_WM_ALLOWED_ACTIONS"
            subprocess.run([*xprop, "-f", prop, "32a", "-set", prop, "_NET_WM_ACTION_CLOSE"], env=env, check=True)
            rows = expect([], ["close"])
            subprocess.run([*xprop, "-f", prop, "32a", "-set", prop, "_NET_WM_ACTION_MINIMIZE"], env=env, check=True)
            expect([], ["min"])
            click(rows["close"])
            assert window in [wid for wid, _ in display.windows()], "suppressed Close still closed the window"
            display.request_window_close(window)
            wait(lambda: window not in [wid for wid, _ in display.windows()], "WM close with button suppressed")
            print("PASS window-manager close is distinct from the suppressed Close button", flush=True)
            bounds, window, rect = launch("above", ":minimize,maximize,close")
            xprop = ["xprop", "-id", hex(window)]
            subprocess.run([*xprop, "-f", prop, "32a", "-set", prop, "_NET_WM_ACTION_CLOSE"], env=env, check=True)
            expect([], ["close"])
            subprocess.run([*xprop, "-remove", prop], env=env, check=True)
            expect([], ["min", "max", "close"])

        for side in ("above", "below"):
            bounds, _, rect = launch(side, "minimize,maximize,close:")
            expect(["min", "max", "close"], [])
            display.run(["ctrl+shift+k"])
            chip, picker = bounds.wait_for("session-chip"), bounds.wait_for("switcher")
            assert abs(chip.x - picker.x) <= 8, (side, chip, picker)
            print(f"PASS {side} picker anchored at x={picker.x}, session chip x={chip.x}", flush=True)

        if not wayland:
            for target in ("script-question-chip", "close"):
                bounds, window, rect = launch("right", ":close", script_questions_version=1,
                                               local_allow_script_questions=True)
                if "sidebar-new-session" in bounds.read():
                    display.run(["ctrl+shift+b"])
                bounds.wait_gone("sidebar-new-session")
                display.resize_window(window, rect[0], rect[1], 540, 450)
                rect = (*display.window_place(window), *display.window_size(window))
                bounds.wait("resized Close", lambda rows: (button := rows.get("close")) and button.x < 540)
                bounds.wait_gone("sidebar-new-session")
                display.run(["ctrl+shift+p"])
                bounds.wait_for("palette")
                clients = json.loads(subprocess.check_output(rex_command(lab, ["client", "list", "--json"]),
                                                            env=lab.env(), text=True, timeout=5))["clients"]
                [(client, sessions)] = [(c["client_id"], c["session_ids"]) for c in clients
                                         if c["connection_state"] == "connected" and c["info"]["name"] == "rex-gui"
                                         and c.get("session_ids")]
                [session] = sessions
                lab.spawn("question", rex_command(lab, ["-C", client, "--timeout", "25s", "do", "lab_titlebar_question",
                                                        "-s", session]), lab.env())
                bounds.wait_for("script-question-chip")
                display.run(["esc"])
                bounds.wait_gone("palette")
                chip = bounds.wait("floating question chip", lambda rows: (
                    chip if (chip := rows.get("script-question-chip")) and chip.y < 50 else None))
                close = bounds.wait_for("close")
                assert chip.x + chip.w <= close.x, (chip, close)
                if args.shots:
                    shutil.copyfile(shot(lab, target), args.shots / f"{lab.name}-{target}.png")
                click(chip if target == "script-question-chip" else close)
                if target == "script-question-chip":
                    bounds.wait_for("palette")
                    display.run(["esc"])
                else:
                    wait(lambda: window not in [wid for wid, _ in display.windows()], "close hit the wrong control")
                print(f"PASS separate {target} click in 540 px window", flush=True)
                lab.stop("question")

        bounds, window, rect = launch("right", "minimize:close,maximize", toolbar_behavior="hidden")
        expect([], [])
        display.run(["ctrl+shift+p", "text:Reveal Toolbar", "enter"])
        shown = expect(["min"], ["close", "max"], aligned=True)
        display.run([f"move:{rect[0]+rect[2]//2},{rect[1]+rect[3]//2}"])
        expect([], [])
        click(shown["close"])
        assert window in [wid for wid, _ in display.windows()], "folded Close kept its hit target"
        print("PASS folded Close has no hit target", flush=True)

        if args.shots:
            from PIL import Image

            # The old Close position can now belong to the sidebar. Use a
            # separate session so that click cannot change the pane we sample.
            assert rex_cli(lab, ["new", "first-line", "-c", str(lab.home), "--", "/bin/sh", "-c", shell]) == 0
            for mode in ("hidden", "hover"):
                bounds, _, rect = launch("right", "minimize,maximize,close:", session="first-line",
                                         pane_headers=mode, toolbar_behavior="always")
                rows = expect(["min", "max", "close"], [], aligned=True)
                display.run(["text:editable"])
                image = shot(lab, mode)
                shutil.copyfile(image, args.shots / f"{lab.name}-{mode}.png")
                x, y, _, _ = rect
                top = y + max(rows[name].y + rows[name].h for name in IDS)
                with Image.open(image) as frame:
                    mark = frame.convert("RGB").crop((x, y, x + 320, y + 130))
                    data = mark.tobytes()
                    pixels = [y + i // (3 * mark.width) for i in range(0, len(data), 3)
                              if data[i] > 225 and data[i+1] < 70 and data[i+2] > 220]
                assert pixels and min(pixels) >= top, (mode, top, min(pixels) if pixels else None)
                print(f"PASS {mode} first line starts at y={min(pixels)} below buttons ending at y={top}", flush=True)
                display.run(["ctrl+u"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    parser.add_argument("--backend", choices=("gnome", "x11", "ssd"), required=True)
    parser.add_argument("--rex", type=Path, required=True)
    parser.add_argument("--gui", type=Path, required=True)
    parser.add_argument("--revision", type=int, required=True)
    parser.add_argument("--display", help="optional Xvfb display number (for parallel runs)")
    parser.add_argument("--shots", type=Path, help="verify first-line pixels and save screenshots here (needs Pillow)")
    args = parser.parse_args()
    if not args.rex.is_file() or is_installed_rex(args.rex):
        parser.error("use a dedicated lab server binary")
    lab = Fixture(args.name)
    if lab.dir.exists():
        parser.error("use a fresh lab name")

    def interrupted(_sig, _frame):
        raise SystemExit("interrupted")

    for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, interrupted)
    try:
        run(args, lab)
    finally:
        if lab.dir.exists():
            lab.stop("question")
            lab.stop("portal")
            if down(lab):
                raise RuntimeError("lab did not stop")


if __name__ == "__main__":
    main()
