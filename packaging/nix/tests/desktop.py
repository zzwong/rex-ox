"""Qualify the locally built package in the disposable NixOS desktop guest."""

import csv
import io
import json
import re
import secrets
import shlex
import time
from pathlib import Path


app_id = "io.github.zzwong.RexOx"
desktop_id = f"{app_id}.desktop"
home = "/home/demo"
profile = f"{home}/.nix-profile"
work = "/run/rex-ox-test"
ssh_dir = "/run/nix-ssh"
socket = f"{work}/fixture/server.sock"
session = "nix-demo"
settings = f"{home}/.config/rex-gui/settings.json"
launcher_path = f"{profile}/share/applications/{desktop_id}"
portal = "org.freedesktop.portal.Desktop"
gtk_portal = "org.freedesktop.impl.portal.desktop.gtk"
units = []
desktop = {}
q = shlex.quote


def command(*args):
    return shlex.join(map(str, args))


def desktop_command(*args, **overrides):
    env = {**desktop, **overrides}
    return command("/run/current-system/sw/bin/env", "-i", *(f"{k}={v}" for k, v in env.items()), *args)


def user(*args, **overrides):
    return "runuser -u demo -- " + desktop_command("/bin/sh", "-c", 'cd "$HOME" && exec "$@"', "demo", *args,
                                                  **overrides)


def put(path, text, mode="600"):
    writer = user("/bin/sh", "-c", 'umask 077; cat > "$1" && chmod "$2" "$1"', "write-file", path, mode)
    machine.succeed(f"{writer} <<'REX_TEST_EOF'\n{text.rstrip()}\nREX_TEST_EOF")


def start_unit(role, *args, log=None, **env):
    unit = f"rex-ox-test-{role}.service"
    units.append(unit)
    shell = "exec " + desktop_command(*args, **env)
    if log:
        shell += f" > {q(log)} 2>&1"
    machine.succeed(command("systemd-run", f"--unit={unit}", "--uid=demo", "--expand-environment=no",
                            "--property=Type=exec", "--property=WorkingDirectory=/home/demo", "/bin/sh", "-c", shell))
    return unit


def eventually(label, probe, timeout=45):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := probe():
            return result
        time.sleep(0.4)
    raise AssertionError(f"Timed out waiting for {label}")


def rex_command(*args):
    return user(rex, "-S", f"unix://{socket}", "--autostart=false", "--timeout=5s", *args,
                REX_RUNTIME_DIR=f"{work}/fixture", XDG_CONFIG_HOME=f"{work}/fixture/config",
                XDG_STATE_HOME=f"{work}/fixture/state", XDG_DATA_HOME=f"{work}/fixture/data")


def start_relay(role):
    directory = f"{work}/{role}"
    listen = f"{directory}/server.sock"
    log = f"{directory}/wire.log"
    machine.succeed(user("mkdir", "-m700", directory))
    put(f"{directory}/control.json", "{}")
    start_unit(role, "python3", "-I", "-B", f"{source}/tools/lab/relay.py", listen, socket,
               f"{directory}/control.json", "--audit-resume", log=log)
    machine.wait_until_succeeds(command("test", "-S", listen), timeout=30)
    return listen, log


def window(title):
    def find():
        rows = machine.succeed(user("wmctrl", "-l")).splitlines()
        windows = [row.split(maxsplit=3)[0] for row in rows
                   if len(row.split(maxsplit=3)) == 4 and title.fullmatch(row.split(maxsplit=3)[3])]
        assert len(windows) <= 1, f"More than one window matched {title.pattern}"
        return windows[0] if windows else None

    return eventually(f"window {title.pattern}", find)


def xprop(wid, *properties):
    return machine.succeed(user("xprop", "-id", wid, *properties))


def matched(pattern, text):
    match = re.search(pattern, text)
    assert match is not None, f"Missing {pattern} in {text}"
    return match


def window_pid(wid):
    return int(matched(r"_NET_WM_PID\(CARDINAL\) = (\d+)", xprop(wid, "_NET_WM_PID"))[1])


def activate(wid):
    machine.succeed(user("xdotool", "windowactivate", "--sync", wid), timeout=15)


def key(*keys):
    machine.succeed(user("xdotool", "key", "--clearmodifiers", *keys))


def type_text(text):
    machine.succeed(user("xdotool", "type", "--clearmodifiers", "--delay", "15", "--", text))


def palette(wid, label):
    activate(wid)
    key("ctrl+shift+p")
    type_text(label)
    key("Return")


def close_window(wid, pid):
    machine.succeed(user("wmctrl", "-ic", wid))
    machine.wait_until_succeeds(f"test ! -d /proc/{pid}", timeout=30)


def app_window(wid, pid):
    props = xprop(wid, "WM_CLASS", "_NET_WM_PID")
    assert f'WM_CLASS(STRING) = "{app_id}", "{app_id}"' in props, props
    assert window_pid(wid) == pid
    assert machine.succeed(f"readlink /proc/{pid}/exe").strip() == f"{expected_out}/bin/.rex-gui-wrapped"


def launch_gui(label, endpoint, local_dir):
    overrides = {"REX_RUNTIME_DIR": local_dir}
    if endpoint:
        overrides["REX_SERVER"] = endpoint
    machine.succeed(user("gtk-launch", desktop_id, **overrides) + f" >{work}/{label}.log 2>&1", timeout=30)
    wid = window(re.compile(r"(?:.*[ —-] )?Rex Ox(?: [—-] .*)?"))
    pid = window_pid(wid)
    app_window(wid, pid)
    provenance = machine.succeed(f"tr '\\0' '\\n' </proc/{pid}/environ | grep '^GIO_LAUNCHED_DESKTOP_FILE='")
    assert machine.succeed(command("readlink", "-f", provenance.strip().split("=", 1)[1])).strip() == (
        f"{expected_out}/share/applications/{desktop_id}"
    )
    activate(wid)
    machine.succeed(user("wmctrl", "-ir", wid, "-b", "add,maximized_vert,maximized_horz"))
    return wid, pid


def launch_tui(label, endpoint):
    title = f"Qualification {label}"
    cmd = user("xfce4-terminal", "--disable-server", "--maximize", "--hide-menubar", "--hide-toolbar",
               "--hide-scrollbar", "--title", title, "--execute", f"{profile}/bin/rex-tui", "-S", endpoint,
               "attach", session, REX_RUNTIME_DIR=f"{work}/no-local")
    machine.succeed(f"{cmd} </dev/null >{q(work + '/' + label + '.log')} 2>&1 &")
    wid = window(re.compile(re.escape(title)))
    terminal_pid = window_pid(wid)
    elf = f"{expected_out}/bin/.rex-tui-wrapped"
    pid = machine.wait_until_succeeds(
        f"for pid in $(ps -o pid= --ppid {terminal_pid}); do "
        f'if [ "$(readlink /proc/$pid/exe)" = {q(elf)} ]; then '
        'case "$(readlink /proc/$pid/fd/0)" in /dev/pts/[0-9]*) echo "$pid"; exit 0;; esac; fi; done; exit 1',
        timeout=30,
    ).strip()
    assert pid.isdecimal(), pid
    return wid, terminal_pid


def capture():
    return machine.succeed(rex_command("capture", "-s", session, "--trim"))


def attached(client, session_id):
    rows = json.loads(machine.succeed(rex_command("api", "call", "client.list", "{}")))["clients"]
    return any(row["info"]["name"] == client and row["connection_state"] == "connected"
               and session_id in (row.get("session_ids") or []) for row in rows)


def prompt_check(wid, client, route, session_id, wire, prior_prompt: str):
    activate(wid)
    try:
        eventually(f"{client} attachment to {session} over {route}", lambda: attached(client, session_id))
    except AssertionError:
        print(machine.succeed(command("tail", "-n", "20", wire)))
        print(machine.get_screen_text_variants())
        raise
    machine.wait_for_text(r"\s+".join(re.escape(word) for word in prior_prompt.split()), timeout=35)
    before = capture()
    # Neither the exact output nor the new prompt occurs in the typed command.
    while True:
        a, b = (11111 + secrets.randbelow(30000) for _ in range(2))
        out = str(a + b)
        if set(out) <= set("23456789") and out not in before:
            break
    marker, prompt = f"RESULT {out}", f"PROMPT {out}"
    type_text(f'n=$(({a}+{b})); echo RESULT $n; PS1="PROMPT $n > "')
    key("Return")
    machine.wait_for_text(rf"RESULT\s+{out}\s+PROMPT\s+{out}", timeout=45)
    rows = capture().splitlines()
    assert any(x.strip() == marker and y.strip().startswith(prompt + " >") for x, y in zip(rows, rows[1:])), rows
    assert int(machine.succeed(user("xdotool", "getactivewindow")).strip()) == int(wid, 16)
    audit = machine.succeed(command("cat", wire))
    revisions = re.findall(r"\bcontrol down welcome r(\d+)\b", audit)
    assert revisions and set(revisions) == {"30"}, f"Expected r30 for {client} over {route}; got {revisions}"
    print(f"{client} over {route}: Rex Server 1.0.1 negotiated r30; {marker} and {prompt} visible and captured.")
    return prompt


def check_about(gui, pid):
    palette(gui, "About Rex Ox")
    about = window(re.compile("About Rex Ox"))
    app_window(about, pid)
    activate(about)
    machine.wait_for_text(r"(?i)Install method:\s*Nix\b", timeout=30)
    machine.wait_for_text(r"(?i)Upgrade through the Nix profile or system\s+configuration\s+that installed it", timeout=20)
    texts = [" ".join(text.split()) for text in machine.get_screen_text_variants()]
    assert not any(re.search(r"(?i)check for updates|install update", text) for text in texts), texts
    key("Escape")
    machine.wait_until_succeeds(user("sh", "-c", "! wmctrl -l | grep -q ' About Rex Ox$'"), timeout=15)
    print("About Rex Ox identified Nix ownership and directed upgrades to Nix.")


def check_uri(gui):
    handler = f"{work}/receive-uri"
    put(handler, f"#!/bin/sh\nset -eu\n[ \"$#\" -eq 1 ]\nprintf '%s\\n' \"$1\" > {work}/opened-uri", "700")
    data = f"{home}/.local/share"
    config = f"{home}/.config/xfce4"
    machine.succeed(user("mkdir", "-p", f"{data}/applications", f"{data}/xfce4/helpers", config))
    put(f"{data}/applications/rex-qualification-uri.desktop", f"""[Desktop Entry]
Type=Application
Name=Qualification URI receiver
Exec={handler} %u
NoDisplay=true
MimeType=x-scheme-handler/https;x-scheme-handler/http;""")
    put(f"{data}/xfce4/helpers/rex-qualification-uri.desktop", f"""[Desktop Entry]
Type=X-XFCE-Helper
Name=Qualification URI receiver
X-XFCE-Category=WebBrowser
X-XFCE-Commands={handler};
X-XFCE-CommandsWithParameter={handler} %s;""")
    put(f"{config}/helpers.rc", "WebBrowser=rex-qualification-uri")
    machine.succeed(user("gio", "mime", "x-scheme-handler/https", "rex-qualification-uri.desktop"))
    palette(gui, "Rex Help")
    machine.wait_until_succeeds(f"test -s {work}/opened-uri", timeout=30)
    assert machine.succeed(f"cat {work}/opened-uri").strip() == "https://www.superlogical.com/rex/docs"
    print("Rex Help reached the synthetic HTTPS handler. This check does not qualify OpenURI portal routing.")


def dbus_call(destination, path, method, *args):
    return machine.succeed(user("gdbus", "call", "--session", "--dest", destination, "--object-path", path,
                                "--method", method, *args)).strip()


def dbus_name(method, name):
    return dbus_call("org.freedesktop.DBus", "/org/freedesktop/DBus", f"org.freedesktop.DBus.{method}", name)


def bus_records(log, interface, member):
    for record in re.split(r"(?m)^(?=method call |signal )", log):
        header, _, body = record.partition("\n")
        if header.endswith(f"; interface={interface}; member={member}"):
            yield header, body


def bus_peers(header):
    fields = matched(r"sender=(\S+) -> destination=(\(null destination\)|\S+)", header)
    return fields[1], fields[2]


def bus_pid(name):
    return int(matched(r"^\(uint32 (\d+),\)$", dbus_name("GetConnectionUnixProcessID", name))[1])


def button_position(wid, label, min_x=0):
    # Locate the live label rather than assuming a window size or font metric.
    def button():
        frame = user("magick", "import", "-window", wid, "-resize", "200%", "png:-")
        ocr = user("tesseract", "stdin", "stdout", "--psm", "11", "tsv")
        rows = csv.DictReader(io.StringIO(machine.succeed(f"set -o pipefail; {frame} | {ocr}")), delimiter="\t")
        for row in rows:
            if row["text"] == label:
                x = (int(row["left"]) + int(row["width"]) // 2) // 2
                y = (int(row["top"]) + int(row["height"]) // 2) // 2
                if x >= min_x:
                    return x, y
        return None

    return eventually(f"the {label} button", button, timeout=30)


def import_button(settings_window):
    activate(settings_window)
    machine.succeed(user("xdotool", "mousemove", "--window", settings_window, "700", "500", "click", "--repeat", "14", "5"))
    # The heading and explanatory text also say Import, on the left.
    return button_position(settings_window, "Import", min_x=550)


def check_theme(gui, pid):
    theme = "Qualification Midnight"
    source_file = f"{work}/{theme}"
    imported = f"{home}/.config/rex-gui/themes/{theme}"
    put(source_file, "background = #101820\nforeground = #EAF0F5\n")
    object_path = "/org/freedesktop/portal/desktop"
    file_chooser = "org.freedesktop.portal.FileChooser"
    monitor = f"{work}/chooser.log"
    start_unit("monitor", "stdbuf", "-oL", "dbus-monitor", "--session", "type='method_call',member='OpenFile'",
               "type='signal',interface='org.freedesktop.portal.Request',member='Response'",
               f"type='method_call',member='Get',arg0='{file_chooser}'", log=monitor)

    def file_chooser_version():
        result = dbus_call(portal, object_path, "org.freedesktop.DBus.Properties.Get", file_chooser, "version")
        status, _ = machine.execute(f"grep -Fq {q(file_chooser)} {monitor}")
        return result if status == 0 else None

    api = eventually("the real portal and bus monitor", file_chooser_version, timeout=30)
    assert re.fullmatch(r"\(<uint32 [1-9][0-9]*>,\)", api), api
    portal_owner = matched(r"^\('(:[\d.]+)',\)$", dbus_name("GetNameOwner", portal))[1]

    # The palette command opens the path sheet. Only the Themes button calls FileChooser.
    palette(gui, "Import Theme File")
    sw = window(re.compile("Settings"))
    app_window(sw, pid)
    activate(sw)
    machine.wait_for_text(r"(?i)Import Theme File", timeout=25)
    key("Escape")
    machine.succeed(user("wmctrl", "-ir", sw, "-b", "add,maximized_vert,maximized_horz"))
    before = machine.succeed(command("cat", settings))
    machine.succeed(command("test", "!", "-e", imported))
    x, y = import_button(sw)

    def choose(pick):
        offset = len(machine.succeed(command("cat", monitor)))
        activate(sw)
        machine.succeed(user("xdotool", "mousemove", "--window", sw, x, y, "click", "1"))
        chooser = window(re.compile("Import Theme File"))
        gtk_owner = matched(r"^\('(:[\d.]+)',\)$", dbus_name("GetNameOwner", gtk_portal))[1]
        gtk_pid = bus_pid(gtk_owner)
        assert window_pid(chooser) == gtk_pid, "The chooser is not a window from the GTK portal backend"
        backend = machine.succeed(f"readlink /proc/{gtk_pid}/exe").strip()
        assert re.fullmatch(r"/nix/store/[^/]+-xdg-desktop-portal-gtk-[^/]+/libexec/\.?xdg-desktop-portal-gtk(?:-wrapped)?", backend), backend
        traffic = machine.succeed(command("cat", monitor))[offset:]
        (header, body), = bus_records(traffic, file_chooser, "OpenFile")
        caller, target = bus_peers(header)
        assert target in (portal, portal_owner) and 'string "Import Theme File"' in body, traffic
        assert bus_pid(caller) == pid, "The portal request did not come from the mapped Rex Ox process"
        token = matched(r'"handle_token"\s+variant\s+string "(\w+)"', body)[1]
        request = f"{object_path}/request/{caller[1:].replace('.', '_')}/{token}"
        (header, body), = bus_records(traffic, "org.freedesktop.impl.portal.FileChooser", "OpenFile")
        sender, target = bus_peers(header)
        assert sender == portal_owner and target in (gtk_portal, gtk_owner), traffic
        assert f'object path "{request}"' in body, traffic
        activate(chooser)
        if pick:
            key("ctrl+l", "ctrl+a")
            type_text(source_file)
            machine.wait_for_text(r"\s+".join(map(re.escape, theme.split())), timeout=30)
            key("Return")
        else:
            # GTK distinguishes its Cancel button from deleting the window.
            key("alt+c")

        def response():
            tail = machine.succeed(command("cat", monitor))[offset:]
            for header, body in bus_records(tail, "org.freedesktop.portal.Request", "Response"):
                if f" path={request};" not in header or not body.rstrip().endswith("]"):
                    continue
                sender, target = bus_peers(header)
                assert sender == portal_owner and target in (caller, "(null destination)"), header
                return body
            return None

        try:
            reply = eventually("the portal response for this request", response, timeout=30)
        except AssertionError:
            print(machine.get_screen_text_variants())
            raise
        assert matched(r"^\s*uint32 (\d+)\b", reply)[1] == ("0" if pick else "1"), reply
        if pick:
            assert f'"{Path(source_file).as_uri()}"' in reply, reply
        machine.wait_until_succeeds(user("sh", "-c", "! wmctrl -l | grep -q ' Import Theme File$'"), timeout=15)
        print(f"FileChooser {api} via {backend}: {'selected the synthetic theme' if pick else 'cancelled'}.")

    choose(False)
    machine.succeed(command("test", "!", "-e", imported))
    assert machine.succeed(command("cat", settings)) == before, "Cancelling the chooser changed Rex Ox settings"
    choose(True)
    machine.wait_until_succeeds(command("cmp", source_file, imported), timeout=25)
    machine.wait_until_succeeds(command("jq", "-e", "--arg", "theme", theme, ".theme_dark == $theme", settings), timeout=25)
    machine.succeed(user("wmctrl", "-ic", sw))


def build_package():
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("nix-daemon.socket")
    machine.succeed("test \"$(uname -m)\" = x86_64 && test \"$(. /etc/os-release; echo \"$ID\")\" = nixos")
    assert machine.succeed("systemd-detect-virt").strip() in ("kvm", "qemu")
    machine.succeed("test \"$(findmnt -n -o FSTYPE /nix/.ro-store)\" = erofs")
    print(machine.succeed("nixos-version && nix --version && uname -m && systemd-detect-virt && "
                          "findmnt /nix/.ro-store && findmnt -T /nix/store"))
    machine.succeed("ip -j link show up | jq -e 'map(.ifname) == [\"lo\"]'")
    machine.fail("ip route get 192.0.2.1")
    machine.fail("ip -6 route get 2001:db8::1")
    machine.succeed("nix --extra-experimental-features nix-command config show --json | "
                    "jq -e '.sandbox.value == true and .[\"sandbox-fallback\"].value == false and "
                    ".substituters.value == [] and .builders.value == \"\"'")
    machine.succeed(f"test ! -e {q(expected_out)} && test ! -L {q(expected_out)}")
    machine.fail(command("nix-store", "--check-validity", expected_out))
    machine.succeed(command("install", "-d", "-m755", work, f"{work}/build"))
    checker = command("env", f"TMPDIR={work}/build", "NIX_CONFIG=store = daemon", "bash",
                      f"{source}/scripts/test-nix-package.sh", nixpkgs,
                      f"{inputs}/release-pins.json", f"{inputs}/{archive_name}", f"{inputs}/manifest.json",
                      f"{inputs}/manifest.json.sig", f"{inputs}/allowed-signers")
    report = machine.succeed(checker, timeout=420)
    assert f"Output {expected_out}\n" in report, report
    assert re.search(r"^NAR hash \S+$", report, re.M), report
    closure = machine.succeed(f"set -o pipefail; nix-store --query --requisites {q(expected_out)} | LC_ALL=C sort | sha256sum").split()[0]
    print(f"Rehearsal {rehearsal_id}:\n{report}\nRuntime closure path list SHA-256: {closure}")


def setup_desktop():
    machine.wait_for_unit("display-manager.service")
    # Nix wraps xfce4-session, so the kernel's short process name is truncated.
    xfce = machine.wait_until_succeeds(r"pgrep -u demo -f '(^|/)\.?xfce4-session(-wrapped)?( |$)'", timeout=60).strip()
    assert xfce.isdecimal(), xfce
    login_env = dict(row.split("=", 1) for row in machine.succeed(f"tr '\\0' '\\n' </proc/{xfce}/environ").splitlines() if "=" in row)
    assert login_env["DISPLAY"] == ":0" and login_env["XDG_SESSION_TYPE"] == "x11", "Expected an Xfce X11 login on :0"
    assert login_env["HOME"] == home and "SSH_AUTH_SOCK" not in login_env
    desktop.update({k: v for k, v in login_env.items() if k in {
        "DISPLAY", "XAUTHORITY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "XDG_SESSION_TYPE",
        "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "XDG_CONFIG_DIRS", "XDG_DATA_DIRS", "PATH",
        "LIBGL_ALWAYS_SOFTWARE", "VK_DRIVER_FILES", "VK_ICD_FILENAMES", "LP_NUM_THREADS",
    }})
    desktop.update(HOME=home, USER="demo", LOGNAME="demo", LANG="C.UTF-8", REX_GUI_MOTION="off")
    desktop.setdefault("DBUS_SESSION_BUS_ADDRESS", "unix:path=" + desktop["XDG_RUNTIME_DIR"] + "/bus")
    assert desktop["DBUS_SESSION_BUS_ADDRESS"] == "unix:path=" + desktop["XDG_RUNTIME_DIR"] + "/bus"
    assert f"{profile}/bin" in desktop["PATH"].split(":"), "Xfce login PATH omitted the user Nix profile"
    assert f"{profile}/share" in desktop["XDG_DATA_DIRS"].split(":"), "Xfce login data dirs omitted the user Nix profile"
    machine.wait_until_succeeds(user("wmctrl", "-m"), timeout=45)
    assert "Xfwm4" in machine.succeed(user("wmctrl", "-m"))
    machine.succeed(command("test", "!", "-e", f"{home}/.config/rex-gui"))
    assert not machine.succeed(user("nix-env", "--profile", profile, "--query")).strip(), "Expected an empty Nix profile"
    machine.succeed(user("nix-env", "--profile", profile, "--install", expected_out, "--option", "substitute", "false",
                         "--option", "builders", ""), timeout=60)
    machine.succeed(user("desktop-file-validate", launcher_path))
    for field in ("Name=Rex Ox", "Exec=rex-gui", f"Icon={app_id}", f"StartupWMClass={app_id}"):
        machine.succeed(command("grep", "-Fx", field, launcher_path))
    assets = [f"applications/{desktop_id}"] + [f"icons/hicolor/{n}x{n}/apps/{app_id}.png" for n in (16, 24, 32, 48, 64, 128, 256, 512)]
    for asset in assets:
        lookup = 'for dir in ${XDG_DATA_DIRS//:/ }; do if test -s "$dir/$1"; then readlink -f "$dir/$1"; exit; fi; done; exit 1'
        assert machine.succeed(user("bash", "-c", lookup, "find-asset", asset)).strip() == f"{expected_out}/share/{asset}"
    for client in ("rex-gui", "rex-tui"):
        assert machine.succeed(user("sh", "-c", f"command -v {client}")).strip() == f"{profile}/bin/{client}"
        line = machine.succeed(user(f"{profile}/bin/{client}", "--version")).strip()
        match = re.fullmatch(rf"{client} {re.escape(version)} \(([a-f0-9]{{7,40}})\)", line)
        assert match and commit.startswith(match[1]), line
        print(line)
    machine.succeed(user("mkdir", "-p", f"{home}/.config/rex-gui"))
    put(settings, json.dumps({"onboarded": True, "font_size": 20}))


def start_sshd():
    machine.succeed("systemctl start sshd.service")
    listeners = machine.wait_until_succeeds("ss -H -ltn 'sport = :2222' | grep .", timeout=15).splitlines()
    assert len(listeners) == 1 and listeners[0].split()[3] == "127.0.0.1:2222", listeners


def setup_ssh():
    machine.fail("systemctl is-active --quiet sshd.service")
    machine.succeed(command("install", "-d", "-m700", ssh_dir))
    for name in ("config", "known_hosts", "authorized_keys", "qualification"):
        machine.succeed(command("test", "!", "-e", f"{home}/.ssh/{name}"))
    machine.succeed(user("install", "-d", "-m700", f"{home}/.ssh"))
    machine.succeed(user("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", f"{home}/.ssh/qualification"))
    machine.succeed(user("install", "-m600", f"{home}/.ssh/qualification.pub", f"{home}/.ssh/authorized_keys"))
    machine.succeed(command("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", f"{ssh_dir}/host"))
    # Pin the generated key without copying even its public bytes into the driver log.
    known_hosts = user("sh", "-c", 'umask 077; cat > "$HOME/.ssh/known_hosts"')
    machine.succeed(f"{{ printf '%s ' '[127.0.0.1]:2222'; cut -d ' ' -f 1,2 {ssh_dir}/host.pub; }} | {known_hosts}")
    put(f"{home}/.ssh/config", f"""Host 127.0.0.1
    IdentityFile {home}/.ssh/qualification
    IdentitiesOnly yes
    IdentityAgent none
    UserKnownHostsFile {home}/.ssh/known_hosts
    GlobalKnownHostsFile /dev/null
    StrictHostKeyChecking yes
    UpdateHostKeys no
    ControlMaster no
    ControlPath none
    ForwardAgent no""")
    start_sshd()


def rejection_checks(ssh_endpoint, ssh_wire, local_endpoint):
    # Keep the original known_hosts, but replace the actual server key.
    machine.succeed(f"systemctl stop sshd.service && mv {ssh_dir}/host {ssh_dir}/original && "
                    f"mv {ssh_dir}/host.pub {ssh_dir}/original.pub")
    machine.succeed(command("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", f"{ssh_dir}/host"))
    start_sshd()
    before = machine.succeed(command("cat", ssh_wire))
    wrong_key = user("timeout", "20", f"{profile}/bin/rex-tui", "-S", ssh_endpoint, "ls") + " 2>&1"
    status, output = machine.execute(wrong_key, timeout=25)
    assert status == 1 and "host key has changed" in output.lower(), f"Expected changed key refusal, got {status}: {output}"
    wrong_window, wrong_pid = launch_gui("changed-key", ssh_endpoint, f"{work}/no-local")
    machine.wait_for_text(r"(?i)SSH host key\s+has changed", timeout=30)
    close_window(wrong_window, wrong_pid)
    assert machine.succeed(command("cat", ssh_wire)) == before, "The changed SSH key reached the fixture"
    print("Both clients rejected a changed SSH host key.")

    machine.succeed(f"systemctl stop sshd.service rex-ox-test-fixture.service && "
                    f"mv -f {ssh_dir}/original {ssh_dir}/host && mv -f {ssh_dir}/original.pub {ssh_dir}/host.pub")
    units.remove("rex-ox-test-fixture.service")
    start_sshd()
    machine.wait_until_succeeds(f"test ! -S {socket} || ! ss -H -lx | grep -Fq {socket}", timeout=15)
    for route, endpoint in (("unix", local_endpoint), ("ssh", ssh_endpoint)):
        offline = user("timeout", "20", f"{profile}/bin/rex-tui", "-S", endpoint, "ls") + " 2>&1"
        status, output = machine.execute(offline, timeout=25)
        assert status == 1 and "Error:" in output, f"Expected stopped fixture refusal, got {status}: {output}"
        wid, pid = launch_gui(f"stopped-{route}", endpoint, f"{work}/no-local")
        machine.wait_for_text(r"(?i)Could not establish a connection|SSH could not open a connection", timeout=30)
        close_window(wid, pid)
        print(f"Both clients rejected the stopped fixture over {route}.")


def qualify():
    build_package()
    setup_desktop()
    machine.succeed(f"chown demo {work}; chmod 700 {work}")
    desktop["TMPDIR"] = work
    machine.succeed(user("mkdir", "-m700", f"{work}/fixture", f"{work}/no-local"))
    put(f"{work}/fixture/init.lua", "-- Private qualification fixture.")
    start_unit("fixture", rex, "server", "run", "--listen", f"unix://{socket}", "--state-dir", f"{work}/fixture/state",
               "--restore=false", "--config", f"{work}/fixture/init.lua", log=f"{work}/fixture/server.log",
               REX_RUNTIME_DIR=f"{work}/fixture", XDG_CONFIG_HOME=f"{work}/fixture/config",
               XDG_STATE_HOME=f"{work}/fixture/state", XDG_DATA_HOME=f"{work}/fixture/data")
    try:
        machine.wait_for_unit("rex-ox-test-fixture.service", timeout=15)
        machine.wait_until_succeeds(command("test", "-S", socket), timeout=15)
    except Exception:
        _, report = machine.execute(command("tail", "-n", "20", f"{work}/fixture/server.log") + " 2>&1")
        print(report)
        raise
    server_version = json.loads(machine.succeed(rex_command("api", "call", "server.version", "{}")))
    assert server_version["rex_version"] == "1.0.1", server_version
    prompt = "NIX DEMO"
    response = machine.succeed(rex_command("new", "--json", session, "-c", home, "--", "env", f"PS1={prompt} > ",
                                           "ENV=/dev/null", "/bin/sh", "-i"))
    session_id = json.loads(response)["session_id"]
    assert session_id, response
    setup_ssh()

    gui_local, wire = start_relay("gui-local")
    gui, pid = launch_gui("gui-local", None, str(Path(gui_local).parent))
    prompt = prompt_check(gui, "rex-gui", "Unix", session_id, wire, prompt)
    driver = machine.succeed(f"grep -o '/nix/store/[^ ]*/libvulkan_lvp.so' /proc/{pid}/maps | sort -u").strip()
    assert driver, "The X11 GUI did not map Mesa lavapipe"
    print(f"Xfce/X11 live window used {driver}.")
    check_about(gui, pid)
    check_uri(gui)
    close_window(gui, pid)

    tui_local, wire = start_relay("tui-local")
    tui, pid = launch_tui("tui-local", f"unix://{tui_local}")
    prompt = prompt_check(tui, "rex-tui", "Unix", session_id, wire, prompt)
    close_window(tui, pid)

    gui_remote, gui_wire = start_relay("gui-ssh")
    gui_ssh = f"ssh://demo@127.0.0.1:2222{gui_remote}"
    gui, pid = launch_gui("gui-ssh", gui_ssh, f"{work}/no-local")
    prompt = prompt_check(gui, "rex-gui", "SSH", session_id, gui_wire, prompt)
    close_window(gui, pid)

    tui_remote, tui_wire = start_relay("tui-ssh")
    tui_ssh = f"ssh://demo@127.0.0.1:2222{tui_remote}"
    tui, pid = launch_tui("tui-ssh", tui_ssh)
    prompt_check(tui, "rex-tui", "SSH", session_id, tui_wire, prompt)
    close_window(tui, pid)

    gui, pid = launch_gui("gui-portal", f"unix://{gui_local}", f"{work}/no-local")
    check_theme(gui, pid)
    close_window(gui, pid)
    rejection_checks(gui_ssh, gui_wire, f"unix://{tui_local}")
    print("Portal qualification covers GTK FileChooser on X11. Other portal interfaces were not qualified.")


try:
    qualify()
finally:
    if units:
        try:
            machine.succeed(command("systemctl", "stop", "sshd.service", *reversed(units)))
        finally:
            machine.succeed(command("rm", "-rf", "--", ssh_dir, f"{home}/.ssh", work))
