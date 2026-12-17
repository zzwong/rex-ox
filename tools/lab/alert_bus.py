"""Record desktop alerts on a lab's private session bus.

Run with the system Python (`/usr/bin/python3 -I`), which has GLib's D-Bus
bindings. One process holds two connections to the lab's bus:

* a bus monitor that logs every `org.freedesktop.Notifications` and
  `org.freedesktop.portal.Notification` call, and every launcher badge
  `Update` signal, one JSON line each;
* with `--serve`, a stand-in `org.freedesktop.Notifications` service that
  answers the calls so a client sees a working daemon. Headless GNOME has its
  own daemon, so leave `--serve` off there and the monitor counts what the
  shell receives.

The stand-in also acts on lines written to the control file: `activate ID`
emits `ActionInvoked(ID, "default")`, as a click on the notification would,
and `close ID` emits `NotificationClosed`.
"""

import argparse
import json
import os
import queue
import sys
import threading
import time
from pathlib import Path

from gi.repository import Gio, GLib

NOTIFICATIONS = "org.freedesktop.Notifications"
OBJECT = "/org/freedesktop/Notifications"
PORTAL = "org.freedesktop.portal.Notification"
LAUNCHER = "com.canonical.Unity.LauncherEntry"
XML = f"""<node><interface name="{NOTIFICATIONS}">
  <method name="GetCapabilities"><arg type="as" direction="out"/></method>
  <method name="GetServerInformation">
    <arg type="s" direction="out"/><arg type="s" direction="out"/>
    <arg type="s" direction="out"/><arg type="s" direction="out"/></method>
  <method name="Notify">
    <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
    <arg type="a{{sv}}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
  <method name="CloseNotification"><arg type="u" direction="in"/></method>
  <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
  <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
</interface></node>"""
RULES = [
    f"type='method_call',interface='{NOTIFICATIONS}'",
    f"type='method_call',interface='{PORTAL}'",
    f"type='signal',interface='{LAUNCHER}'",
]


def plain(value):
    """A JSON-safe copy of an unpacked GVariant."""
    if isinstance(value, dict):
        return {str(k): plain(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [plain(v) for v in value]
    return value if isinstance(value, (str, int, float, bool, type(None))) else str(value)


class Recorder:
    def __init__(self, log):
        self.out = open(log, "a", buffering=1)
        self.lock = threading.Lock()
        self.seen = queue.Queue()

    def write(self, **record):
        with self.lock:
            self.out.write(json.dumps({"t": time.time(), **record}) + "\n")


def monitor(address, recorder):
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    names = {}

    def on_message(_conn, message, incoming):
        if not incoming:
            return message
        if message.get_message_type() in (Gio.DBusMessageType.METHOD_RETURN, Gio.DBusMessageType.ERROR):
            return message
        member, interface = message.get_member(), message.get_interface()
        body = message.get_body()
        args = plain(body.unpack()) if body is not None else []
        sender = message.get_sender()
        if interface == NOTIFICATIONS and member == "Notify":
            app, replaces, _icon, summary, text, actions, hints, _expiry = args
            recorder.write(kind="notify", sender=sender, app=app, replaces=replaces, summary=summary, body=text,
                           actions=actions, urgency=hints.get("urgency"), destination=message.get_destination())
        elif interface == PORTAL and member == "AddNotification":
            recorder.write(kind="portal", sender=sender, args=args)
        elif interface == LAUNCHER and member == "Update":
            uri, props = args
            recorder.write(kind="badge", sender=sender, uri=uri, count=props.get("count"),
                           visible=props.get("count-visible"))
        else:
            recorder.write(kind="other", sender=sender, interface=interface, member=member)
        recorder.seen.put(sender)
        # A monitor that sends anything, even Gio's error reply to a call it
        # was only watching, is dropped by the bus, so no call may reach Gio.
        return None if message.get_message_type() == Gio.DBusMessageType.METHOD_CALL else message

    bus.add_filter(on_message)
    bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus.Monitoring",
                  "BecomeMonitor", GLib.Variant("(asu)", (RULES, 0)), None, Gio.DBusCallFlags.NONE, 5000, None)
    return bus


def resolve_senders(address, recorder, ready):
    """Tell the report which process sent each message, while it is alive."""
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    known = set()
    ready.set()
    while True:
        sender = recorder.seen.get()
        if sender in known or not sender:
            continue
        known.add(sender)
        try:
            reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                                  "GetConnectionUnixProcessID", GLib.Variant("(s)", (sender,)), None,
                                  Gio.DBusCallFlags.NONE, 2000, None)
            recorder.write(kind="peer", sender=sender, pid=reply.unpack()[0])
        except GLib.Error:
            recorder.write(kind="peer", sender=sender, pid=None)


def serve(address, recorder, control):
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
    info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
    state = {"next": 0}

    def call(_conn, _sender, _path, _iface, method, params, invocation):
        if method == "GetCapabilities":
            invocation.return_value(GLib.Variant("(as)", (["body", "body-markup", "actions"],)))
        elif method == "GetServerInformation":
            invocation.return_value(GLib.Variant("(ssss)", ("Lab Alert Daemon", "example.invalid", "1", "1.2")))
        elif method == "Notify":
            state["next"] += 1
            invocation.return_value(GLib.Variant("(u)", (state["next"],)))
        else:
            invocation.return_value(None)

    bus.register_object(OBJECT, info, call, None, None)
    # Flag 4 is DO_NOT_QUEUE: a name held elsewhere is a setup error, not a wait.
    reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                          GLib.Variant("(su)", (NOTIFICATIONS, 4)), None, Gio.DBusCallFlags.NONE, 5000, None)
    if reply.unpack()[0] != 1:
        raise SystemExit(f"another service already owns {NOTIFICATIONS} on the lab bus")

    def poll():
        try:
            lines = control.read_text().splitlines()
        except FileNotFoundError:
            lines = []
        done = state.setdefault("done", 0)
        for line in lines[done:]:
            verb, _, rest = line.partition(" ")
            if verb == "activate":
                bus.emit_signal(None, OBJECT, NOTIFICATIONS, "ActionInvoked", GLib.Variant("(us)", (int(rest), "default")))
            elif verb == "close":
                bus.emit_signal(None, OBJECT, NOTIFICATIONS, "NotificationClosed", GLib.Variant("(uu)", (int(rest), 3)))
            recorder.write(kind="control", line=line)
        state["done"] = len(lines)
        return True

    GLib.timeout_add(50, poll)
    return bus


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--control", type=Path, required=True)
    parser.add_argument("--serve", action="store_true")
    args = parser.parse_args()
    address = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    runtime = os.environ["XDG_RUNTIME_DIR"]
    if address.split(",", 1)[0] != f"unix:path={runtime}/bus":
        raise SystemExit("refusing a bus outside the lab runtime directory")
    recorder = Recorder(args.log)
    ready = threading.Event()
    threading.Thread(target=resolve_senders, args=(address, recorder, ready), daemon=True).start()
    ready.wait(5)
    # Both connections close when garbage-collected, so hold them.
    held = [monitor(address, recorder)]
    if args.serve:
        held.append(serve(address, recorder, args.control))
    print("READY", flush=True)
    GLib.MainLoop().run()


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    main()
