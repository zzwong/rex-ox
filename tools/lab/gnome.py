"""Headless GNOME Shell on Wayland: a compositor with a virtual monitor and
its own D-Bus, input through Clutter virtual devices, and screenshots.

Input takes the tokens `xtest.py` documents, with screen coordinates.
Pointer input is refused while no window has focus: the shell's own panel
would take the click, and it can show things from outside the lab.
"""

import ast
import json
import re
import shutil
import subprocess
import time
import xml.etree.ElementTree as ElementTree
from collections.abc import Sequence
from contextlib import suppress
from pathlib import Path

from core import Lab, time_left, wait_for

WAYLAND_DISPLAY = "rexlab"
SESSION_ENV = {"XDG_SESSION_TYPE": "wayland", "XDG_CURRENT_DESKTOP": "GNOME"}

KEYSYMS = {
    "ctrl": 0xFFE3, "shift": 0xFFE1, "alt": 0xFFE9, "super": 0xFFEB,
    "Control_L": 0xFFE3, "Shift_L": 0xFFE1, "Alt_L": 0xFFE9, "Super_L": 0xFFEB,
    "enter": 0xFF0D, "Return": 0xFF0D, "esc": 0xFF1B, "Escape": 0xFF1B, "tab": 0xFF09, "Tab": 0xFF09,
    "backspace": 0xFF08, "BackSpace": 0xFF08, "delete": 0xFFFF, "Delete": 0xFFFF, "space": 0x20,
    "home": 0xFF50, "Home": 0xFF50, "end": 0xFF57, "End": 0xFF57,
    "Menu": 0xFF67,
    "left": 0xFF51, "Left": 0xFF51, "up": 0xFF52, "Up": 0xFF52, "right": 0xFF53, "Right": 0xFF53,
    "down": 0xFF54, "Down": 0xFF54, "pageup": 0xFF55, "Prior": 0xFF55, "pagedown": 0xFF56, "Next": 0xFF56,
    "comma": 0x2C, "period": 0x2E, "slash": 0x2F, "minus": 0x2D, "equal": 0x3D, "semicolon": 0x3B,
    "apostrophe": 0x27, "bracketleft": 0x5B, "bracketright": 0x5D, "backslash": 0x5C, "grave": 0x60,
}
for n in range(1, 13):
    KEYSYMS[f"F{n}"] = 0xFFBE + n - 1


def parse_swipe(spec: str) -> tuple[int, int, int]:
    """`DY[xN][@MS]` for the swipe token: N finger deltas of DY logical
    pixels, MS milliseconds apart. Positive DY scrolls down."""
    match = re.fullmatch(r"([+-]?\d+)(?:x(\d+))?(?:@(\d+))?", spec)
    if not match or int(match[2] or 1) < 1:
        raise SystemExit(f"swipe takes DY[xN][@MS], such as swipe:-3x4@8; got {spec!r}")
    return int(match[1]), int(match[2] or 1), int(match[3] or 8)


def run_checked(argv: list[str], env: dict | None = None, *, timeout: float | None = None) -> str:
    """Report a missing or failing shell tool's own error instead of a traceback."""
    try:
        out = subprocess.run(argv, env=env, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        raise SystemExit(f"{argv[0]} did not finish before its deadline") from None
    except OSError as error:
        raise SystemExit(f"can't run {argv[0]}: {error}") from error
    if out.returncode != 0:
        reason = (out.stderr.strip() or out.stdout.strip()).replace("\n", " ")
        raise SystemExit(f"{' '.join(argv)} failed: {reason}")
    return out.stdout


def gvariant_uuid(uuid: str) -> str:
    """One UUID as a GVariant string literal for the shell's settings. A UUID
    needs no escaping, so one that would is refused."""
    if not uuid or "'" in uuid:
        raise SystemExit(f"{uuid!r} can't be written into the shell's enabled-extensions")
    return f"'{uuid}'"


def extension_uuid(source: Path) -> str:
    """The UUID of an unpacked extension, which is what the shell and its
    settings call it. A package unpacks to a directory named after it."""
    metadata = source / "metadata.json"
    if not metadata.is_file():
        raise SystemExit(f"{source} has no metadata.json, so it isn't an unpacked GNOME Shell extension")
    uuid = json.loads(metadata.read_text()).get("uuid")
    if uuid != source.name:
        raise SystemExit(f"{source} is {uuid!r}'s extension; name its directory {uuid!r} instead")
    return uuid


def package_schema_dir(source: Path) -> Path | None:
    """The schema directory an extension's package ships beside it, such as
    `usr/share/glib-2.0/schemas` next to `usr/share/gnome-shell`. Only the
    nearest one counts, and the walk stops at the filesystem root, so an
    unpacked tree never collects the system's own schemas."""
    for parent in source.parents:
        if parent.parent == parent:
            # `/` would spell the system's /usr/share/glib-2.0/schemas.
            return None
        for relative in ("glib-2.0/schemas", "usr/share/glib-2.0/schemas"):
            if (found := parent / relative).is_dir():
                return found
    return None


def schema_ids(schema: Path) -> list[str]:
    """The schema IDs one `.gschema.xml` file declares."""
    try:
        root = ElementTree.parse(schema).getroot()
    except ElementTree.ParseError as error:
        raise SystemExit(f"{schema}: {error}") from error
    return [element.get("id") for element in root.iter("schema") if element.get("id")]


def settings_schema(source: Path) -> str | None:
    """The schema ID an extension's metadata names for its settings."""
    return json.loads((source / "metadata.json").read_text()).get("settings-schema")


def schema_belongs(schema: Path, uuid: str, settings: str | None) -> bool:
    """Whether a schema file declares the extension's settings schema. A
    package's schema directory holds other packages' files too, so the
    declared IDs decide, not the file name or the rest of its text."""
    name = uuid.split("@")[0]
    return any(schema_id == settings or name in schema_id for schema_id in schema_ids(schema))


def install_extension(source: Path, data_dir: Path, *, timeout: float | None = None) -> str:
    """Copy an unpacked extension into `data_dir`, where the shell reads its
    extensions from, with the schemas its package ships beside it. Returns
    the UUID, which enables it."""
    source = source.expanduser().resolve()
    uuid = extension_uuid(source)
    dest = data_dir / "gnome-shell" / "extensions" / uuid
    if dest.exists():
        shutil.rmtree(dest)
    shutil.copytree(source, dest)
    schemas = dest / "schemas"
    if not (schemas / "gschemas.compiled").is_file():
        if (package := package_schema_dir(source)) is not None:
            settings = settings_schema(source)
            for schema in sorted(package.glob("*.gschema.xml")):
                if schema_belongs(schema, uuid, settings):
                    schemas.mkdir(exist_ok=True)
                    shutil.copy2(schema, schemas / schema.name)
        if any(schemas.glob("*.gschema.xml")):
            # The shell reads an extension's settings from the schemas
            # compiled in its own directory.
            run_checked(["glib-compile-schemas", str(schemas)], timeout=timeout)
    return uuid


def shell_setting(env: dict, key: str, value: str, *, timeout: float | None = None):
    """One of the lab shell's own settings, in the same keyfile backend the
    shell reads."""
    run_checked(["gsettings", "set", "org.gnome.shell", key, value], env, timeout=timeout)


def keyval(name: str) -> int:
    if name in KEYSYMS:
        return KEYSYMS[name]
    if len(name) == 1:
        # Latin-1 keysyms are the code point; the rest are offset.
        return ord(name) if ord(name) < 0x100 else 0x01000000 | ord(name)
    raise SystemExit(f"unknown key {name!r}")


class Gnome:
    def __init__(self, lab: Lab, eval_timeout: float | None = None):
        self.lab = lab
        self.eval_timeout = eval_timeout
        # When the last swipe motion was submitted, for the benchmark's
        # event-to-paint latency. A new swipe replaces it.
        self.last_swipe_ns = None

    def session_env(self) -> dict:
        state = self.lab.load()
        if "dbus" not in state:
            raise SystemExit(f"headless GNOME isn't running in lab {self.lab.name}; run `gnome start` first")
        return {**SESSION_ENV, "DBUS_SESSION_BUS_ADDRESS": state["dbus"]}

    def env(self) -> dict:
        return self.lab.env(**self.session_env())

    def start(self, size: str, extensions: Sequence[str] = (), *, setup_timeout: float | None = None,
              extra_monitors: Sequence[str] = (), private_system_bus: bool = False):
        lab = self.lab
        # A bad extension stops here, before anything is started.
        uuids = [install_extension(Path(source), lab.dir / "data", timeout=setup_timeout) for source in extensions]
        enabled = [gvariant_uuid(uuid) for uuid in uuids]
        # The address goes to a file: a pipe would close when this script
        # exits, and dbus-daemon's next write to it would kill it.
        address_file = lab.dir / "logs" / "dbus-address"
        address_file.unlink(missing_ok=True)
        lab.spawn("dbus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                           f"--address=unix:path={lab.run}/bus"], lab.env(**SESSION_ENV), stdout=open(address_file, "wb"))
        wait_for(address_file, 10, "dbus-daemon's address")
        deadline = time.time() + 10
        while not (address := address_file.read_text().strip()) and time.time() < deadline:
            time.sleep(0.1)
        with lab.edit_state() as state:
            state["dbus"] = address
        shell_env = lab.env(**self.session_env(), GSETTINGS_BACKEND="keyfile")
        if private_system_bus:
            # Shell 50 needs a system-bus connection to initialize. The
            # private bus has none of the host system services.
            shell_env["DBUS_SYSTEM_BUS_ADDRESS"] = address
        try:
            # The first-run tour grabs the keyboard even when Mutter reports
            # the Rex window as focused. Mark it seen in the lab's settings only.
            shell_setting(shell_env, "welcome-dialog-last-shown-version", "'999'", timeout=setup_timeout)
            if enabled:
                # Extensions are off by default and the shell reads this at
                # startup, before there is a bus to ask.
                shell_setting(shell_env, "disable-user-extensions", "false", timeout=setup_timeout)
                shell_setting(shell_env, "enabled-extensions", "[" + ", ".join(enabled) + "]", timeout=setup_timeout)
        except SystemExit:
            # The shell can't be configured, so leave no half-started bus behind.
            lab.stop("dbus")
            with lab.edit_state() as state:
                state.pop("dbus", None)
            raise
        lab.spawn("gnome-shell", ["gnome-shell", "--headless", "--wayland", "--no-x11",
                                  "--wayland-display", WAYLAND_DISPLAY, "--virtual-monitor", size,
                                  *(arg for monitor in extra_monitors for arg in ("--virtual-monitor", monitor)),
                                  "--unsafe-mode"], shell_env)
        wait_for(lab.run / WAYLAND_DISPLAY, 30, "gnome-shell's Wayland socket")
        # Hiding the overview any earlier can leave an invisible cover that takes every click.
        self.wait_until_started()
        self.eval("Main.overview.hide()")
        # A virtual device drops the first event sent before it's ready.
        self.devices()
        time.sleep(1)
        # Creating the virtual pointer lands it in the screen's top-left hot
        # corner, which opens the overview. The overview keeps the keyboard,
        # so the next window would never be focused and keys meant for it
        # would go to the shell's search field instead.
        self.eval("Main.overview.hide()")
        time.sleep(0.5)
        with lab.edit_state() as state:
            state["display"] = {"kind": "wayland", "name": WAYLAND_DISPLAY, "size": size}

    def wait_until_started(self, timeout: float = 30):
        """Returns once the shell has removed the cover that blocks input while it starts."""
        deadline = time.monotonic() + timeout
        while (reply := self.eval("Main.layoutManager._startingUp")) != "(true, 'false')":
            # Asking too early gives no answer or an error. A missing property gives an empty answer.
            if reply.startswith("(true,") and reply != "(true, 'true')":
                raise SystemExit("can't tell when this GNOME Shell has started: "
                                 "Main.layoutManager._startingUp isn't true or false")
            if time.monotonic() >= deadline:
                raise SystemExit(f"GNOME Shell didn't finish starting within {timeout:.0f} s"
                                 f" (last answer: {reply or 'none'}); check the lab's gnome-shell and D-Bus logs")
            time.sleep(0.1)

    def extension(self, action: str, uuid: str):
        """Turn an extension on or off in the running shell, as its own
        Extensions D-Bus interface does — the way Settings would."""
        # GNOME Shell exports `org.gnome.Shell.Extensions` on its own
        # `/org/gnome/Shell` object. `/org/gnome/Shell/Extensions` belongs to
        # the separate D-Bus-activated extensions app, which forwards to the
        # shell; calling the shell keeps that helper out of the lab.
        method = {"enable": "EnableExtension", "disable": "DisableExtension"}[action]
        out = subprocess.run(["gdbus", "call", "--session", "--dest", "org.gnome.Shell", "--object-path",
                              "/org/gnome/Shell", "--method",
                              f"org.gnome.Shell.Extensions.{method}", uuid],
                             env=self.env(), capture_output=True, text=True)
        if out.returncode != 0 or not out.stdout.strip().startswith("(true"):
            reason = (out.stdout.strip() or out.stderr.strip()).replace("\n", " ")
            raise SystemExit(f"the lab's shell didn't {action} {uuid}: {reason}"
                             f" (see {self.lab.dir / 'logs' / 'gnome-shell.log'})")
        print(f"{uuid} {'enabled' if action == 'enable' else 'disabled'}")

    def wait_for_window(self, title: str | tuple[str, ...], pid: int, timeout: float = 20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            window = self.focus_window(pid, title=title)
            if window:
                return window
            # Focus queries cross D-Bus; leave the shell room while it maps.
            time.sleep(0.25)
        raise SystemExit(f"no focused {title!r} window for pid {pid} within {timeout:.0f} s")

    def stop(self):
        with self.lab.state_lock():
            self.lab.stop("gnome-shell")
            self.lab.stop("dbus")
            with self.lab.edit_state() as state:
                state.pop("dbus", None)
                if state.get("display", {}).get("kind") == "wayland":
                    state.pop("display")

    def eval(self, js: str, *, operation: str | None = None) -> str:
        # Shell.Eval runs JavaScript inside the lab's own gnome-shell, which
        # `--unsafe-mode` allows; it's how input and window queries work there.
        # The lab's private bus is the only one this reaches.
        out = subprocess.run(["gdbus", "call", "--session", "--dest", "org.gnome.Shell", "--object-path",
                              "/org/gnome/Shell", "--method", "org.gnome.Shell.Eval", js],
                             env=self.env(), capture_output=True, text=True, timeout=self.eval_timeout)
        reply = out.stdout.strip()
        if operation is not None:
            value = None
            if out.returncode == 0 and reply.startswith("(true,"):
                with suppress(SyntaxError, ValueError):
                    value = ast.literal_eval(reply.replace("(true,", "(True,", 1))
            if (not isinstance(value, tuple) or len(value) != 2 or value[0] is not True
                    or not isinstance(value[1], str)):
                reason = out.stderr.strip() or reply or "no Shell.Eval reply"
                raise SystemExit(f"{operation} failed: {reason}")
        return reply

    def devices(self):
        self.eval("if (!global._labKb) {"
                  " let seat = global.stage.context.get_backend().get_default_seat();"
                  " global._labKb = seat.create_virtual_device(imports.gi.Clutter.InputDeviceType.KEYBOARD_DEVICE);"
                  " global._labPt = seat.create_virtual_device(imports.gi.Clutter.InputDeviceType.POINTER_DEVICE);"
                  "}")

    def result(self, js: str):
        """What `js` evaluates to, which must be JSON text."""
        out = self.eval(js)
        # gdbus prints a GVariant tuple, `(true, 'TEXT')`, whose string
        # escapes Python reads the same way.
        ok, text = ast.literal_eval(out.replace("(true,", "(True,", 1).replace("(false,", "(False,", 1))
        if not ok:
            raise SystemExit(f"gnome-shell couldn't run that: {text}")
        v = json.loads(text)
        # Eval serialises its result as JSON once more.
        while isinstance(v, str):
            v = json.loads(v)
        return v

    def focused(self) -> list | None:
        return self.result("let w = global.display.focus_window; let r = w ? w.get_frame_rect() : null;"
                           " JSON.stringify(r ? [r.x, r.y, r.width, r.height] : null)")

    def set_clipboard_text(self, value: str):
        # Owning the selection in the private shell avoids the temporary
        # client window that a standalone copy command can need to focus.
        # Keep newlines and escapes across gdbus's GVariant string parsing.
        codepoints = json.dumps([ord(char) for char in value])
        self.result("let St = imports.gi.St;"
                    f" St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD,"
                    f" String.fromCodePoint(...{codepoints}));"
                    " JSON.stringify(true)")

    def windows(self) -> list:
        return self.result("JSON.stringify(global.get_window_actors().map(a => a.meta_window)"
                           ".map(w => [w.get_id(), w.get_title()]))")

    def window_buffer_rect(self, window_id: int) -> list[int]:
        """Where the window draws, which can include space outside its frame."""
        rect = self.result("let w = global.get_window_actors().map(a => a.meta_window)"
                           f".find(w => w.get_id() === {window_id});"
                           " let r = w ? w.get_buffer_rect() : null;"
                           " JSON.stringify(r ? [r.x, r.y, r.width, r.height] : null)")
        if rect is None:
            raise SystemExit(f"cannot find where Wayland window {window_id} is; run `windows` to list window IDs")
        return rect

    def activate(self, window_id: int, timeout: float = 10):
        """Raise `window_id` and wait until the shell gives it the keyboard,
        so input sent next reaches it instead of the window or overview that
        had the keys."""
        if not 1 < window_id <= 0xffffffff:
            raise SystemExit(f"cannot focus Wayland window {window_id}; run `windows` to list window IDs")
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.take_focus(window_id):
                return
            time.sleep(0.1)
        raise SystemExit(f"window {window_id} never took keyboard focus within {timeout:.0f} s"
                         " (run `windows` to list window IDs)")

    def window_of(self, pid: int, title: str | tuple[str, ...] | None) -> int | None:
        """The ID of the window `pid` opened with a matching title, as on X11."""
        if title is None:
            match = "true"
        else:
            titles = (title,) if isinstance(title, str) else title
            match = "(" + " || ".join(f"w.get_title() === {json.dumps(t)}"
                                     f" || w.get_title()?.startsWith({json.dumps(f'{t} — ')})"
                                     for t in titles) + ")"
        return self.result("let w = global.get_window_actors().map(a => a.meta_window)"
                           f".find(w => w.get_pid() === {pid} && {match});"
                           " JSON.stringify(w ? w.get_id() : null)")

    def take_focus(self, window_id: int, *, fullscreen: bool = False) -> bool:
        """Ask the shell to focus `window_id`, if it isn't in front already,
        and report whether the keys reach it now. The overview holds the keys
        even while a window reports focus, so it is hidden first."""
        resize = " if (w && !w.is_fullscreen()) w.make_fullscreen();" if fullscreen else ""
        full_size = " && w.is_fullscreen()" if fullscreen else ""
        return self.result(f"let w = global.get_window_actors().map(a => a.meta_window)"
                           f".find(w => w.get_id() === {window_id});"
                           f"{resize}"
                           " if (w && (w !== global.display.focus_window || !w.appears_focused"
                           " || Main.overview.visible)) { Main.overview.hide(); Main.activateWindow(w); }"
                           " JSON.stringify(!!w && w === global.display.focus_window && w.appears_focused"
                           f" && !Main.overview.visible && Main.modalCount === 0{full_size})")

    def focus_window(self, pid: int, *, title: str | tuple[str, ...] | None = None,
                     fullscreen: bool = False) -> int | None:
        window_id = self.window_of(pid, title)
        if window_id is not None and self.take_focus(window_id, fullscreen=fullscreen):
            return window_id
        return None

    def tap(self, name: str) -> int:
        return self.timed_chord(name)

    def timed_chord(self, *names: str) -> int:
        syms = [keyval(name) for name in names]
        # Stamp at the virtual keyboard, not before starting gdbus.
        return self.result("let t = imports.gi.GLib.get_monotonic_time();"
                           f" for (let s of {syms}) global._labKb.notify_keyval(t, s, imports.gi.Clutter.KeyState.PRESSED);"
                           f" for (let s of {syms[::-1]}) global._labKb.notify_keyval(t + 1000, s, imports.gi.Clutter.KeyState.RELEASED);"
                           " JSON.stringify(t)") * 1000

    def _keys(self, syms: list[int]):
        self.eval("let t = imports.gi.GLib.get_monotonic_time();"
                  f"for (let s of {syms}) global._labKb.notify_keyval(t, s, imports.gi.Clutter.KeyState.PRESSED);"
                  f"for (let s of {list(reversed(syms))})"
                  " global._labKb.notify_keyval(t + 1000, s, imports.gi.Clutter.KeyState.RELEASED);")
        time.sleep(0.08)

    def _key(self, sym: int, down: bool):
        state = "PRESSED" if down else "RELEASED"
        self.eval("global._labKb.notify_keyval(imports.gi.GLib.get_monotonic_time(), "
                  f"{sym}, imports.gi.Clutter.KeyState.{state})")
        time.sleep(0.05)

    def _pointer_ok(self):
        if not self.focused():
            raise SystemExit("no window has focus; refusing pointer input")

    def _button(self, n: int, down: bool):
        state = "PRESSED" if down else "RELEASED"
        self.eval("global._labPt.notify_button(imports.gi.GLib.get_monotonic_time(), "
                  f"{n}, imports.gi.Clutter.ButtonState.{state})",
                  operation=f"GNOME button {n} {state.lower()}")

    def held_click(self, n: int, seconds: float):
        self.devices()
        self._click(n, hold=seconds)
        time.sleep(0.05)

    def _click(self, n: int, *, hold: float | None = None):
        self._pointer_ok()
        try:
            self._button(n, True)
            if hold is not None:
                time.sleep(hold)
                self._pointer_ok()
            self._button(n, False)
            time.sleep(0.05)
        except BaseException:
            # The press may have reached the virtual pointer even if the click failed.
            # Bypass the focus check for cleanup and preserve the click error.
            with suppress(BaseException):
                self._button(n, False)
            raise

    def _swipe(self, delta: int, count: int, ms: int, *, horizontal: bool = False):
        """Schedule the deltas on the shell's clock. A D-Bus round trip per
        event would space them by the reply time and make frame gaps measure
        the driver, not the app."""
        # GPUI's Wayland client multiplies a continuous delta by three
        # before the app sees it, so send a third to land the requested pixels.
        step = delta / 3
        axis = "dx" if horizontal else "dy"
        x, y = ("dx", "0") if horizontal else ("0", "dy")
        finish = "HORIZONTAL" if horizontal else "VERTICAL"
        interval = max(ms, 1)
        self.eval(
            "(() => {"
            " global._labSwipeDone = 0; global._labSwipeMotion = 0;"
            f" let n = {count}, {axis} = {step!r}, interval = {interval}, i = 0;"
            " global._labSwipeTimer = imports.gi.GLib.timeout_add(imports.gi.GLib.PRIORITY_DEFAULT, interval, () => {"
            "  let t = imports.gi.GLib.get_monotonic_time();"
            "  if (i < n) {"
            f"   global._labPt.notify_scroll_continuous(t, {x}, {y}, imports.gi.Clutter.ScrollSource.FINGER,"
            "                                          imports.gi.Clutter.ScrollFinishFlags.NONE);"
            "   global._labSwipeMotion = t; i++; return true;"
            "  }"
            "  global._labPt.notify_scroll_continuous(t, 0, 0, imports.gi.Clutter.ScrollSource.FINGER,"
            f"                                         imports.gi.Clutter.ScrollFinishFlags.{finish});"
            "  global._labSwipeDone = t; return false;"
            " });"
            "})(); true")
        limit = count * interval / 1000 + 3
        deadline = time.monotonic() + limit
        time.sleep(max(0.0, count * interval / 1000 - 0.02))
        while True:
            done, motion = self.result("JSON.stringify([global._labSwipeDone, global._labSwipeMotion])")
            if done:
                self.last_swipe_ns = motion * 1000
                return
            if time.monotonic() >= deadline:
                raise SystemExit(f"swipe of {count} events didn't finish within {limit:.0f} s")
            time.sleep(0.02)

    def run(self, tokens: list[str]):
        self.devices()
        pressed: set[int] = set()
        for tok in tokens:
            kind, _, arg = tok.partition(":")
            if kind == "text":
                for ch in arg:
                    self._keys([keyval("space" if ch == " " else "Return" if ch == "\n" else ch)])
            elif kind == "sleep":
                time.sleep(float(arg))
            elif kind == "move":
                try:
                    self._pointer_ok()
                    x, y = (int(v) for v in arg.split(","))
                    # The overview opens from the hot corner and would take the input.
                    self.eval("Main.overview.hide()", operation="GNOME pointer move (hide overview)")
                    self.eval(f"global._labPt.notify_absolute_motion(imports.gi.GLib.get_monotonic_time(), {x}, {y})",
                              operation="GNOME pointer move")
                    time.sleep(0.15)
                    self.eval("Main.overview.hide()", operation="GNOME pointer move (hide overview)")
                except BaseException:
                    # End this batch's interrupted drag even if the window lost focus.
                    for n in pressed:
                        with suppress(BaseException):
                            self._button(n, False)
                    raise
            elif kind in ("click", "rclick"):
                n = 3 if kind == "rclick" else int(arg or 1)
                self._click(n)
                pressed.discard(n)
                time.sleep(0.1)
            elif kind in ("press", "release"):
                self._pointer_ok()
                n = int(arg)
                self._button(n, kind == "press")
                time.sleep(0.05)
                if kind == "press":
                    pressed.add(n)
                else:
                    pressed.discard(n)
            elif kind in ("keydown", "keyup"):
                self._key(keyval(arg), kind == "keydown")
            elif kind == "scroll":
                self._pointer_ok()
                n = int(arg)
                d = "DOWN" if n > 0 else "UP"
                for _ in range(abs(n)):
                    self.eval("global._labPt.notify_discrete_scroll(imports.gi.GLib.get_monotonic_time(),"
                              f" imports.gi.Clutter.ScrollDirection.{d}, imports.gi.Clutter.ScrollSource.WHEEL)")
                    time.sleep(0.05)
            elif kind in ("swipe", "swipe-x"):
                self._pointer_ok()
                self._swipe(*parse_swipe(arg), horizontal=kind == "swipe-x")
            else:
                self._keys([keyval(k) for k in tok.split("+")])
            time.sleep(0.05)

    def shot(self, out: str, *, deadline: float | None = None):
        time.sleep(min(0.4, time_left(deadline)) if deadline is not None else 0.4)
        reply = run_checked(["gdbus", "call", "--session", "--dest", "org.gnome.Shell.Screenshot", "--object-path",
                             "/org/gnome/Shell/Screenshot", "--method", "org.gnome.Shell.Screenshot.Screenshot",
                             "false", "false", out], self.env(), timeout=time_left(deadline)).strip()
        if not reply.startswith("(true,"):
            raise SystemExit(f"GNOME screenshot failed: {reply or 'no screenshot reply'}")
