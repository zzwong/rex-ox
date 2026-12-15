"""First-key controls on the benchmark's private GNOME display."""

import contextlib
import json
import time

from terminal_metrics import BenchError
from terminal_workload import KEY, marker

# The worker in each pane gets a disjoint range of markers. A key delivered
# to the wrong pane must never satisfy a pending paint check.
LEFT = ("fresh", "next", "after_idle", "after_motion", "after_motion_next")
RIGHT = ("after_focus", "after_focus_next")
PROBES = LEFT + RIGHT


@contextlib.contextmanager
def keyboard(display, source):
    if source == "shell":
        yield lambda: display.tap(KEY)
        return

    # Use an explicit connection, never the driver's desktop session bus.
    from gi.repository import Gio, GLib

    address = display.session_env()["DBUS_SESSION_BUS_ADDRESS"]
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    service = "org.gnome.Mutter.RemoteDesktop"

    def send(path, interface, method, params=None):
        return bus.call_sync(service, path, interface, method, params, None, Gio.DBusCallFlags.NONE, 3000, None)

    try:
        path, = send("/org/gnome/Mutter/RemoteDesktop", service, "CreateSession").unpack()
        session = service + ".Session"
        send(path, session, "Start")

        def inject():
            # Linux KEY_X. Include both D-Bus transport and compositor processing.
            start = time.monotonic_ns()
            for pressed in (True, False):
                send(path, session, "NotifyKeyboardKeycode", GLib.Variant("(ub)", (45, pressed)))
            return start

        try:
            yield inject
        finally:
            send(path, session, "Stop")
    finally:
        bus.close_sync(None)


def controls(lab, job, child, display, events, tokens, source, size):
    width, height = map(int, size.split("x"))
    result = []
    with keyboard(display, source) as inject:
        (job / "start").touch()
        for condition, token in zip(PROBES, tokens, strict=True):
            if condition == "after_motion":
                display.run([f"move:{width // 3},{height // 2}", f"move:{width // 3 + 10},{height // 2}"])
            if condition == "after_focus":
                display.timed_chord("ctrl", "shift", "right")
            time.sleep(3 if condition == "after_idle" else 0.25)
            injected = inject()
            lab.wait(lambda: events.seen([token]), 5, f"{condition} reply in the expected pane", child)
            receipt = job / f"received-{token}"
            lab.wait(receipt.is_file, 5, f"{condition} PTY receipt", child)
            received, written = json.loads(receipt.read_text())
            if not received <= written <= events.markers[marker(token)]:
                raise BenchError("worker write outside PTY read to matching paint interval")
            sample = events.key_sample(token, injected, received, pre_handler=True)
            result.append({"condition": condition, "read_to_write_ms": (written - received) / 1e6, **sample})
    return {"key_samples": result}
