"""Timed window actions for the private Xvfb and GNOME benchmark displays."""

import contextlib
import time

from core import WORKSPACE_TITLES_WITH_LEGACY
from smoke import BoundsFile


def find_control(bounds, control):
    # Multi-host sidebar rows may prefix the same control with a host ID.
    return next((rect for name, rect in bounds.read().items()
                 if name == control or name.endswith(":" + control)), None)


def click_control(lab, display, child, backend, bounds, control):
    x, y = lab.wait(lambda: find_control(bounds, control), 10, f"switch control {control!r}", child).center
    if backend == "x11":
        display.move(x, y)  # The benchmark puts the X11 window at (0, 0).
        return display.timed_click()
    window = display.window_of(child.pid, WORKSPACE_TITLES_WITH_LEGACY)
    dx, dy, _, _ = display.window_buffer_rect(window)
    display.run([f"move:{x + dx},{y + dy}"])
    display._pointer_ok()
    try:
        display._button(1, True)
        time.sleep(0.16)
        # Sidebar on_click fires on release. Leave the dwell out of the sample.
        return display.result("let t = imports.gi.GLib.get_monotonic_time();"
                              " global._labPt.notify_button(t, 1, imports.gi.Clutter.ButtonState.RELEASED);"
                              " JSON.stringify(t)") * 1000
    except BaseException:
        with contextlib.suppress(BaseException):
            display._button(1, False)
        raise


def require_distinct_markers(before, after):
    if not after or set(before).intersection(after) or len(set(after)) != len(after):
        raise ValueError("Each switch destination needs distinct test markers.")


def switch_samples(lab, args, job, child, display, events, targets):
    require_distinct_markers(targets[0][1], targets[1][1])
    if args.backend == "gnome":
        window = display.window_of(child.pid, WORKSPACE_TITLES_WITH_LEGACY)
        x, y, w, h = display.window_buffer_rect(window)
        # The first diagonal move on the virtual pointer can drop an axis.
        park = f"move:{x + 3 * w // 4},{y + h // 2}"
        display.run([park, park])
    bounds = BoundsFile(lab.dir / "logs" / f"{job.name}.bounds")
    samples = []
    for i in range(args.samples + 2):
        target = 1 - i % 2
        (control, expand), tokens = targets[target]
        if expand and not find_control(bounds, control):
            click_control(lab, display, child, args.backend, bounds, expand)
        start = click_control(lab, display, child, args.backend, bounds, control)
        paints = lab.wait(lambda: events.painted_after(tokens, start), args.timeout,
                          f"paint of all panes after switching to {control}", child)
        if i >= 2:
            samples.append({"destination": target + 1, "pane_ms": [(ts - start) / 1e6 for ts in paints],
                            "latency_ms": (max(paints) - start) / 1e6})
    return samples


def request_resize(display, child, args, full):
    if args.backend == "x11":
        w, h = map(int, args.size.split("x"))
        w, h = (w, h) if full else (w * 4 // 5, h * 4 // 5)
        return display.resize_pid(child.pid, w, h)
    method = "make_fullscreen" if full else "unmake_fullscreen"
    return display.result("let w = global.display.focus_window;"
                          f" if (!w || w.get_pid() !== {child.pid}) throw Error('wrong resize target');"
                          " let t = imports.gi.GLib.get_monotonic_time();"
                          f" w.{method}(); JSON.stringify(t)") * 1000
