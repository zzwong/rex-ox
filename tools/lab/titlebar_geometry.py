#!/usr/bin/env python3
"""Check title-bar geometry and distinct click targets on a private Xvfb display."""

import argparse
import json
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from core import is_installed_rex, is_workspace_title
from lab import backend, down, gui_start, rex_command, server_start, shot
from smoke import BoundsFile
from titlebar_buttons import Fixture, advertise_csd, wait


def run(args, lab):
    from PIL import Image

    server_start(lab, str(args.rex))
    lab.preference("unavailable")
    lab.start_x11(args.display)

    def cmd(*argv):
        return subprocess.check_output(rex_command(lab, list(argv)), env=lab.env(), text=True, timeout=8)

    def view(session):
        return json.loads(cmd("session", "inspect", session, "--json"))

    def blocks(session):
        return {b["block_id"] for w in view(session)["windows"] for layer in w["layers"] for b in layer["blocks"]}

    def save(label):
        path = shot(lab, label)
        if args.shots:
            shutil.copyfile(path, args.shots / f"{lab.name}-{label}.png")
        return path

    with backend(lab) as display:
        advertise_csd(display)

        def launch(session, value, **settings):
            lab.stop("gui")
            lab.preference(value)
            gui_start(lab, str(args.gui), session, False, json.dumps({"toolbar_layout": "right", "sidebar_width": 180,
                      "preserve_sidebar_width": True, **settings}), False, "off", True, x11_session_bus=True,
                      api_revision=args.revision)
            wid = next(w for w, title in display.windows() if is_workspace_title(title))
            return BoundsFile(lab.dir / "bounds.jsonl"), wid

        def move(button):
            x, y = display.window_place(wid)
            bx, by = button.center
            return f"move:{x + bx},{y + by}"

        def click(button):
            display.run([move(button), "sleep:.12", "press:1", "sleep:.18", "release:1"])

        if args.case in ("grid", "all"):
            # The shell writes its current kernel PTY size to a private file.
            for mode in ("hidden", "hover"):
                session = f"grid-{mode}"
                shell = (r"printf '\033[38;2;255;0;255mFIRST LINE '; "
                         f"while :; do stty size > {session}.new; mv {session}.new {session}; sleep .1; done")
                cmd("new", session, "-c", str(lab.home), "--", "/bin/sh", "-c", shell)
                grid_path = lab.home / session
                bounds, wid = launch(session, "unavailable", pane_headers=mode)
                bounds.wait_for("sidebar-new-session")
                x, y = display.window_place(wid)

                def sample(label):
                    time.sleep(.5)
                    image = save(f"{mode}-{label}")
                    with Image.open(image) as frame:
                        crop = frame.convert("RGB").crop((x, y, x + 320, y + 150))
                        data = crop.tobytes()
                    first = min(i // (3 * crop.width) for i in range(0, len(data), 3)
                                if data[i] > 225 and data[i+1] < 70 and data[i+2] > 220)
                    return tuple(map(int, grid_path.read_text().split())), first

                baseline = sample("fallback")
                lab.preference(":")
                bounds.wait_gone("close")
                empty = sample("empty")
                lab.preference("minimize,maximize,close:")
                left = bounds.wait("left Close", lambda rows: (b := rows.get("close")) and b.x < 160 and b)
                opposite = sample("opposite")
                assert baseline == empty, (mode, baseline, empty)
                assert empty[1] < left.y + left.h <= opposite[1], (mode, left, empty, opposite)
                assert empty[0][0] > opposite[0][0] and empty[0][1] == opposite[0][1], (mode, empty, opposite)
                print(f"PASS {mode} PTY (rows, cols), first line y: fallback {baseline}; empty {empty}; opposite {opposite}", flush=True)

        if args.case in ("panes", "all"):
            cmd("new", "panes", "-c", str(lab.home))
            cmd("split", "-s", "panes", "--ratio", "16")
            windows = json.loads(cmd("session", "inspect", "panes", "--json"))["windows"]
            [tab] = windows
            block = tab["focused_block_id"]
            # Keep the pane narrow in pixels without tripping the terminal's minimum-column guard.
            bounds, wid = launch("panes", "minimize:maximize,close", pane_headers="always", font_size=10)
            if "sidebar-new-session" in bounds.read():
                display.run(["ctrl+shift+b"])
            bounds.wait_gone("sidebar-new-session")
            split = bounds.wait_for(f"pane-split-right:{block}")
            toggle = bounds.wait_for("toggle-sidebar")
            assert toggle.x + toggle.w <= split.x, (toggle, split)
            save("narrow-headers")
            before = blocks("panes")
            click(split)
            wait(lambda: len(blocks("panes") - before) == 1, "split click created another pane")
            assert "sidebar-new-session" not in bounds.read()
            click(bounds.wait_for("toggle-sidebar"))
            bounds.wait_for("sidebar-new-session")
            assert len(blocks("panes") - before) == 1
            print(f"PASS distinct narrow Split Right {split} and Toggle Sidebar {toggle}", flush=True)
            display.run(["ctrl+shift+b"])
            bounds.wait_gone("sidebar-new-session")
            lab.preference(":close")
            bounds.wait_gone("max")
            cmd("api", "call", "-s", "panes", "session.float_block",
                json.dumps({"block_id": block, "bounds": [0.45, 0.0, 0.55, 0.6]}))
            bounds.wait_for(f"pane-minimize:{block}")
            float_close = bounds.wait_for(f"pane-close:{block}")
            window_close = bounds.wait_for("close")
            assert float_close.x + float_close.w <= window_close.x, (float_close, window_close)
            save("float-close")
            click(float_close)
            wait(lambda: block not in blocks("panes"), "float Close removed its pane")
            assert wid in [w for w, _ in display.windows()]
            click(bounds.wait_for("close"))
            wait(lambda: wid not in [w for w, _ in display.windows()], "window Close removed the workspace")
            print(f"PASS distinct floating Close Pane {float_close} and Close Window {window_close}", flush=True)

        if args.case in ("tabs", "all"):
            cmd("new", "tabs", "-c", str(lab.home))
            bounds, wid = launch("tabs", ":", toolbar_layout="above")
            x, y = display.window_place(wid)
            display.resize_window(wid, x, y, 1000, 600)
            for i in range(1, 10):
                cmd("window", "new", "-s", "tabs", f"Tab {i}")
            session = view("tabs")
            active = session["active_window_id"]
            pill = f"pill:{active}"
            bounds.wait_for(pill)
            save("tabs-empty")
            lab.preference(":minimize,maximize,close")
            bounds.wait_for("max")
            save("tabs-trio")
            selected = bounds.wait_for(pill)
            assert view("tabs")["active_window_id"] == active
            print("PASS selected last tab stayed visible when the toolbar lost 96 px", flush=True)

            def narrow(width):
                before = bounds.wait_for("toolbar-settings")
                display.resize_window(wid, x, y, width, 600)
                bounds.wait("narrower toolbar", lambda rows: "toolbar-settings" in rows
                            and rows["toolbar-settings"].x < before.x)

            narrow(840)
            selected = bounds.wait_for(pill)
            assert selected.x + selected.w <= bounds.wait_for("toolbar-activity").x
            assert view("tabs")["active_window_id"] == active
            print("PASS selected last tab stayed visible after narrowing the window", flush=True)
            display.run([move(selected), "scroll:-20"])
            bounds.wait_gone(pill)
            narrow(760)
            assert pill not in bounds.read()
            lab.preference(":")
            bounds.wait_gone("max")
            assert pill not in bounds.read()
            assert view("tabs")["active_window_id"] == active
            print("PASS changing layout does not reset manual tab scroll", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    parser.add_argument("--rex", type=Path, required=True)
    parser.add_argument("--gui", type=Path, required=True)
    parser.add_argument("--revision", type=int, required=True)
    parser.add_argument("--display", required=True)
    parser.add_argument("--case", choices=("grid", "panes", "tabs", "all"), default="all")
    parser.add_argument("--shots", type=Path)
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
            lab.stop("portal")
            if down(lab):
                raise RuntimeError("lab did not stop")


if __name__ == "__main__":
    main()
