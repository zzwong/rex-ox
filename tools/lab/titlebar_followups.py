#!/usr/bin/env python3
"""Check folded window buttons and settings portal replacement on a private desktop."""

import argparse
import json
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from core import is_installed_rex, is_workspace_title
from gnome import Gnome
from lab import (API_MAX_REVISION, API_MIN_REVISION, backend, display_env, down, gui_start, relay_start,
                 rex_cli, server_start, shot)
from recording import record
from smoke import BoundsFile, Failed
from titlebar_buttons import IDS, Fixture, advertise_csd, wait

REVEAL = ["ctrl+shift+p", "text:Reveal Toolbar", "enter"]


def buttons_at(bounds, width):
    buttons = {name: rect for name, rect in bounds.read().items() if name in IDS}
    ordered = sorted(buttons, key=lambda name: buttons[name].x)
    return tuple([name for name in ordered if (buttons[name].center[0] < width / 2) == leading]
                 for leading in (True, False))


def folded(lab, display, bounds, rect, save, record_to):
    from PIL import Image

    x, y, width, height = rect
    middle = f"move:{x + width // 2},{y + height // 2}"
    samples = lab.home / "grids"
    log = lab.dir / "logs/portal.log"
    checks = []

    def sample(label, *, visible=False):
        if visible:
            bounds.wait_for("close")
            bounds.wait_for("toggle-sidebar")
            assert buttons_at(bounds, width) == (["close"], [])
        else:
            bounds.wait("folded controls", lambda rows: not (IDS | {"toggle-sidebar"}) & rows.keys())
        time.sleep(.45)
        image = save(label)
        grids = samples.read_text().splitlines()
        with Image.open(image) as frame:
            crop = frame.convert("RGB").crop((x + 125, y, x + 380, y + 150))
            pixels = crop.tobytes()
            first = min(i // (3 * crop.width) for i in range(0, len(pixels), 3)
                        if pixels[i] > 225 and pixels[i + 1] < 70 and pixels[i + 2] > 220)
        grid = tuple(map(int, grids[-1].split()))
        assert grid[0] > 20 and grid[1] > 40, grid
        checks.append((label, grid, first))
        print(f"{label}: PTY {grid[0]} rows × {grid[1]} columns, first line y={first}", flush=True)
        return len(grids)

    def change(value):
        message = f"sent layout {value}\n"
        count = log.read_text().count(message)
        lab.preference(value)
        wait(lambda: log.read_text().count(message) > count, "portal emitted the new layout")

    display.run([middle])
    baseline = sample("folded-empty")
    change("close:")
    sample("folded-left")
    display.run(REVEAL)
    sample("revealed-left", visible=True)
    display.run([middle])
    sample("refolded-left")
    change(":close")
    sample("folded-right")
    if record_to:
        change("close:")
        path = record(lab, "reveal.mp4", 5, 20, None, ["sleep:.5", *REVEAL, "sleep:1", middle])
        shutil.copyfile(path, record_to)
    geometry = {(grid, first) for label, grid, first in checks if label != "revealed-left"}
    assert len(geometry) == 1, f"folded desktop layouts moved the terminal: {checks}"
    assert all(grid == checks[0][1] for _, grid, _ in checks), checks
    assert not (changes := samples.read_text().splitlines()[baseline:]), f"PTY resized during interaction: {changes}"
    print("PASS all folded layouts keep the first line in place, including after reveal and refold", flush=True)
    print("PASS no PTY resize while moving buttons, revealing or refolding", flush=True)


def restarted(lab, display, bounds, width, save):
    env = lab.env(**display_env(lab))
    if not env.get("DBUS_SESSION_BUS_ADDRESS"):
        env["DBUS_SESSION_BUS_ADDRESS"] = lab.load()["dbus"]
    log = lab.dir / "logs/portal.log"
    failures = []

    def expect(label, left, right, *, show=True):
        expected = (left, right)
        try:
            bounds.wait(label, lambda _: buttons_at(bounds, width) == expected, timeout=4)
        except Failed:
            actual = buttons_at(bounds, width)
            failures.append(f"{label}: expected {expected}, saw {actual}")
            print(f"FAIL {failures[-1]}", flush=True)
        else:
            print(f"PASS {label}: {expected}", flush=True)
        if show:
            save(label)

    def replace(value, *, handoff=False):
        lab.stop("portal")
        lab.preference(value)
        lab.start_portal(env, replace=handoff)

    expect("portal-initial", [], ["close"])
    replace("minimize:")
    expect("portal-replacement", ["min"], [])
    lab.preference("maximize:")
    expect("portal-live", ["max"], [])
    if failures:
        raise AssertionError("; ".join(failures))

    # With no sidebar, unexpected fallback buttons would add a title strip.
    display.run(["ctrl+shift+b"])
    bounds.wait_gone("sidebar-new-session")
    lab.preference(":")
    bounds.wait("explicitly empty layout", lambda rows: not IDS & rows.keys())
    samples = lab.home / "grids"
    wait(lambda: samples.exists() and samples.read_text().splitlines(), "initial PTY grid")
    time.sleep(.6)
    grids = samples.read_text().splitlines()
    start = bounds.path.stat().st_size

    def assert_no_owner():
        reply = subprocess.check_output(
            ["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
             "--object-path", "/org/freedesktop/DBus", "--method", "org.freedesktop.DBus.NameHasOwner",
             "org.freedesktop.portal.Desktop"], env=env, text=True, timeout=5)
        assert reply.strip() == "(false,)", reply

    lab.stop("portal")
    assert_no_owner()
    time.sleep(1)
    assert_no_owner()
    with bounds.path.open("rb") as trace:
        trace.seek(start)
        button_changes = [entry["id"] for line in trace if (entry := json.loads(line))["id"] in IDS]
    grid_changes = samples.read_text().splitlines()[len(grids):]
    assert not button_changes and not grid_changes, (
        f"portal had no owner: button changes {button_changes}, PTY {grids[-1]} → {grid_changes}")
    print(f"PASS no portal owner: no buttons or PTY resize ({grids[-1]})", flush=True)

    lab.preference("unavailable")
    lab.start_portal(env)
    expect("portal-missing", ["min", "max", "close"], [])
    if failures:
        raise AssertionError("; ".join(failures))

    replace(":close|minimize:")
    expect("portal-startup-signal", ["min"], [], show=False)
    (lab.dir / "portal-obsolete").write_text("hold:close:")
    obsolete_log = lab.dir / "logs/portal-obsolete.log"
    lab.start_portal(env, role="portal-obsolete", replace=True)
    wait(lambda: "read layout hold:close:" in obsolete_log.read_text(), "former owner received the held read")
    replace(":maximize", handoff=True)
    expect("portal-current", [], ["max"], show=False)
    start = bounds.path.stat().st_size
    (lab.dir / "portal-obsolete.release").touch()
    wait(lambda: "sent held layout reply and signal" in obsolete_log.read_text(), "former owner finished the read")
    time.sleep(.6)
    with bounds.path.open("rb") as trace:
        trace.seek(start)
        assert not any(json.loads(line)["id"] in IDS for line in trace), "obsolete owner changed button bounds"
    expect("portal-obsolete-ignored", [], ["max"], show=False)
    assert not failures, failures
    assert "read layout unavailable" in log.read_text(), "missing preference was not read from its owner"


def run(args, lab):
    server_start(lab, str(args.rex))
    relay_start(lab, audit_resume=True)
    lab.preference(":" if args.case == "folded" else ":close")
    # Report real kernel PTY changes without filling the terminal with test output.
    shell = (r"printf '\033[17G\033[38;2;255;0;255mFIRST EDITABLE LINE'; "
             'while :; do grid=$(stty size); if [ "$grid" != "$last" ]; then '
             'printf "%s\\n" "$grid" >> grids; last=$grid; fi; sleep .05; done')
    assert rex_cli(lab, ["new", "buttons", "-c", str(lab.home), "--", "/bin/sh", "-c", shell]) == 0
    wayland = args.backend == "gnome"
    if wayland:
        Gnome(lab).start("1400x900", private_system_bus=True)
    else:
        lab.start_x11(args.display)

    def save(label):
        image = shot(lab, label)
        if args.shots:
            shutil.copyfile(image, args.shots / f"{lab.name}-{label}.png")
        return image

    with backend(lab) as display:
        if not wayland:
            advertise_csd(display)
        settings = {"toolbar_layout": "right", "sidebar_width": 180, "preserve_sidebar_width": True,
                    "pane_headers": "hidden", "toolbar_behavior": "hidden" if args.case == "folded" else "always"}
        gui_start(lab, str(args.gui), "buttons", True, json.dumps(settings), False, "natural", True,
                  x11_session_bus=not wayland, api_revision=args.cap)
        audit = (lab.dir / "logs/relay.log").read_text()
        revisions = {int(revision) for revision in re.findall(r"control down welcome r(\d+)\b", audit)}
        assert revisions == {args.revision}, revisions
        print(f"PASS GUI selected r{args.revision}", flush=True)
        window = next(w for w, title in display.windows() if is_workspace_title(title))
        rect = (display.window_buffer_rect(window) if wayland
                else (*display.window_place(window), *display.window_size(window)))
        bounds = BoundsFile(lab.dir / "bounds.jsonl")
        bounds.wait_for("sidebar-new-session")
        if args.case == "folded":
            folded(lab, display, bounds, rect, save, args.record)
        else:
            restarted(lab, display, bounds, rect[2], save)
        assert window in [w for w, title in display.windows() if is_workspace_title(title)], "workspace window was replaced"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--display", help="optional Xvfb display number (for parallel runs)")
    parser.add_argument("--case", choices=("folded", "restart"), required=True)
    parser.add_argument("--rex", type=Path, required=True)
    parser.add_argument("--gui", type=Path, required=True)
    revisions = range(API_MIN_REVISION, API_MAX_REVISION + 1)
    parser.add_argument("--revision", type=int, choices=revisions, required=True, help="expected revision")
    parser.add_argument("--cap", type=int, choices=revisions, help="override the client's offer")
    parser.add_argument("--shots", type=Path, help="save screenshots in an existing directory")
    parser.add_argument("--record", type=Path, help="save the X11 reveal and refold clip")
    args = parser.parse_args()
    if args.record and (args.backend, args.case) != ("x11", "folded"):
        parser.error("recording requires the folded case on X11")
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
            lab.stop("portal-obsolete")
            lab.stop("portal")
            if down(lab):
                raise RuntimeError("lab did not stop")


if __name__ == "__main__":
    main()
