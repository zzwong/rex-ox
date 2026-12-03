"""Return a synthetic path from the desktop chooser on the private lab bus."""

import os
from pathlib import Path
import sys

from gi.repository import Gio, GLib

NAME = "org.freedesktop.portal.Desktop"
IFACE = "org.freedesktop.portal.FileChooser"
OBJECT = "/org/freedesktop/portal/desktop"
XML = f"""<node><interface name="{IFACE}">
  <property name="version" type="u" access="read"/>
  <method name="OpenFile">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="a{{sv}}" direction="in"/><arg type="o" direction="out"/>
  </method>
</interface></node>"""


def serve(selection):
    socket = selection.parent / "run" / "bus"
    address = os.environ.get("DBUS_SESSION_BUS_ADDRESS", "")
    if address.split(",", 1)[0] != f"unix:path={socket}" or ";" in address or not socket.is_socket():
        raise SystemExit("the file chooser fixture needs the lab's private session bus")
    source = selection.parent / "sources"
    loop = GLib.MainLoop()
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    iface = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]

    def choose(conn, sender, _object, _iface, _method, params, call):
        _, _, options = params.unpack()
        token = options["handle_token"]
        request = "/org/freedesktop/portal/desktop/request/" + sender[1:].replace(".", "_") + "/" + token
        path = (source / selection.read_text().strip()).resolve()
        if path.parent != source or not path.exists() or path.is_dir() != options.get("directory", False):
            call.return_dbus_error("org.freedesktop.portal.Error.Failed", "Unexpected lab selection")
            return
        call.return_value(GLib.Variant("(o)", (request,)))
        conn.emit_signal(sender, request, "org.freedesktop.portal.Request", "Response",
                         GLib.Variant("(ua{sv})", (0, {"uris": GLib.Variant("as", [path.as_uri()])})))

    bus.register_object(OBJECT, iface, choose, lambda *_: GLib.Variant("u", 4), None)
    Gio.bus_own_name_on_connection(bus, NAME, Gio.BusNameOwnerFlags.NONE, None, lambda *_: loop.quit())
    loop.run()


if __name__ == "__main__":
    serve(Path(sys.argv[1]))
