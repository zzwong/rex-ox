#!/usr/bin/env -S python3 -I -B
"""Qualify tab drops onto a second RandR monitor on a private managed Xvfb.

Uses RandR 1.5 logical monitors, not two physical connectors. The monitor
inventory is checked before GUI launch and after each drop.
"""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import re
import signal
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

import tab_drag_out as drag
from core import is_installed_rex
from managed_x11 import PANEL_HEIGHT, contained, private_x11_backend, reachable_title, start_xfwm
from ownership_gui import fresh_lab
from ownership_probe import ProbeFailure
from smoke import Failed, Rect
from terminal_bench import BenchError

SCREEN = (3200, 1050)
MONITORS = {"LabLeft": Rect(0, 0, 1600, 1050), "LabRight": Rect(1600, 0, 1600, 1050)}
TARGETS = {"second-center": (2400, 500), "second-top-right": (3197, 50),
           "second-bottom-right": (3197, 1047)}


def monitor_rects(text):
    rows = re.findall(r"^\s*\d+: [*+]*([^\s]+) (\d+)/\d+x(\d+)/\d+([+-]\d+)([+-]\d+)(?:\s.*)?$", text, re.M)
    result = {name: Rect(int(x), int(y), int(w), int(h)) for name, w, h, x, y in rows}
    header = re.search(r"^Monitors: (\d+)$", text, re.M)
    drag.need(header is not None and int(header[1]) == len(rows) == len(result),
              "could not parse the private RandR monitor inventory")
    return result


@contextmanager
def wide_screen():
    original = drag.SCREEN
    drag.SCREEN = SCREEN
    try:
        yield
    finally:
        drag.SCREEN = original


class SecondOutputDrag(drag.ProductDrag):
    def randr(self, *args):
        result = subprocess.run(["xrandr", *args], env=self.lab.env(**drag.kit.display_env(self.lab)),
                                text=True, capture_output=True, timeout=10)
        drag.need(result.returncode == 0, f"private RandR command failed: {result.stderr.strip()}")
        return result.stdout

    def inventory(self):
        for option in ("--listmonitors", "--listactivemonitors"):
            drag.need(monitor_rects(self.randr(option)) == MONITORS,
                      f"expected two active private RandR monitors ({option})")

    def launch(self, *args, **kwargs):
        if not getattr(self, "monitors_ready", False):
            # Xfwm's initial desktop size follows only the output-backed monitor.
            # Start it on the full framebuffer before subdividing that output.
            start_xfwm(self, SCREEN, drag.emit)
            outputs = re.findall(r"^(\S+) connected\b", self.randr("--query"), re.M)
            drag.need(outputs == ["screen"],
                      f"the second-output fixture needs one connected Xvfb output named 'screen'; got {outputs}")
            # Keep the authenticated adapter open: Xvfb resets its monitor
            # inventory on the last disconnect.
            self.randr("--setmonitor", "LabLeft", "1600/423x1050/278+0+0", "screen")
            self.randr("--setmonitor", "LabRight", "1600/423x1050/278+1600+0", "none")
            self.inventory()
            self.monitors_ready = True
        result = super().launch(*args, **kwargs)
        self.inventory()
        return result

    def primed_lane(self, layout, tabs, owner):
        drag.need(contained(self.frame(self.source), MONITORS["LabLeft"]),
                  "the source window is not wholly on the first monitor")
        self.prime_tabs(tabs, owner)
        beta = tabs[1]
        drag.emit(phase="second-output-fixture", monitors={name: [r.x, r.y, r.w, r.h]
                  for name, r in MONITORS.items()}, kind="RandR-1.5-logical-monitors",
                  physical_connectors=1, scale=drag.X11_SCALE)
        for case in TARGETS:
            self.surface = self.buffer(self.source)
            self.product_case(layout, case, beta, capture=bool(self.args.shots))

    def drag(self, lane, case, start, neighbor, traced):
        target = TARGETS[case]
        released = False
        try:
            self.keys("press:1")
            self.drag_motion(start, target)
            self.release()
            released = True
        finally:
            if not released:
                self.release()
        return target

    def placement(self, wid, target, tab_bounds, prefix):
        mapped = super().placement(wid, target, tab_bounds, prefix)
        self.inventory()
        monitor = MONITORS["LabRight"]
        area = Rect(monitor.x, PANEL_HEIGHT, monitor.w, monitor.h - PANEL_HEIGHT)
        frame = Rect(*mapped["visible_frame"])
        drag.emit(phase="second-output-placement", target=list(target), mapped_buffer=mapped["initial_bounds"],
                  mapped_frame=mapped["visible_frame"], output_work_area=drag.rect_values(area),
                  wholly_on_second_output=contained(frame, area), title_reachable=reachable_title(frame, area))
        drag.need(contained(frame, area) and reachable_title(frame, area),
                  f"tab window is not within the second output work area: {frame} vs {area}")
        return mapped


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--xfwm", required=True, type=Path)
    parser.add_argument("--revision", required=True, type=drag.kit.api_revision)
    parser.add_argument("--api-revision", type=drag.kit.api_revision)
    parser.add_argument("--shots", type=Path)
    args = parser.parse_args()
    args.backend, args.product, args.window_state = "x11", True, "floating"
    args.layout, args.clip = ["above"], False
    drag.validate_fixture_args(parser, args)
    if not args.bin.is_file() or not os.access(args.bin, os.X_OK):
        parser.error("use a built marker-enabled rex-gui binary")
    if not args.rex.is_file() or not os.access(args.rex, os.X_OK) or is_installed_rex(args.rex):
        parser.error("use a separate Rex server fixture")
    lab = drag.DragLab(args.name)
    if args.shots and (not args.shots.is_dir() or args.shots.resolve().is_relative_to(lab.dir)):
        parser.error("put screenshots in an existing directory outside the lab")
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    os.environ["GPUI_X11_SCALE_FACTOR"] = str(drag.X11_SCALE)
    check = SecondOutputDrag(lab, args)
    drag.emit(phase="binary", backend="x11", revision=args.revision, sha256=drag.digest(args.bin))
    with wide_screen(), private_x11_backend(True), fresh_lab(lab, args.rex), check.display_connection:
        status = check.run()
    drag.emit(phase="teardown", processes_remaining=0)
    return status


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Failed, ProbeFailure, BenchError, ValueError, subprocess.TimeoutExpired) as error:
        sys.exit(f"FAIL {error}")
