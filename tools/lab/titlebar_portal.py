"""A settings portal for the title-bar lab, on its private session bus only."""

import os
import sys
from pathlib import Path

from gi.repository import Gio, GLib

NAME = "org.freedesktop.portal.Desktop"
OBJECT = "/org/freedesktop/portal/desktop"
IFACE = "org.freedesktop.portal.Settings"
NS = "org.gnome.desktop.wm.preferences"
KEY = "button-layout"
XML = f'''<node><interface name="{IFACE}">
  <method name="Read"><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="v" direction="out"/></method>
  <signal name="SettingChanged"><arg type="s"/><arg type="s"/><arg type="v"/></signal>
</interface></node>'''


def serve(path):
    runtime = os.environ["XDG_RUNTIME_DIR"]
    if os.environ["DBUS_SESSION_BUS_ADDRESS"].split(",", 1)[0] != f"unix:path={runtime}/bus":
        raise SystemExit("refusing a bus outside the lab runtime directory")
    conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    previous = path.read_text().strip()

    def change(value):
        conn.emit_signal(None, OBJECT, IFACE, "SettingChanged", GLib.Variant("(ssv)", (NS, KEY, value)))

    def read(_conn, _sender, _object, _iface, _method, params, reply):
        nonlocal previous
        namespace, key = params.unpack()
        if (namespace, key) == ("org.freedesktop.appearance", "color-scheme"):
            value = GLib.Variant("u", 0)
        elif (namespace, key) == (NS, KEY) and (raw := path.read_text().strip()) != "unavailable":
            initial, sep, live = raw.partition("|")
            value = GLib.Variant("s", initial)
            if sep:
                # No second signal: a subscriber that misses this one stays stale.
                path.write_text(live)
                previous = live
                change(GLib.Variant("s", live))
        else:
            reply.return_dbus_error("org.freedesktop.portal.Error.NotFound", "No setting")
            return
        reply.return_value(GLib.Variant("(v)", (GLib.Variant("v", value),)))

    def poll():
        nonlocal previous
        value = path.read_text().strip()
        if value != previous:
            previous = value
            if value == "wrong-type":
                change(GLib.Variant("u", 1))
                print("sent wrong-type layout", flush=True)
            elif value != "unavailable" and "|" not in value:
                change(GLib.Variant("s", value))
        return GLib.SOURCE_CONTINUE

    node = Gio.DBusNodeInfo.new_for_xml(XML)
    conn.register_object(OBJECT, node.interfaces[0], read, None, None)
    claimed = conn.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                             "RequestName", GLib.Variant("(su)", (NAME, 4)), None,
                             Gio.DBusCallFlags.NONE, 3000, None)
    if claimed.unpack() != (1,):
        raise SystemExit("could not own the private portal name")
    print("READY", flush=True)
    GLib.timeout_add(50, poll)
    GLib.MainLoop().run()


if __name__ == "__main__":
    serve(Path(sys.argv[1]))
