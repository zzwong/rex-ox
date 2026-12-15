"""Measure scroll on the fixture, without keeping unrelated Wayland input."""

import json
import re
import time
from dataclasses import dataclass, field

from cancel import pause
from results import complete_lines, workspace_surface

# SidebarSwipe uses 80 px, or 16 px per GPUI line. GPUI scales Wayland axis
# values by 3 and Xorg scroll valuator increments by 3 lines per increment.
FULL_SWIPE_PX = 80
MIN_SHAPE_PX = 4
XI2_BURST_MS = 120
QUIET_SECONDS = 0.35
MODIFIER_MASK = 77  # Shift, Control, Mod1 and Mod4; ignore locks.
POINTER = re.compile(rb"\bwl_pointer[@#](\d+)\.(\w+)\((.*)\)")
KEYBOARD = re.compile(rb"\bwl_keyboard[@#](\d+)\.(\w+)\((.*)\)")
SURFACE = re.compile(rb"wl_surface[@#](\d+)")
AXIS = re.compile(rb"(\d+), ([01]), (-?[0-9.]+)")
STOP = re.compile(rb"(\d+), ([01])")


def now_ms():
    return time.monotonic_ns() // 1_000_000


def elapsed_ms(new, old):
    return (new - old) & 0xffffffff


def fresh(stamp, start, end):
    # Mutter, Hyprland and local Xorg use monotonic milliseconds on Linux.
    # An unknown clock domain must not be treated as fresh input.
    return stamp is not None and 0 < elapsed_ms(stamp, start) <= end - start


@dataclass
class Capture:
    focus: bool = False
    inside: bool = False
    active: bool = False
    trace: list = field(default_factory=list)
    scroll: list = field(default_factory=list)

    @property
    def ready(self):
        return self.focus and self.inside and not self.active


def drain(read, baseline, *, position=None, timeout=8, quiet=QUIET_SECONDS):
    """Wait for client focus/entry and a quiet, finished input stream."""
    deadline = time.monotonic() + timeout
    previous, idle_since = None, time.monotonic()
    next_position = idle_since
    while time.monotonic() < deadline:
        state = read()
        tick = time.monotonic()
        if position and tick >= next_position and (previous is None or not (state.focus and state.inside)):
            # Shell.Eval can return before the Wayland client receives entry.
            # Retry pointer placement, never the measured scroll gesture.
            position()
            next_position = time.monotonic() + 0.5
            state = read()
            tick = time.monotonic()
        if not state.ready or state.trace != previous:
            previous, idle_since = state.trace, tick
        elif tick - idle_since >= quiet:
            sample = baseline()
            state = read()
            if state.ready and state.trace == previous:
                return state, now_ms(), sample
            previous, idle_since = state.trace, time.monotonic()
        pause(0.05)
    return None


def wayland_capture(path, start=None, end=None):
    lines = complete_lines(path)
    workspace = workspace_surface(lines)
    # The focus observer binds a second seat and dispatches its keyboard
    # independently. Only the pointer's seat orders modifiers with scroll.
    devices = [m.groups() for line in lines if (m := re.search(
        rb"\bwl_seat[@#](\d+)\.get_(keyboard|pointer)\(new id wl_\w+[@#](\d+)\)", line))]
    pointer_seats = {seat for seat, kind, _ in devices if kind == b"pointer"}
    keyboards = {obj for seat, kind, obj in devices if kind == b"keyboard" and seat in pointer_seats}
    state = Capture()
    keyboard, mods, alt = None, None, False
    inside = set()
    frames, active = {}, {}
    for i, line in enumerate(lines):
        if m := KEYBOARD.search(line):
            obj, kind, args = m.groups()
            if pointer_seats and obj not in keyboards:
                continue
            if kind in (b"enter", b"leave", b"release"):
                target = SURFACE.search(args)
                keyboard = obj if kind == b"enter" and target and target[1] == workspace else None
                mods, alt = None, False
                for frame in frames.values():
                    frame["focused"] = False
                active.clear()
            elif kind == b"modifiers" and obj == keyboard:
                masks = [int(n) for n in args.split(b", ")[1:4]]
                if len(masks) == 3:
                    mods = (masks[0] | masks[1] | masks[2]) & MODIFIER_MASK
            elif kind == b"key":
                if obj != keyboard or not (key := re.fullmatch(rb"\d+, \d+, 56, ([01])", args)):
                    continue
                alt = key[1] == b"1"
            else:
                continue
            state.trace.append({"line": i, "event": f"keyboard.{kind.decode()}", "focused": keyboard is not None,
                                "mods": mods, "left_alt": alt})
            continue
        if not (m := POINTER.search(line)):
            continue
        pointer, kind, args = m.groups()
        if kind in (b"enter", b"leave", b"release"):
            target = SURFACE.search(args)
            if kind == b"enter" and target and target[1] == workspace:
                inside.add(pointer)
            else:
                inside.discard(pointer)
            frames.pop(pointer, None)
            active.pop(pointer, None)
        elif kind not in (b"motion", b"axis_source", b"axis", b"axis_discrete", b"axis_value120", b"axis_stop", b"frame"):
            continue
        state.trace.append({"line": i, "event": f"pointer.{kind.decode()}", "pointer": int(pointer),
                            "inside": pointer in inside, "args": args.decode(errors="replace")})
        if kind in (b"enter", b"leave", b"release", b"motion"):
            continue
        effective = mods if keyboard is not None and (mods != 8 or alt) else None
        frame = frames.setdefault(pointer, {"source": None, "axes": [], "stops": set(), "focused": keyboard is not None,
                                            "mods": effective})
        if effective != frame["mods"]:
            frame["focused"] = False
        if kind == b"axis_source":
            frame["source"] = {b"0": "wheel", b"1": "finger", b"3": "wheel"}.get(args)
        elif kind == b"axis" and (axis := AXIS.fullmatch(args)):
            stamp, axis_id, value = axis.groups()
            if (delta := float(value)) != 0:
                frame["axes"].append((int(axis_id), delta, int(stamp)))
        elif kind == b"axis_stop" and (stop := STOP.fullmatch(args)):
            frame["stops"].add(int(stop[2]))
        elif kind == b"frame":
            axes = frame["axes"]
            source = frame["source"]
            timing_ok = start is not None and all(fresh(stamp, start, end) for _, _, stamp in axes)
            focused = frame["focused"] and pointer in inside and keyboard is not None
            if source == "finger" and axes:
                burst, moving, eligible = active.get(pointer, (i, set(), True))
                moving.update(axis for axis, _, _ in axes)
                eligible &= timing_ok and focused
                active[pointer] = (burst, moving, eligible)
            elif source == "wheel" and axes:
                active.pop(pointer, None)
                burst, eligible = i, timing_ok and focused
            else:
                eligible = False
            if eligible:
                state.scroll.extend({"source": source, "axis": axis, "delta": delta, "mods": effective,
                                     "burst": burst, "time_ms": stamp, "px": delta * -3}
                                    for axis, delta, stamp in axes)
            if pointer in active:
                active[pointer][1].difference_update(frame["stops"])
                if not active[pointer][1]:
                    del active[pointer]
            del frames[pointer]
    state.focus = keyboard is not None
    state.inside = bool(inside)
    state.active = bool(active or any(frame["source"] or frame["axes"] or frame["stops"] for frame in frames.values()))
    return state


def xi2_capture(path, start=None, end=None):
    state = Capture()
    bursts = {}
    for line in complete_lines(path):
        if not line.startswith(b"{"):
            continue
        row = json.loads(line)
        state.trace.append(row)
        event = row["event"]
        if event == "state":
            state.focus, state.inside = row["focused"], row["inside"]
        elif event in ("enter", "leave"):
            state.inside = event == "enter"
            bursts.clear()
        elif event in ("focus-in", "focus-out"):
            state.focus = event == "focus-in"
            bursts.clear()
        elif event == "axis":
            stamp, device = row["time_ms"], row["device"]
            previous, burst, eligible = bursts.get(device, (stamp, len(state.trace), True))
            if elapsed_ms(stamp, previous) >= XI2_BURST_MS:
                burst, eligible = len(state.trace), True
            eligible &= state.focus and state.inside and start is not None and fresh(stamp, start, end)
            bursts[device] = (stamp, burst, eligible)
            if eligible:
                state.scroll.append(row | {"burst": burst, "px": row["delta"] * -48})
    return state


def scroll_trace(state, since):
    # Include the last acknowledged focus and pointer crossing before this
    # step, even when it stayed over the same window for several steps.
    before = state.trace[:since]
    context = []
    for events in (("keyboard.enter", "keyboard.leave", "keyboard.release", "focus-in", "focus-out", "state"),
                   ("pointer.enter", "pointer.leave", "pointer.release", "enter", "leave", "state")):
        if row := next((row for row in reversed(before) if row["event"] in events), None):
            if row not in context:
                context.append(row)
    return {"before_step": context, "events": state.trace[since:]}


def saw_scroll(events, source, *, alt=False, diagonal=False, short=False, both=False, minimum_px=0, direction=0):
    mods = 8 if alt else 0
    if both:
        horizontal = [row["delta"] for row in events if row["axis"] == 1 and row["source"] == source and row["mods"] == mods]
        return any(n < 0 for n in horizontal) and any(n > 0 for n in horizontal)
    bursts = {}
    for row in events:
        bursts.setdefault(row["burst"], []).append(row)
    for rows in bursts.values():
        if any(row["source"] != source or row["mods"] != mods for row in rows):
            continue
        horizontal = [row["px"] for row in rows if row["axis"] == 1]
        vertical = sum(abs(row["px"]) for row in rows if row["axis"] == 0)
        if direction and direction * sum(horizontal) <= 0:
            continue
        net = abs(sum(horizontal))
        if diagonal and net >= MIN_SHAPE_PX and vertical > sum(map(abs, horizontal)):
            return True
        if short and MIN_SHAPE_PX <= net < FULL_SWIPE_PX and net > vertical:
            return True
        if not (diagonal or short) and net > vertical and net >= max(minimum_px, 2 * vertical):
            return True
    return False
