"""AT-SPI reads and events on a lab-owned bus; never dump a tree or event payload."""

import ast
import os
import shutil
from pathlib import Path
import subprocess
from urllib.parse import unquote


def atspi_tool(name):
    # Fedora and Arch install the bus helpers in different directories.
    for directory in ("/usr/libexec", "/usr/lib"):
        path = Path(directory, name)
        if path.is_file():
            return str(path)
    raise FileNotFoundError(name)


def private_address(lab, address):
    # Refuse alternate transports/addresses rather than letting D-Bus try them.
    endpoint = address.split(",", 1)[0]
    if not endpoint.startswith("unix:path=") or ";" in address:
        raise ValueError("expected a private lab bus")
    path = Path(unquote(endpoint.removeprefix("unix:path=")))
    if not path.resolve().is_relative_to(lab.run.resolve()) or not path.is_socket():
        raise ValueError("expected a lab runtime socket")
    return address


def start_orca(lab, env, wait):
    """Start the lab's reader only after verifying both bus addresses."""
    for key in ("DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS"):
        private_address(lab, env[key])
    config = lab.dir / "speech-config"
    (config / "modules").mkdir(parents=True)
    shutil.copyfile("/etc/speech-dispatcher/modules/espeak-ng.conf", config / "modules/espeak-ng.conf")
    (config / "speechd.conf").write_text('AudioOutputMethod "alsa"\nAudioALSADevice "null"\n'
                                         'AddModule "espeak-ng" "sd_espeak-ng" "espeak-ng.conf"\n'
                                         'DefaultModule espeak-ng\n')
    socket = lab.run / "speech-dispatcher/speechd.sock"
    socket.parent.mkdir(parents=True, exist_ok=True)
    lab.spawn("speechd", ["speech-dispatcher", "--run-single", "--socket-path", str(socket),
                          "--config-dir", str(config)], env)
    wait("private speech socket", socket.is_socket)
    env.update(SPEECHD_ADDRESS=f"unix_socket:{socket}", LANG="en_US.UTF-8", LC_ALL="en_US.UTF-8")

    def voices_ready():
        result = subprocess.run(["spd-say", "-L"], env=env, capture_output=True, timeout=5)
        return result.returncode == 0 and b"English" in result.stdout

    wait("private speech voices", voices_ready)
    # Orca buffers its debug log. Finish each line before a probe checks the
    # speech from one key press or takes the offset for the next one.
    profile = lab.dir / "data/orca"
    profile.mkdir(parents=True, exist_ok=True)
    (profile / "orca-customizations.py").write_text(
        "from orca import debug\ndebug.debugFile.reconfigure(line_buffering=True)\n")
    debug = lab.dir / "logs/orca-debug"
    lab.spawn("orca", ["/usr/bin/orca", "--debug-file", str(debug)], env)
    wait("Orca speech output", lambda: debug.exists() and speech_since(debug))
    return debug


def speech_since(debug, offset=0):
    """Read only Orca's speech decisions, excluding tree queries and event details."""
    with debug.open("rb") as log:
        log.seek(offset)
        return [line.split(b" - SPEECH OUTPUT: ", 1)[1].decode(errors="replace")
                for line in log if b" - SPEECH OUTPUT: " in line and line.endswith(b"\n")]


class PrivateAtspi:
    def __init__(self, lab, display_env):
        self.lab = lab
        self.env = lab.env(**display_env, ATSPI_DBUS_IMPLEMENTATION="dbus-daemon")
        self.session = private_address(lab, lab.load()["dbus"])

    def call(self, bus, dest, path, method, *args):
        output = subprocess.run(
            ["/usr/bin/gdbus", "call", "--address", bus, "--dest", dest, "--object-path", path,
             "--method", method, *args], env=self.env, capture_output=True, text=True, timeout=5,
        )
        if output.returncode:
            raise RuntimeError("private accessibility bus call failed")
        return output.stdout.strip()

    def owner(self, bus, name):
        return self.call(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                         "org.freedesktop.DBus.NameHasOwner", name) == "(true,)"

    def start(self, wait):
        if not self.owner(self.session, "org.a11y.Bus"):
            self.lab.spawn("accessibility", [atspi_tool("at-spi-bus-launcher"), "--launch-immediately"], self.env)
        wait("private accessibility launcher", lambda: self.owner(self.session, "org.a11y.Bus"))

        def call(method, *args):
            return self.call(self.session, "org.a11y.Bus", "/org/a11y/bus", method, *args)

        address, = ast.literal_eval(call("org.a11y.Bus.GetAddress"))
        self.address = private_address(self.lab, address)
        if not self.owner(self.address, "org.a11y.atspi.Registry"):
            self.lab.spawn("registry", [atspi_tool("at-spi2-registryd")], self.env | {"AT_SPI_BUS_ADDRESS": self.address})
        wait("private accessibility registry", lambda: self.owner(self.address, "org.a11y.atspi.Registry"))
        call("org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>")
        if call("org.freedesktop.DBus.Properties.Get", "org.a11y.Status", "IsEnabled") != "(<true>,)":
            raise RuntimeError("accessibility was not enabled before launch")

    def start_reader(self):
        # Initialise libatspi only after replacing both bus addresses. Fail
        # earlier if either address isn't a live socket under this lab.
        self.old_env = {k: os.environ.get(k) for k in ("DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS")}
        os.environ.update(DBUS_SESSION_BUS_ADDRESS=self.session, AT_SPI_BUS_ADDRESS=self.address)
        import gi
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi, GLib
        Atspi.init()
        Atspi.set_timeout(2000, 2000)
        self.atspi = Atspi
        self.context = GLib.MainContext.default()

    def start_orca(self, wait):
        return start_orca(self.lab, self.env | {"AT_SPI_BUS_ADDRESS": self.address}, wait)

    def close(self):
        for role in ("orca", "speechd"):
            self.lab.stop(role)
        if hasattr(self, "atspi"):
            self.atspi.exit()
        for key, value in getattr(self, "old_env", {}).items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        for role in ("registry", "accessibility"):
            self.lab.stop(role)

    def dispatch(self):
        while self.context.pending():
            self.context.iteration(False)

    def app(self, pid):
        self.dispatch()
        desktop = self.atspi.get_desktop(0)
        return next((n for n in children(desktop) if n.get_process_id() == pid), None)


def children(node):
    for i in range(node.get_child_count()):
        child = node.get_child_at_index(i)
        if child is not None:
            yield child


def walk(node, in_panes=False):
    node.clear_cache()
    in_panes |= node.get_role_name() in ("panel", "grouping") and node.get_name() == "Panes"
    yield node, in_panes
    for child in children(node):
        yield from walk(child, in_panes)
