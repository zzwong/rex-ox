"""Connect the lab GUI to one explicitly selected display; never the host bus."""

import contextlib
import json
import os
import re
import shutil
import stat
import subprocess
import time
from pathlib import Path

from cancel import checkpoint, pause
from core import WORKSPACE_TITLE
from gnome import Gnome
from lab import display_env, shot, x11_start
from results import wayland_outputs


def command(*args, env=None, timeout=5):
    checkpoint()
    result = subprocess.run(args, env=env, check=True, capture_output=True, text=True, timeout=timeout)
    checkpoint()
    return result.stdout.strip()


def wait_for(probe, message, seconds=15):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        checkpoint()
        if result := probe():
            return result
        pause(0.15)
    raise RuntimeError(message)


def inotify_count():
    count = 0
    for fd in Path("/proc").glob("[0-9]*/fd/[0-9]*"):
        with contextlib.suppress(OSError):
            count += "inotify" in os.readlink(fd)
    return count


def inotify_threshold():
    # Keep the original 48-instance reserve on hosts with a limit of 128.
    try:
        limit = int(Path("/proc/sys/fs/inotify/max_user_instances").read_text())
    except (OSError, ValueError):
        return 80
    return min(limit - 48, limit * 5 // 8)


def headless_gnome_running():
    for proc in Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if ((proc / "comm").read_text().strip() == "gnome-shell"
                    and b"--headless" in (proc / "cmdline").read_bytes().split(b"\0")):
                return True
    return False


class Desktop:
    def __init__(self, dry, scratch):
        self.dry = dry
        self.kind = os.environ.get("XDG_SESSION_TYPE", "unknown")
        self.scratch = scratch
        self.name = self.kind
        if not dry and self.kind == "wayland" and shutil.which("hyprctl"):
            if os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"):
                self.name = "hyprland"
        desktops = os.environ.get("XDG_CURRENT_DESKTOP", "").lower().split(":")
        if not dry and self.name == "wayland" and "gnome" in desktops and os.environ.get("WAYLAND_DISPLAY"):
            self.name = "gnome"
        self.native_wayland = self.name in ("hyprland", "gnome")
        self.native_x11 = self.kind == "x11" and not os.environ.get("WAYLAND_DISPLAY")
        self.home = Path.home()
        self.config = Path(os.environ.get("XDG_CONFIG_HOME") or self.home / ".config")

    @staticmethod
    def hypr(*request):
        return json.loads(command("hyprctl", "-j", *request))

    def identity(self):
        if self.dry:
            return {"backend": "headless GNOME / Xvfb", "gnome": command("gnome-shell", "--version")}
        if self.name == "gnome":
            return {"backend": "native Wayland", "compositor": "GNOME",
                    "version": command("gnome-shell", "--version") if shutil.which("gnome-shell") else "unknown"}
        if self.native_wayland:
            hypr = self.hypr("version")
            return {"backend": "native Wayland", "compositor": "Hyprland",
                    "version": hypr.get("version") or hypr.get("tag") or hypr.get("commit", "unknown")}
        if self.native_x11:
            return {"backend": "native X11", "desktop": os.environ.get("XDG_CURRENT_DESKTOP", "unknown"),
                    "Xorg": subprocess.run(["Xorg", "-version"], capture_output=True, text=True, timeout=5).stderr.strip()
                    if shutil.which("Xorg") else "not found on PATH"}
        return {"backend": self.kind, "desktop": os.environ.get("XDG_CURRENT_DESKTOP", "unknown")}

    def monitors(self):
        return self.hypr("monitors")

    def ime(self):
        frameworks = ("fcitx5", "fcitx", "ibus-daemon")
        for name in frameworks:
            if subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", name], stdout=subprocess.DEVNULL,
                              timeout=3).returncode == 0:
                return name
        return None

    def display(self, lab, check):
        if self.dry and check != "swipe-x11":
            count = inotify_count()
            threshold = inotify_threshold()
            if count >= threshold:
                raise RuntimeError(f"inotify fd count {count} >= {threshold}; not starting headless GNOME")
            if headless_gnome_running():
                raise RuntimeError("another headless GNOME Shell is already running")
            print(f"Headless GNOME preflight: {count} inotify fds (<{threshold}).", flush=True)
        return Display(self, lab, check)


class Display:
    def __init__(self, desktop, lab, check):
        self.desktop = desktop
        self.lab = lab
        self.check = check
        self.dry = desktop.dry
        self.x11 = check == "swipe-x11"
        self.gnome = Gnome(lab, eval_timeout=10) if self.dry and not self.x11 else None
        self.pid = None
        self.window = None

    def start(self):
        lab = self.lab
        if self.dry:
            if self.x11:
                x11_start(lab, None, "1280x800", handle_signals=False)
            else:
                assert self.gnome
                extra = ("1920x1200",) if self.check == "mixed-dpi" else ()
                self.gnome.start("1400x900", extra_monitors=extra, private_system_bus=True)
                if self.check == "swipe-wayland":
                    # Keep the synthetic finger stream away from GNOME's
                    # global workspace switching on a bare headless seat.
                    self.gnome.eval("let Gio = imports.gi.Gio;"
                                    " new Gio.Settings({schema_id:'org.gnome.mutter'}).set_boolean('dynamic-workspaces', false);"
                                    " new Gio.Settings({schema_id:'org.gnome.desktop.wm.preferences'}).set_int('num-workspaces', 1); true",
                                    operation="configure the private shell workspace")
            return {**display_env(lab), "VK_ICD_FILENAMES": self.software_icd()}
        return self.native_env()

    @staticmethod
    def software_icd():
        from core import LAVAPIPE
        return LAVAPIPE

    def native_env(self):
        if self.x11:
            display = os.environ.get("DISPLAY", "")
            if not re.fullmatch(r":\d+(?:\.\d+)?", display):
                raise ValueError("expected a local, native X11 display")
            auth = Path(os.environ.get("XAUTHORITY") or self.desktop.home / ".Xauthority")
            if not auth.is_file():
                raise ValueError("no Xauthority file for the native X11 display")
            shutil.copyfile(auth, self.lab.xauthority)
            return {"XDG_SESSION_TYPE": "x11", "DISPLAY": display, "XAUTHORITY": self.lab.xauthority}
        runtime = Path(os.environ["XDG_RUNTIME_DIR"])
        socket = runtime / os.environ["WAYLAND_DISPLAY"]
        if not socket.is_absolute() or not stat.S_ISSOCK(socket.stat().st_mode):
            raise ValueError("the running desktop's Wayland socket was not found")
        if self.desktop.name == "gnome":
            return {"WAYLAND_DISPLAY": socket, "XDG_SESSION_TYPE": "wayland", "XDG_CURRENT_DESKTOP": "GNOME"}
        if not shutil.which("grim"):
            raise ValueError("grim is required to save cropped Hyprland screenshots")
        return {"WAYLAND_DISPLAY": socket, "XDG_SESSION_TYPE": "wayland", "XDG_CURRENT_DESKTOP": "Hyprland"}

    def spawn_theme_gui(self, argv, env, roots):
        # The followed chain can change while the GUI watches it. Expose only
        # theme directories, not the rest of HOME or the host session bus.
        sandbox = ["bwrap", "--unshare-pid", "--as-pid-1", "--unshare-net", "--proc", "/proc",
                   "--dev", "/dev", "--dev-bind-try", "/dev/dri", "/dev/dri",
                   "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc", "--ro-bind", "/sys", "/sys",
                   "--tmpfs", "/tmp", "--bind", str(self.lab.dir), str(self.lab.dir)]
        for path in ("/bin", "/lib", "/lib64"):
            sandbox += ["--ro-bind-try", path, path]
        if not self.dry:
            socket = str(env["WAYLAND_DISPLAY"])
            sandbox += ["--ro-bind", socket, socket]
        for root in roots:
            sandbox += ["--ro-bind", str(root), str(root)]
        sandbox += ["--ro-bind", argv[0], argv[0], "--chdir", str(self.lab.home)]
        # Hyprland and the private shell report the application PID, not bwrap's.
        with (self.lab.dir / "gui-sandbox.json").open("w+b") as info:
            fd = info.fileno()
            proc = self.lab.spawn("gui", [*sandbox, "--info-fd", str(fd), "--", *argv], env, pass_fds=(fd,))

            def pid_ready():
                data = os.pread(fd, 4096, 0)
                if data.endswith(b"\n"):
                    return json.loads(data)["child-pid"]
                if not self.lab.running("gui"):
                    raise RuntimeError("the read-only theme sandbox could not start")
                return None

            return wait_for(pid_ready, f"theme sandbox did not report a GUI PID (launcher PID {proc.pid})", 5)

    def map(self, pid):
        self.pid, self.window = pid, None
        if self.gnome:
            self.window = self.gnome.wait_for_window(WORKSPACE_TITLE, pid)
        elif self.dry:
            from lab import backend
            with backend(self.lab) as display:
                self.window = display.wait_for_window(WORKSPACE_TITLE, pid)
        elif self.x11:
            self.window = wait_for(self.xwindow, "fixture window did not map on native X11")
        elif self.desktop.name == "gnome":
            log = self.lab.dir / "logs/gui.log"
            wait_for(lambda: wayland_outputs(log)[1], "fixture did not enter a Wayland output")
        else:
            self.window = wait_for(self.hypr_window, "fixture window did not map on native Wayland")["address"]

    def xwindow(self):
        try:
            matches = command("xdotool", "search", "--onlyvisible", "--pid", str(self.pid), env=self.xenv())
        except subprocess.CalledProcessError as error:
            if error.returncode == 1:
                return None
            raise
        return matches.splitlines()[0] if matches else None

    def xenv(self):
        if self.dry:
            return self.lab.env(**display_env(self.lab))
        return self.lab.env(DISPLAY=os.environ["DISPLAY"], XAUTHORITY=self.lab.xauthority, XDG_SESSION_TYPE="x11")

    @contextlib.contextmanager
    def xi2_capture(self):
        probe = Path(__file__).resolve().parent / "bin/xi2-scroll"
        if not self.x11 or not os.access(probe, os.X_OK):
            yield None
            return
        path = self.lab.dir / "logs/xi2.log"
        path.write_text("")
        self.lab.spawn("xi2", [str(probe), str(self.window)], self.xenv(), log="xi2.log")
        try:
            wait_for(lambda: b"ready\n" in path.read_bytes().splitlines(keepends=True), "XI2 capture could not start", 3)
        except RuntimeError:
            self.lab.stop("xi2")
            yield None
        else:
            try:
                yield path
            finally:
                self.lab.stop("xi2")

    def hypr_window(self):
        return next((w for w in self.desktop.hypr("clients") if w["pid"] == self.pid and w["mapped"]
                     and not w["xwayland"] and (not self.window or w["address"] == self.window)), None)

    def is_active(self):
        return self.desktop.hypr("activewindow").get("address") == self.window

    def screenshot(self, path):
        if self.dry:
            shutil.copyfile(shot(self.lab, "latest", deadline=time.monotonic() + 10), path)
        elif self.x11:
            command("import", "-window", str(self.window), str(path), env=self.xenv(), timeout=12)
        else:
            win = self.hypr_window()
            if not win or not self.is_active():
                raise ValueError("screen capture needs the fixture window focused and unobstructed")
            x, y = win["at"]
            w, h = win["size"]
            command("grim", "-g", f"{x},{y} {w}x{h}", str(path), env=self.lab.env(**self.native_env()), timeout=12)

    def input(self, *tokens):
        if not self.dry:
            raise ValueError("synthetic input requires a private display")
        if self.gnome:
            self.gnome.run(list(tokens))
        else:
            from lab import backend
            with backend(self.lab) as display:
                display.run(list(tokens))

    def prepare_swipe_pointer(self):
        if not self.dry:
            raise ValueError("synthetic pointer motion requires a private display")
        if not self.gnome:
            self.input(self.pane_pointer())
            return None
        self.gnome.activate(self.window)
        target = self.pane_pointer()
        x, y = (int(n) for n in target.removeprefix("move:").split(","))
        # A fresh virtual pointer can drop one axis of its first move. Use
        # distinct positions so a retry also updates the seat's hit test.
        self.input(f"move:{x - 40},{y}", target)
        state = self.gnome.result("let [x,y] = global.get_pointer();"
                                  " let actor = global.stage.get_actor_at_pos(imports.gi.Clutter.PickMode.REACTIVE, x, y);"
                                  " JSON.stringify({actual:[x,y], actor:actor?.constructor.name,"
                                  " window:actor?.get_meta_window?.()?.get_id()});")
        return {"target": [x, y], **state}

    def swipe_input(self, *tokens):
        if not self.dry:
            raise ValueError("synthetic scroll requires a private display")
        if self.gnome and tokens == ("tilt-wheel",):
            for direction in ("LEFT", "RIGHT"):
                self.gnome.eval("global._labPt.notify_discrete_scroll(imports.gi.GLib.get_monotonic_time(),"
                                f" imports.gi.Clutter.ScrollDirection.{direction}, imports.gi.Clutter.ScrollSource.WHEEL)",
                                operation="virtual wheel tilt")
        elif self.gnome and tokens == ("diagonal-finger",):
            self.gnome.eval("let {GLib, Clutter} = imports.gi; let t = GLib.get_monotonic_time();"
                            " global._labPt.notify_scroll_continuous(t, 20, 36, Clutter.ScrollSource.FINGER, 0);"
                            " global._labPt.notify_scroll_continuous(t, 0, 0, Clutter.ScrollSource.FINGER,"
                            " Clutter.ScrollFinishFlags.HORIZONTAL | Clutter.ScrollFinishFlags.VERTICAL)",
                            operation="virtual diagonal finger scroll")
        else:
            self.input(*(("click:6", "click:7") if tokens == ("tilt-wheel",) else tokens))

    def ime_input(self, text, *, commit=False):
        if not self.dry or not self.gnome:
            raise ValueError("synthetic composition requires the private GNOME display")
        value = json.dumps([ord(char) for char in text])
        js = "let {Clutter} = imports.gi; let im = global.stage.context.get_backend().get_input_method();"
        js += f" let text = String.fromCodePoint(...{value});"
        js += (' im.set_preedit_text(null, 0, 0, Clutter.PreeditResetMode.CLEAR); im.commit(text);'
               if commit else ' im.set_preedit_text(text, text.length, text.length, Clutter.PreeditResetMode.CLEAR);')
        self.gnome.eval(js + " true", operation="send synthetic preedit or commit")

    def pane_pointer(self):
        if self.gnome:
            x, y, w, h = self.gnome.window_buffer_rect(self.window)
        else:
            from lab import backend
            with backend(self.lab) as display:
                x, y = display.window_place(self.window)
                w, h = display.window_size(self.window)
        return f"move:{x + w * 2 // 3},{y + h // 2}"


def configure_virtual_monitors(display):
    if not display.dry or not display.gnome:
        raise ValueError("monitor configuration requires the private GNOME bus")
    # Call Mutter from another process; Shell.Eval would block its own reply.
    # Temporary configuration changes only this headless shell's outputs.
    script = r'''
const {Gio, GLib} = imports.gi;
const bus = Gio.DBus.session;
const destination = "org.gnome.Mutter.DisplayConfig";
const call = (method, args) => bus.call_sync(destination, "/org/gnome/Mutter/DisplayConfig",
    destination, method, args, null, Gio.DBusCallFlags.NONE, 5000, null);
const [serial, monitors] = call("GetCurrentState", null).deep_unpack();
if (monitors.length !== 2) throw new Error("expected two virtual outputs");
monitors.sort((a,b) => a[1][0][1] - b[1][0][1]);
let x = 0;
const outputs = monitors.map(([[connector], modes], i) => {
    const scale = i + 1;
    const [mode, width] = modes.find(m => m[5].includes(scale));
    const row = [x, 0, scale, 0, i === 0, [[connector, mode, {}]]];
    x += Math.floor(width / scale);
    return row;
});
call("ApplyMonitorsConfig", new GLib.Variant("(uua(iiduba(ssa{sv}))a{sv})", [serial, 1, outputs,
    {"layout-mode": new GLib.Variant("u", 1)}]));
print(JSON.stringify(outputs.map((m, i) => ({id:i, name:m[5][0][0], scale:m[2]}))));
'''
    env = display.gnome.env()
    return json.loads(command("gjs", "-c", script, env=env, timeout=15))
