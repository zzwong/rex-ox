"""Window focus on bare Xvfb, and keyboard and pointer input through XTEST.

Tokens, the same ones `gnome.py` takes:

  ctrl+shift+p          a chord: modifiers, then a key by keysym name
  text:hello world      types the text, with Shift where the keymap needs it
  move:X,Y              puts the pointer at screen coordinates X,Y
  click / click:N       presses and releases button N (default 1)
  rclick                the same as click:3
  press:N / release:N   presses or releases button N alone
  keydown:K / keyup:K   holds or lets go of key K, such as Shift_L
  scroll:N              N wheel notches down, or up when negative
  swipe:DY[xN][@MS]     GNOME only: N continuous finger-scroll deltas of DY
                        logical pixels, MS apart; Xvfb has no precise device
  swipe-x:DX[xN][@MS]   GNOME only: horizontal finger scroll, with the same options
  sleep:S               waits S seconds
"""

import ctypes
import os
import struct
import time
from collections.abc import Callable
from contextlib import contextmanager

from core import matches_host_title

DISPLAY = ctypes.c_void_p
XID = ctypes.c_ulong
UINT = ctypes.c_uint
INT = ctypes.c_int
PTR = ctypes.POINTER
XA_CARDINAL = 6
REVERT_TO_PARENT = 2
CURRENT_TIME = 0
CHORD_PAUSE_MS = 60
XErrorHandler = ctypes.CFUNCTYPE(INT, DISPLAY, ctypes.c_void_p)

ALIASES = {
    "ctrl": "Control_L", "shift": "Shift_L", "alt": "Alt_L", "super": "Super_L",
    "enter": "Return", "esc": "Escape", "tab": "Tab", "space": "space", "backspace": "BackSpace",
    "up": "Up", "down": "Down", "left": "Left", "right": "Right", "pageup": "Prior", "pagedown": "Next",
    "home": "Home", "end": "End", "delete": "Delete",
}
# Characters whose keysym name isn't the character itself.
CHAR_KEYSYMS = {
    " ": "space", "\n": "Return", "\t": "Tab", "!": "exclam", '"': "quotedbl", "#": "numbersign",
    "$": "dollar", "%": "percent", "&": "ampersand", "'": "apostrophe", "(": "parenleft",
    ")": "parenright", "*": "asterisk", "+": "plus", ",": "comma", "-": "minus", ".": "period",
    "/": "slash", ":": "colon", ";": "semicolon", "<": "less", "=": "equal", ">": "greater",
    "?": "question", "@": "at", "[": "bracketleft", "\\": "backslash", "]": "bracketright",
    "^": "asciicircum", "_": "underscore", "`": "grave", "{": "braceleft", "|": "bar",
    "}": "braceright", "~": "asciitilde",
}


def xauth_record(cookie: bytes, display_number: bytes = b"") -> bytes:
    # FamilyWild lets the server accept this cookie regardless of transport.
    fields = (b"", display_number, b"MIT-MAGIC-COOKIE-1", cookie)
    return b"\xff\xff" + b"".join(struct.pack(">H", len(field)) + field for field in fields)


class XClientMessageData(ctypes.Union):
    _fields_ = [("l", ctypes.c_long * 5)]


class XClientMessageEvent(ctypes.Structure):
    _fields_ = [("type", INT), ("serial", ctypes.c_ulong), ("send_event", INT),
                ("display", DISPLAY), ("window", XID), ("message_type", XID),
                ("format", INT), ("data", XClientMessageData)]


class XEvent(ctypes.Union):
    _fields_ = [("client", XClientMessageEvent), ("pad", ctypes.c_long * 24)]


class X11:
    def __init__(self, display: str, *, authority: os.PathLike | None = None):
        self.held_keys = set()
        self.held_buttons = set()
        self.x = ctypes.CDLL("libX11.so.6")
        self.t = ctypes.CDLL("libXtst.so.6")
        self.x.XOpenDisplay.argtypes = [ctypes.c_char_p]
        self.x.XOpenDisplay.restype = ctypes.c_void_p
        self.x.XStringToKeysym.argtypes = [ctypes.c_char_p]
        self.x.XStringToKeysym.restype = ctypes.c_ulong
        self.x.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        self.x.XKeysymToKeycode.restype = ctypes.c_ubyte
        self.x.XKeycodeToKeysym.argtypes = [ctypes.c_void_p, ctypes.c_ubyte, ctypes.c_int]
        self.x.XKeycodeToKeysym.restype = ctypes.c_ulong
        self.x.XFlush.argtypes = [ctypes.c_void_p]
        self.x.XCloseDisplay.argtypes = [ctypes.c_void_p]
        x = self.x
        x.XDefaultRootWindow.argtypes, x.XDefaultRootWindow.restype = [DISPLAY], XID
        x.XQueryTree.argtypes = [DISPLAY, XID, PTR(XID), PTR(XID), PTR(PTR(XID)), PTR(UINT)]
        x.XFetchName.argtypes = [DISPLAY, XID, PTR(ctypes.c_char_p)]
        x.XInternAtom.argtypes, x.XInternAtom.restype = [DISPLAY, ctypes.c_char_p, INT], XID
        x.XGetWindowProperty.argtypes = [DISPLAY, XID, XID, ctypes.c_long, ctypes.c_long, INT, XID,
                                        PTR(XID), PTR(INT), PTR(XID), PTR(XID), PTR(PTR(ctypes.c_ubyte))]
        x.XFree.argtypes = [ctypes.c_void_p]
        x.XMoveResizeWindow.argtypes = [DISPLAY, XID, INT, INT, UINT, UINT]
        x.XGetGeometry.argtypes = [DISPLAY, XID, PTR(XID), PTR(INT), PTR(INT), PTR(UINT), PTR(UINT), PTR(UINT), PTR(UINT)]
        x.XTranslateCoordinates.argtypes = [DISPLAY, XID, XID, INT, INT, PTR(INT), PTR(INT), PTR(XID)]
        x.XRaiseWindow.argtypes = [DISPLAY, XID]
        x.XSetInputFocus.argtypes = [DISPLAY, XID, INT, XID]
        x.XGetInputFocus.argtypes = [DISPLAY, PTR(XID), PTR(INT)]
        x.XSendEvent.argtypes = [DISPLAY, XID, INT, ctypes.c_long, PTR(XEvent)]
        x.XSync.argtypes = [DISPLAY, INT]
        x.XSetErrorHandler.argtypes, x.XSetErrorHandler.restype = [ctypes.c_void_p], ctypes.c_void_p
        for f in (self.t.XTestFakeKeyEvent, self.t.XTestFakeButtonEvent):
            f.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
        self.t.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                                ctypes.c_ulong]
        # Direct Xlib callers run in the lab CLI, not in a spawned lab
        # process. Don't let XOpenDisplay consult the caller's cookie file.
        if authority is None:
            self.dpy = self.x.XOpenDisplay(display.encode())
        else:
            previous = os.environ.get("XAUTHORITY")
            os.environ["XAUTHORITY"] = os.fspath(authority)
            try:
                self.dpy = self.x.XOpenDisplay(display.encode())
            finally:
                if previous is None:
                    del os.environ["XAUTHORITY"]
                else:
                    os.environ["XAUTHORITY"] = previous
        if not self.dpy:
            raise SystemExit(f"cannot open X display {display}")

    def close(self):
        self.x.XCloseDisplay(self.dpy)

    @contextmanager
    def keyboard_grab(self):
        x, d = self.x, self.dpy
        x.XGrabKeyboard.argtypes = [DISPLAY, XID, INT, INT, INT, XID]
        x.XUngrabKeyboard.argtypes = [DISPLAY, XID]
        # Async modes let the server process focus changes during the grab.
        assert x.XGrabKeyboard(d, x.XDefaultRootWindow(d), False, 1, 1, CURRENT_TIME) == 0
        try:
            yield
        finally:
            x.XUngrabKeyboard(d, CURRENT_TIME)
            x.XSync(d, False)

    def release_held(self):
        for code in tuple(self.held_keys):
            self.key(code, False)
        for n in tuple(self.held_buttons):
            self._button(n, False)
        self._flush()

    @contextmanager
    def _trap_window_errors(self):
        # A window can disappear or still be unmapped. Keep Xlib's fatal
        # error handler disabled only across these window requests.
        error = False

        @XErrorHandler
        def on_error(*_):
            nonlocal error
            error = True
            return 0

        previous = self.x.XSetErrorHandler(ctypes.cast(on_error, ctypes.c_void_p))
        try:
            yield lambda: error
        finally:
            self.x.XSync(self.dpy, 0)
            self.x.XSetErrorHandler(previous)

    def _window_pid(self, wid: int, atom: int) -> int | None:
        kind, fmt, count, remaining = XID(), INT(), XID(), XID()
        data = PTR(ctypes.c_ubyte)()
        status = self.x.XGetWindowProperty(self.dpy, wid, atom, 0, 1, False, XA_CARDINAL,
                                           kind, fmt, count, remaining, data)
        try:
            if status == 0 and kind.value == XA_CARDINAL and fmt.value == 32 and count.value == 1:
                # Xlib pads format-32 items to long on 64-bit platforms.
                return ctypes.cast(data, PTR(ctypes.c_ulong))[0]
        finally:
            if data:
                self.x.XFree(data)
        return None

    def windows(self, *, pid: int | None = None) -> list[tuple[int, str]]:
        if pid is None:
            return [(wid, name) for wid, name, _ in self._named_windows(with_pid=False)]
        return [(wid, name) for wid, name, owner in self.named_window_owners() if owner == pid]

    def named_window_owners(self):
        return self._named_windows(with_pid=True)

    def _named_windows(self, *, with_pid):
        # With no window manager, top-level windows are direct root children.
        x, d = self.x, self.dpy
        root, parent, count, children = XID(), XID(), UINT(), PTR(XID)()
        with self._trap_window_errors():
            if not x.XQueryTree(d, x.XDefaultRootWindow(d), root, parent, children, count):
                return []
            try:
                atom = x.XInternAtom(d, b"_NET_WM_PID", True) if with_pid else 0
                result = []
                for wid in children[:count.value]:
                    name = ctypes.c_char_p()
                    if x.XFetchName(d, wid, name):
                        try:
                            if name.value:
                                owner = self._window_pid(wid, atom) if atom else None
                                result.append((wid, name.value.decode(errors="replace"), owner))
                        finally:
                            x.XFree(name)
                return result
            finally:
                x.XFree(children)

    def _focus(self, wid: int, *, size: tuple[int, int] | None = None) -> bool:
        with self._trap_window_errors() as failed:
            if size is not None:
                self.x.XMoveResizeWindow(self.dpy, wid, 0, 0, *size)
            self.x.XRaiseWindow(self.dpy, wid)
            self.x.XSetInputFocus(self.dpy, wid, REVERT_TO_PARENT, CURRENT_TIME)
            focused, revert = XID(), INT()
            self.x.XGetInputFocus(self.dpy, focused, revert)
            return not failed() and focused.value == wid

    def activate(self, window_id: int):
        if not 1 < window_id <= 0xffffffff or not self._focus(window_id):
            raise SystemExit(f"cannot focus X11 window {window_id}; run `windows` to list window IDs")

    def request_window_close(self, wid: int):
        event = XEvent()
        event.client.type = 33  # ClientMessage
        event.client.display = self.dpy
        event.client.window = wid
        event.client.message_type = self.x.XInternAtom(self.dpy, b"WM_PROTOCOLS", False)
        event.client.format = 32
        event.client.data.l[0] = self.x.XInternAtom(self.dpy, b"WM_DELETE_WINDOW", False)
        with self._trap_window_errors() as failed:
            sent = self.x.XSendEvent(self.dpy, wid, False, 0, ctypes.byref(event))
        if not sent or failed():
            raise SystemExit(f"cannot request close of X11 window {wid}")

    def resize_window(self, wid: int, x: int, y: int, width: int, height: int):
        with self._trap_window_errors() as failed:
            self.x.XMoveResizeWindow(self.dpy, wid, x, y, width, height)
        if failed():
            raise SystemExit("could not resize the selected X11 window")

    def window_place(self, wid: int) -> tuple[int, int]:
        """Where window `wid`'s top left corner is on the screen."""
        root = self.x.XDefaultRootWindow(self.dpy)
        x, y, child = INT(), INT(), XID()
        found = False
        with self._trap_window_errors() as check:
            found = bool(self.x.XTranslateCoordinates(self.dpy, wid, root, 0, 0, x, y, child))
            bad = check()
        if not found or bad:
            raise SystemExit(f"cannot find where X11 window {wid} is; run `windows` to list window IDs")
        return x.value, y.value

    def window_size(self, wid: int) -> tuple[int, int]:
        """Window `wid`'s size on the screen."""
        root, x, y, width, height, border, depth = XID(), INT(), INT(), UINT(), UINT(), UINT(), UINT()
        found = False
        with self._trap_window_errors() as check:
            found = bool(self.x.XGetGeometry(self.dpy, wid, root, x, y, width, height, border, depth))
            bad = check()
        if not found or bad:
            raise SystemExit(f"cannot size X11 window {wid}; run `windows` to list window IDs")
        return width.value, height.value

    def wait_for_window(self, title: str | tuple[str, ...], pid: int, timeout: float = 20):
        titles = (title,) if isinstance(title, str) else title
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            matches = [wid for wid, name in self.windows(pid=pid) if any(matches_host_title(name, t) for t in titles)]
            if len(matches) == 1 and self._focus(matches[0]):
                return matches[0]
            time.sleep(0.1)
        raise SystemExit(f"no focused {title!r} window for pid {pid} within {timeout:.0f} s")

    def focus_fullscreen(self, title: str, width: int, height: int) -> bool:
        """Resize and focus the one matching window for the benchmark."""
        matches = [wid for wid, name in self.windows() if name == title]
        return len(matches) == 1 and self._focus(matches[0], size=(width, height))

    def require_xtest(self):
        # Negotiate the extension before timestamping the first injection.
        query = self.t.XTestQueryExtension
        query.argtypes = [ctypes.c_void_p, *([ctypes.POINTER(ctypes.c_int)] * 4)]
        if not query(self.dpy, *(ctypes.c_int() for _ in range(4))):
            raise SystemExit("X server does not support XTEST")

    def tap(self, name: str) -> int:
        code = self.keycode(self.keysym(name))
        at = time.monotonic_ns()
        self.key(code, True)
        self.key(code, False)
        self._flush()
        return at

    def _flush(self, pause: float = 0.0):
        self.x.XFlush(self.dpy)
        if pause:
            time.sleep(pause)

    def keysym(self, name: str) -> int:
        sym = self.x.XStringToKeysym(ALIASES.get(name, name).encode())
        if not sym:
            raise SystemExit(f"unknown key {name!r}")
        return sym

    def keycode(self, sym: int) -> int:
        code = self.x.XKeysymToKeycode(self.dpy, sym)
        if not code:
            raise SystemExit(f"no key on this keymap types keysym 0x{sym:x}")
        return code

    def key(self, code: int, down: bool):
        self.t.XTestFakeKeyEvent(self.dpy, code, int(down), 0)
        if down:
            self.held_keys.add(code)
        else:
            self.held_keys.discard(code)

    def chord(self, names: list[str]):
        codes = [self.keycode(self.keysym(n)) for n in names]
        for c in codes:
            self.key(c, True)
        for c in reversed(codes):
            self.key(c, False)
        self._flush(CHORD_PAUSE_MS / 1000)

    def type_char(self, ch: str):
        sym = self.keysym(CHAR_KEYSYMS.get(ch, ch))
        code = self.keycode(sym)
        # The keysym sits at shift level 1 when the plain key types another.
        shifted = self.x.XKeycodeToKeysym(self.dpy, code, 0) != sym
        shift = self.keycode(self.keysym("Shift_L"))
        if shifted:
            self.key(shift, True)
        self.key(code, True)
        self.key(code, False)
        if shifted:
            self.key(shift, False)
        self._flush(0.02)

    def move(self, x: int, y: int):
        self.t.XTestFakeMotionEvent(self.dpy, -1, x, y, 0)
        self._flush(0.08)

    def _button(self, n: int, down: bool):
        self.t.XTestFakeButtonEvent(self.dpy, n, int(down), 0)
        if down:
            self.held_buttons.add(n)
        else:
            self.held_buttons.discard(n)

    def button(self, n: int, down: bool):
        self._button(n, down)
        self._flush(0.05)

    def run(self, tokens: list[str], *, pause: Callable[[float], None] = time.sleep):
        for tok in tokens:
            pause(0)
            kind, _, arg = tok.partition(":")
            if kind == "text" and arg is not None:
                for ch in arg:
                    pause(0)
                    self.type_char(ch)
            elif kind == "sleep":
                pause(float(arg))
            elif kind == "move":
                x, y = (int(v) for v in arg.split(","))
                self.move(x, y)
            elif kind in ("click", "rclick"):
                n = 3 if kind == "rclick" else int(arg or 1)
                self.button(n, True)
                self.button(n, False)
                time.sleep(0.1)
            elif kind in ("press", "release"):
                self.button(int(arg), kind == "press")
            elif kind in ("keydown", "keyup"):
                self.key(self.keycode(self.keysym(arg)), kind == "keydown")
                self._flush(0.05)
            elif kind == "scroll":
                n = int(arg)
                for _ in range(abs(n)):
                    pause(0)
                    self.button(5 if n > 0 else 4, True)
                    self.button(5 if n > 0 else 4, False)
            elif kind in ("swipe", "swipe-x"):
                raise SystemExit("swipe needs the GNOME backend; Xvfb has no precise scroll device")
            else:
                self.chord(tok.split("+"))
            pause(0.05)
        self._flush()
