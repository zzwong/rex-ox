"""Private Xfwm fixture shared by native drag drivers; never uses the host display."""

from contextlib import closing, contextmanager
import ctypes
import os

import lab as kit
from smoke import Failed, Rect
from xtest import INT, PTR, X11, XEvent, XID

PANEL_HEIGHT = 48
MAXIMIZE_FLAGS = ("_NET_WM_STATE_MAXIMIZED_HORZ", "_NET_WM_STATE_MAXIMIZED_VERT")


def need(condition, what):
    if not condition:
        raise Failed(what)


def validate_xfwm_args(parser, args):
    if args.xfwm and (args.backend != "x11" or not args.xfwm.is_file() or not os.access(args.xfwm, os.X_OK)):
        parser.error("--xfwm requires X11 and an executable private Xfwm path")
    if args.xfwm and args.window_state == "tiled":
        parser.error("tiled windows require the GNOME backend")


class ManagedX11Lab:
    def env(self, **extra):
        env = super().env(**extra)
        if address := getattr(self, "fixture_bus", None):
            env["DBUS_SESSION_BUS_ADDRESS"] = address
        return env


class FixtureX11(X11):
    """EWMH access for only a driver's private, managed display."""

    def atom(self, name):
        return self.x.XInternAtom(self.dpy, name.encode(), False)

    def property(self, wid, name):
        kind, fmt, count, remaining = XID(), INT(), XID(), XID()
        data = PTR(ctypes.c_ubyte)()
        with self._trap_window_errors():
            status = self.x.XGetWindowProperty(self.dpy, wid, self.atom(name), 0, 4096, False, 0,
                                               kind, fmt, count, remaining, data)
        try:
            if status == 0 and fmt.value == 32 and not remaining.value:
                return list(ctypes.cast(data, PTR(ctypes.c_ulong))[:count.value])
            return []
        finally:
            if data:
                self.x.XFree(data)

    def set_property(self, wid, name, kind, values):
        self.x.XChangeProperty.argtypes = [ctypes.c_void_p, XID, XID, XID, INT, INT,
                                          ctypes.c_void_p, INT]
        data = (ctypes.c_ulong * len(values))(*values)
        self.x.XChangeProperty(self.dpy, wid, self.atom(name), self.atom(kind), 32, 0, data, len(values))
        self._flush()

    def root(self):
        return self.x.XDefaultRootWindow(self.dpy)

    def message(self, wid, name, values):
        event = XEvent()
        event.client.type = 33
        event.client.display = self.dpy
        event.client.window = wid
        event.client.message_type = self.atom(name)
        event.client.format = 32
        for index, value in enumerate(values):
            event.client.data.l[index] = value
        need(self.x.XSendEvent(self.dpy, self.root(), False, (1 << 19) | (1 << 20), ctypes.byref(event)),
             "could not send a private EWMH request")
        self._flush()

    def _named_windows(self, *, with_pid):
        clients = self.property(self.root(), "_NET_CLIENT_LIST")
        if not clients:
            return super()._named_windows(with_pid=with_pid)
        result = []
        with self._trap_window_errors():
            for wid in clients:
                name = ctypes.c_char_p()
                if self.x.XFetchName(self.dpy, wid, name):
                    try:
                        if name.value:
                            pid = self._window_pid(wid, self.atom("_NET_WM_PID")) if with_pid else None
                            result.append((wid, name.value.decode(errors="replace"), pid))
                    finally:
                        self.x.XFree(name)
        return result

    def panel(self, width):
        self.x.XCreateSimpleWindow.argtypes = [ctypes.c_void_p, XID, INT, INT, ctypes.c_uint,
                                               ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong]
        self.x.XCreateSimpleWindow.restype = XID
        self.x.XMapWindow.argtypes = [ctypes.c_void_p, XID]
        self.x.XDestroyWindow.argtypes = [ctypes.c_void_p, XID]
        wid = self.x.XCreateSimpleWindow(self.dpy, self.root(), 0, 0, width, PANEL_HEIGHT, 0, 0, 0)
        self.set_property(wid, "_NET_WM_WINDOW_TYPE", "ATOM", [self.atom("_NET_WM_WINDOW_TYPE_DOCK")])
        self.set_property(wid, "_NET_WM_STRUT", "CARDINAL", [0, 0, PANEL_HEIGHT, 0])
        self.set_property(wid, "_NET_WM_STRUT_PARTIAL", "CARDINAL",
                          [0, 0, PANEL_HEIGHT, 0, 0, 0, 0, 0, 0, width - 1, 0, 0])
        self.x.XMapWindow(self.dpy, wid)
        self._flush()
        return wid


@contextmanager
def private_x11_backend(enabled):
    # gui_start also opens short-lived backend connections. Keep those EWMH-aware
    # without changing the shared bare-Xvfb adapter used by other labs.
    original = kit.backend

    @contextmanager
    def backend(lab, **kwargs):
        if lab.load().get("display", {}).get("kind") != "x11":
            with original(lab, **kwargs) as display:
                yield display
            return
        with lab.state_lock():
            state = lab.load()["display"]
            lab.require_xvfb(state)
            display = FixtureX11(state["name"], authority=lab.xauthority)
        with closing(display):
            yield display

    if enabled:
        kit.backend = backend
    try:
        yield
    finally:
        kit.backend = original


def start_xfwm(check, screen, emit):
    if not check.args.xfwm or "xfwm" in check.lab.children:
        return
    lab, display = check.lab, check.display
    bus_log = lab.dir / "logs/xfwm-bus-address"
    with bus_log.open("wb") as output:
        bus = lab.spawn("xfwm-bus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                                      f"--address=unix:path={lab.run}/xfwm-bus"],
                        lab.env(), stdout=output)
    lab.fixture_bus = lab.wait(lambda: bus_log.read_text().strip(), 10, "private Xfwm bus", bus)
    env = lab.env(**kit.display_env(lab))
    lab.spawn("xfwm", [str(check.args.xfwm.resolve()), "--compositor=off"], env)
    check.wait_for("private Xfwm EWMH support", lambda: display.property(display.root(), "_NET_SUPPORTING_WM_CHECK"))
    need(display.atom("_GTK_FRAME_EXTENTS") in display.property(display.root(), "_NET_SUPPORTED"),
         "private Xfwm must advertise client-side decorations")
    panel = display.panel(screen[0])
    check.display_connection.callback(display.x.XDestroyWindow, display.dpy, panel)
    expected = [0, PANEL_HEIGHT, screen[0], screen[1] - PANEL_HEIGHT]
    check.wait_for("the synthetic panel work area", lambda: display.property(display.root(), "_NET_WORKAREA")[:4] == expected)
    check.work_area = Rect(*expected)
    emit(phase="managed-x11", work_area=expected, panel_strut=PANEL_HEIGHT, wm="xfwm")


def source_maximization(check):
    states = check.display.property(check.source, "_NET_WM_STATE")
    return {name: check.display.atom(name) in states for name in MAXIMIZE_FLAGS}


def maximize_source(check):
    states = [check.display.atom(name) for name in MAXIMIZE_FLAGS]
    check.display.message(check.source, "_NET_WM_STATE", [1, *states, 1])
    check.wait_for("Xfwm maximized source", lambda: set(states) <= set(check.display.property(
        check.source, "_NET_WM_STATE")))
    check.wait_for("maximized source at the panel work area", lambda: check.frame(check.source) == check.work_area)
    need(check.frame(check.source).y >= PANEL_HEIGHT, "maximized source overlaps the panel")


def managed_frame(display, rect, wid):
    shadow = display.property(wid, "_GTK_FRAME_EXTENTS")
    if len(shadow) == 4:
        left, right, top, bottom = shadow
        return Rect(rect.x + left, rect.y + top, rect.w - left - right, rect.h - top - bottom)
    extents = display.property(wid, "_NET_FRAME_EXTENTS")
    if len(extents) == 4:
        left, right, top, bottom = extents
        return Rect(rect.x - left, rect.y - top, rect.w + left + right, rect.h + top + bottom)
    return rect


def contained(rect, area):
    return (rect.w > 0 and rect.h > 0 and area.x <= rect.x and area.y <= rect.y
            and rect.x + rect.w <= area.x + area.w and rect.y + rect.h <= area.y + area.h)


def reachable_title(window, work_area):
    # Require a useful draggable strip, not just one visible corner.
    return (work_area.y <= window.y <= work_area.y + work_area.h - 28
            and min(window.x + window.w, work_area.x + work_area.w) - max(window.x, work_area.x) >= 120)
