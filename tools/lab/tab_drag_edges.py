#!/usr/bin/env -S python3 -I -B
"""Qualify output-edge tab drops and WM-granted repeat activation on private Xfwm."""

import argparse
from contextlib import suppress
import math
import os
from pathlib import Path
import re
import signal
import stat
import shutil
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from core import is_installed_rex
from managed_x11 import private_x11_backend
from ownership_gui import fresh_lab
from ownership_probe import ProbeFailure
from presenter_window import digest
from smoke import Failed
from tab_drag_out import (DragLab, ProductDrag, SCREEN, X11_SCALE, classify, emit,
                          need, read_trace, validate_fixture_args)
from terminal_bench import BenchError


def edge_targets(screen):
    width, height = screen
    return {
        "top": (width // 2, 1),
        "bottom": (width // 2, height - 2),
        "left": (1, height // 2),
        "right": (width - 2, height // 2),
        "top-left": (1, 1),
        "top-right": (width - 2, 1),
        "bottom-left": (1, height - 2),
        "bottom-right": (width - 2, height - 2),
    }


def above_all(stacking, target, others):
    return (target in stacking and all(other in stacking and stacking.index(target) > stacking.index(other)
                                       for other in others))


POSITIONED = "tab-drop-placement"
REQUESTED = "tab-drop-requested-bounds"
MARKER = re.compile(rf"\b({POSITIONED}|{REQUESTED})\b")
NUMBER = re.compile(r"-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?")


def placement_markers(text):
    for line in text.splitlines():
        if not MARKER.search(line):
            continue
        parts = line.split()
        need(len(parts) >= 2, f"malformed tab placement marker: {line!r}")
        stamp, kind, *values = parts
        need(stamp.isascii() and stamp.isdecimal() and kind in (POSITIONED, REQUESTED),
             f"malformed tab placement marker: {line!r}")
        if kind == POSITIONED:
            need(values in (["true"], ["false"]), f"malformed positioned marker: {line!r}")
            value = values[0] == "true"
        else:
            need(len(values) == 4 and all(NUMBER.fullmatch(value) for value in values),
                 f"malformed requested bounds marker: {line!r}")
            value = [float(part) for part in values]
            need(all(map(math.isfinite, value)) and min(value[2:]) > 0,
                 f"invalid requested bounds marker: {line!r}")
        yield int(stamp), kind, value


def marker_window(markers, start, end):
    return [(ts, kind, value) for ts, kind, value in markers if start <= ts <= end]


def opening_request(markers, start, end):
    matched = marker_window(markers, start, end)
    need([kind for _, kind, _ in matched] == [POSITIONED, REQUESTED],
         f"expected one positioned marker followed by one requested bounds marker: {matched}")
    (position_ts, _, positioned), (request_ts, _, requested) = matched
    need(positioned and position_ts == request_ts, f"unpaired X11 placement markers: {matched}")
    return request_ts, requested


def assert_no_repeat_markers(markers, start, end):
    repeat = marker_window(markers, start, end)
    need(not repeat, f"repeat drop emitted tab placement markers: {repeat}")


def assert_no_stray_markers(markers, openings):
    for stamp, kind, _ in markers:
        need(sum(start <= stamp <= end for start, end in openings) == 1,
             f"stray {kind} marker at {stamp} outside its opening gesture")


def private_log_directory(path, lab_dir):
    if not path.is_dir() or path.resolve().is_relative_to(lab_dir):
        return False
    attrs = path.stat()
    return attrs.st_uid == os.getuid() and not attrs.st_mode & (stat.S_IRWXG | stat.S_IRWXO)


class EdgeCheck(ProductDrag):
    def run(self):
        self.openings = []
        try:
            status = super().run()
            assert_no_stray_markers(placement_markers(self.paint.read_text()), self.openings)
            return status
        finally:
            if self.args.raw_logs:
                logs = [getattr(self, "paint", None),
                        *(self.lab.dir / "logs" / f"{role}.log" for role in ("xfwm", "gui-A", "gui-B"))]
                for log in logs:
                    if log and log.exists():
                        destination = self.args.raw_logs / f"{self.lab.name}-{log.name}"
                        with log.open("rb") as source, destination.open("xb") as output:
                            shutil.copyfileobj(source, output)

    def placement_request(self, start, end):
        stamp, requested = opening_request(placement_markers(self.paint.read_text()), start, end)
        self.openings.append((start, end))
        return {"placement_marker_ns": stamp, "requested_logical_bounds": requested, "scale": X11_SCALE}

    def drag(self, lane, case, start, neighbor, traced):
        target = edge_targets(SCREEN)[case]
        frame = self.frame(self.source)
        need(not (frame.x <= target[0] < frame.x + frame.w
                  and frame.y <= target[1] < frame.y + frame.h), "edge target is inside the source")
        released = False
        try:
            self.keys("press:1")
            self.drag_motion(start, target)
            time.sleep(0.4)
            self.release()
            released = True
        finally:
            if not released:
                with suppress(Exception, SystemExit):
                    self.release()
        return target

    def shot(self, lane, name):
        super().shot(lane, self.edge_name + "-" + name)

    def placement(self, wid, target, tab_bounds, prefix):
        result = super().placement(wid, target, tab_bounds, prefix)
        self.shot("above", "mapped")
        return result

    def check_existing(self, case, tab, other, wid):
        # A raised non-Rex window occludes the presenter before the source gets
        # focus for the repeat drag. Do not activate the presenter on its behalf.
        frame = self.frame(wid)
        self.place_window(self.other, frame.x + 20, frame.y + 20, 455, 290)
        root = self.display.root()
        for window in (self.other, self.source):
            self.display.message(window, "_NET_ACTIVE_WINDOW", [2, 0, 0])
            try:
                self.wait_for("Xfwm to activate the repeat-drop setup window", lambda:
                              self.display.property(root, "_NET_ACTIVE_WINDOW")[:1] == [window])
            finally:
                emit(phase="activation-setup", requested=window,
                     active=self.display.property(root, "_NET_ACTIVE_WINDOW"),
                     stacking=self.display.property(root, "_NET_CLIENT_LIST_STACKING"),
                     windows=self.display.windows())
        ordinary = [self.source, self.peer, self.other]
        before_active = self.display.property(root, "_NET_ACTIVE_WINDOW")
        before_stack = self.display.property(root, "_NET_CLIENT_LIST_STACKING")
        need(before_active[:1] == [self.source], "source did not have focus before the repeat drop")
        need(above_all(before_stack, self.other, [wid]), "presenter was not below the occluder")
        self.surface = self.buffer(self.source)
        start = self.center("pill:" + tab)
        self.move_to_control(start)
        observer = self.x11_activation_observer(wid)
        offset = self.trace.stat().st_size
        paint_start = time.monotonic_ns()
        self.drag("toolbar", case, start, start, False)
        self.wait_for("the repeat-drop X11 activation request", observer)
        self.wait_for("Xfwm to focus and raise the existing tab window", lambda:
                      self.display.property(root, "_NET_ACTIVE_WINDOW")[:1] == [wid]
                      and above_all(self.display.property(root, "_NET_CLIENT_LIST_STACKING"), wid, ordinary))
        with self.trace.open() as log:
            log.seek(offset)
            proof = classify(read_trace(log.read()), "x11")
        need(proof["outcome"] == "outside-release", f"repeat drop did not release outside: {proof}")
        need(self.tab_window() == wid, "repeat drop replaced the presenter")
        assert_no_repeat_markers(placement_markers(self.paint.read_text()), paint_start, time.monotonic_ns())
        self.shot("above", "repeat-focused")
        emit(phase="repeat-activation", edge=case, revision=self.args.revision, status="pass",
             activation_request=True, wm_granted_focus=True, wm_granted_raise=True, placement_markers=0,
             target_window=wid, ordinary_windows=ordinary,
             active_before=before_active, active_after=self.display.property(root, "_NET_ACTIVE_WINDOW"),
             stacking_before=before_stack,
             stacking_after=self.display.property(root, "_NET_CLIENT_LIST_STACKING"))

    def primed_lane(self, layout, tabs, owner):
        self.prime_tabs(tabs, owner)
        alpha, beta, *_ = tabs
        for case in edge_targets(SCREEN):
            self.edge_name = case
            self.product_case(layout, case, beta, existing=alpha, capture=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    parser.add_argument("--bin", type=Path, required=True)
    parser.add_argument("--rex", type=Path, required=True)
    parser.add_argument("--xfwm", type=Path, required=True)
    parser.add_argument("--revision", type=kit.api_revision, required=True)
    parser.add_argument("--api-revision", type=kit.api_revision)
    parser.add_argument("--shots", type=Path, help="write screenshots to this existing directory")
    parser.add_argument("--raw-logs", type=Path, help="export raw logs to this existing private directory (mode 0700)")
    args = parser.parse_args()
    args.backend, args.product, args.layout, args.window_state, args.clip = "x11", True, ["above"], "floating", False
    validate_fixture_args(parser, args)
    if not args.bin.is_file() or not os.access(args.bin, os.X_OK):
        parser.error("use a built marker-enabled rex-gui binary")
    if not args.rex.is_file() or not os.access(args.rex, os.X_OK) or is_installed_rex(args.rex):
        parser.error("use a separate Rex server fixture")
    lab = DragLab(args.name)
    if args.shots and (not args.shots.is_dir() or args.shots.resolve().is_relative_to(lab.dir)):
        parser.error("put screenshots in an existing directory outside the lab")
    if args.raw_logs and not private_log_directory(args.raw_logs, lab.dir):
        parser.error("put raw logs in an existing owner-only directory outside the lab")
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    os.environ["GPUI_X11_SCALE_FACTOR"] = str(X11_SCALE)
    check = EdgeCheck(lab, args)
    emit(phase="binary", revision=args.revision, sha256=digest(args.bin))
    with private_x11_backend(True), fresh_lab(lab, args.rex), check.display_connection:
        status = check.run()
    emit(phase="teardown", processes_remaining=0)
    return status


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Failed, ProbeFailure, BenchError, ValueError) as error:
        sys.exit(f"FAIL {error}")
