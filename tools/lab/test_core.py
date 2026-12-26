"""Lab environment, state and process registration without a display or server."""

import argparse
import fcntl
import os
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

from core import Lab, stop_helper_group
from gnome import Gnome
from lab import display_env, down, free_display, lab_vulkan_driver, main, net_plugin, revision_pair, x11_start


class LabTests(unittest.TestCase):
    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-state-test-", dir="/var/tmp"))
        self.enterContext(patch.dict(os.environ, {"TMPDIR": scratch}))
        self.lab = Lab("motion")
        self.lab.make()

    def test_server_restore_is_opt_in_and_reuses_the_lab_state_directory(self):
        for options, flag in (([], "--restore=false"), (["--restore"], "--restore=true")):
            with (self.subTest(options=options),
                  patch.object(sys, "argv", ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable,
                                             *options]),
                  patch.object(Lab, "spawn") as spawn, patch("lab.wait_for"), patch("builtins.print")):
                main()
            role, argv, _ = spawn.call_args.args
            self.assertEqual(role, "server")
            self.assertEqual(argv[0], os.path.realpath(sys.executable))
            self.assertIn(flag, argv)
            self.assertEqual(argv[argv.index("--state-dir") + 1], str(self.lab.dir / "server-state"))

    def test_network_plugins_install_in_the_lab_and_the_server_runs_without_a_network(self):
        plugin = self.lab.dir / "plugin-fixture"
        plugin.write_text("#!/bin/sh\n")
        command = ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable, "--extra-listen",
                   "lab://alpha", "--net-plugin", f"lab={plugin}", "--net-plugin", f"beta={plugin}"]
        with (patch.object(sys, "argv", command), patch("lab.shutil.which", return_value="/usr/bin/bwrap"),
              patch.object(Lab, "spawn") as spawn, patch("lab.wait_for"), patch("builtins.print")):
            main()
        _, argv, _ = spawn.call_args.args
        self.assertEqual(argv[:4], ["bwrap", "--unshare-user", "--unshare-net", "--unshare-ipc"])
        rex = argv.index("--") + 1
        self.assertEqual(argv[rex], os.path.realpath(sys.executable))
        self.assertEqual(argv[-2:], ["--extra-listen", "lab://alpha"])
        self.assertEqual([argv[i + 1] for i, arg in enumerate(argv[:rex]) if arg == "--bind"], [str(self.lab.dir)])
        for name in ("lab", "beta"):
            installed = self.lab.dir / "config" / "rex" / "net" / f"rex-net-{name}"
            self.assertEqual(installed.read_text(), "#!/bin/sh\n")
            self.assertTrue(os.access(installed, os.X_OK))

    def test_network_plugins_clear_helpers_before_a_start_without_them(self):
        plugin = self.lab.dir / "plugin-fixture"
        plugin.write_text("#!/bin/sh\n")
        directory = self.lab.dir / "config" / "rex" / "net"
        start = ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable]
        with (patch.object(sys, "argv", [*start, "--extra-listen", "lab://alpha", "--net-plugin", f"lab={plugin}"]),
              patch("lab.shutil.which", return_value="/usr/bin/bwrap"),
              patch.object(Lab, "spawn"), patch("lab.wait_for"), patch("builtins.print")):
            main()
        self.assertTrue((directory / "rex-net-lab").is_file())
        with (patch.object(sys, "argv", start), patch.object(Lab, "spawn"), patch("lab.wait_for"),
              patch("builtins.print")):
            main()
        self.assertFalse(directory.exists())

    def test_network_plugins_refuse_to_start_without_bwrap_or_with_a_bad_name(self):
        policy = self.lab.dir / "policy-fixture.jsonc"
        policy.write_text("{}\n")
        start = ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable]
        for options in (["--extra-listen", "lab://a"], ["--device-policy", str(policy)]):
            with (self.subTest(options=options), patch.object(sys, "argv", [*start, *options]),
                  patch("lab.shutil.which", return_value=None), patch.object(Lab, "spawn") as spawn,
                  self.assertRaisesRegex(SystemExit, "need bwrap")):
                main()
            spawn.assert_not_called()
        self.assertEqual(net_plugin("lab-2=/fixture"), ("lab-2", "/fixture"))
        for value in ("Lab=/fixture", "-lab=/fixture", "lab-=/fixture", "lab_2=/fixture", "lab", "lab="):
            with self.subTest(value=value), self.assertRaises(argparse.ArgumentTypeError):
                net_plugin(value)

    def test_a_device_policy_is_root_owned_etc_rex_inside_the_sandbox(self):
        policy = self.lab.dir / "policy-fixture.jsonc"
        policy.write_text('{"version": 1, "managed_by": "Lab Alpha"}\n')
        command = ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable, "--device-policy", str(policy)]
        with (patch.object(sys, "argv", command), patch("lab.shutil.which", return_value="/usr/bin/bwrap"),
              patch("lab.require_overlay_sandbox") as preflight, patch.object(Lab, "spawn") as spawn,
              patch("lab.wait_for"), patch("builtins.print")):
            main()
        _, argv, _ = spawn.call_args.args
        preflight.assert_called_once_with(argv[:argv.index("--") + 1])
        rex = argv.index("--") + 1
        self.assertEqual(argv[:6], ["bwrap", "--unshare-user", "--uid", "0", "--gid", "0"])
        self.assertIn("--unshare-net", argv[:rex])
        self.assertNotIn("--allow-anonymous", argv[rex:])
        directory = self.lab.dir / "device-policy"
        bound = argv.index("/etc/rex")
        self.assertEqual(argv[bound - 2:bound], ["--ro-bind", str(directory)])
        self.assertEqual(argv[argv.index("--tmp-overlay") + 1], "/etc")
        self.assertEqual((directory / "device-policy.jsonc").read_text(), policy.read_text())

    def test_a_start_without_a_device_policy_clears_the_last_one(self):
        policy = self.lab.dir / "policy-fixture.jsonc"
        policy.write_text("{}\n")
        start = ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable]
        with (patch.object(sys, "argv", [*start, "--device-policy", str(policy)]),
              patch("lab.shutil.which", return_value="/usr/bin/bwrap"), patch("lab.require_overlay_sandbox"),
              patch.object(Lab, "spawn"), patch("lab.wait_for"), patch("builtins.print")):
            main()
        self.assertTrue((self.lab.dir / "device-policy").is_dir())
        with (patch.object(sys, "argv", start), patch.object(Lab, "spawn") as spawn, patch("lab.wait_for"),
              patch("builtins.print")):
            main()
        self.assertFalse((self.lab.dir / "device-policy").exists())
        self.assertEqual(spawn.call_args.args[1][0], os.path.realpath(sys.executable))

    def test_a_device_policy_sandbox_bwrap_cannot_build_fails_before_the_server_starts(self):
        policy = self.lab.dir / "policy-fixture.jsonc"
        policy.write_text("{}\n")
        command = ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable, "--device-policy", str(policy)]
        refused = subprocess.CompletedProcess([], 1, "", "bwrap: Unknown option --overlay-src\n")
        with (patch.object(sys, "argv", command), patch("lab.shutil.which", return_value="/usr/bin/bwrap"),
              patch("lab.subprocess.run", return_value=refused) as run, patch.object(Lab, "spawn") as spawn,
              self.assertRaisesRegex(SystemExit, "bwrap 0.10 or newer.*Unknown option --overlay-src")):
            main()
        spawn.assert_not_called()
        argv = run.call_args.args[0]
        self.assertEqual(argv[0], "bwrap")
        self.assertEqual(argv[argv.index("--"):], ["--", "true"])

    def test_anonymous_callers_need_a_listener_inside_the_sandbox(self):
        start = ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable, "--allow-anonymous"]
        unix = f"unix://{self.lab.dir}/anonymous.sock"
        for options in ([], ["--extra-listen", unix], ["--extra-listen", "lab://alpha"],
                        ["--extra-listen", "http://127.0.0.1:0", "--extra-listen", unix]):
            with (self.subTest(options=options), patch.object(sys, "argv", [*start, *options]),
                  patch("lab.shutil.which", return_value="/usr/bin/bwrap"), patch.object(Lab, "spawn") as spawn,
                  self.assertRaisesRegex(SystemExit, "needs --extra-listen with only TCP endpoints")):
                main()
            spawn.assert_not_called()
        with (patch.object(sys, "argv", [*start, "--extra-listen", "http://127.0.0.1:0"]),
              patch("lab.shutil.which", return_value="/usr/bin/bwrap"), patch.object(Lab, "spawn") as spawn,
              patch("lab.wait_for"), patch("builtins.print")):
            main()
        argv = spawn.call_args.args[1]
        self.assertEqual(argv[:2], ["bwrap", "--unshare-user"])
        self.assertEqual(argv[-3:], ["--extra-listen", "http://127.0.0.1:0", "--allow-anonymous"])

    def test_a_reserved_name_refuses_commands_before_the_lab_directory_exists(self):
        reserved = Lab("reserved")
        commands = (
            ["server", "start", "--rex", sys.executable], ["server", "stop"], ["down"],
            ["x11", "start"], ["x11", "stop"], ["gnome", "start"], ["gnome", "stop"],
            ["gnome", "extension", "enable", "fixture"],
            ["gui", "start", "--bin", sys.executable], ["gui", "stop"],
            ["relay", "start"], ["relay", "stop"], ["relay", "clear"],
            ["record", "scene", "--seconds", "1"], ["tui", "--bin", sys.executable],
            ["session", "example"], ["rex", "session", "list"], ["input", "click"], ["activate", "1"],
            ["shot"], ["windows"], ["check"],
        )
        with reserved.try_lock_name() as locked, patch("core.subprocess.Popen") as spawn:
            self.assertTrue(locked)
            for command in commands:
                with (self.subTest(command=command), patch.object(sys, "argv", ["lab.py", reserved.name, *command]),
                      self.assertRaisesRegex(SystemExit, "lab reserved is reserved")):
                    main()
            spawn.assert_not_called()
            self.assertFalse(reserved.dir.exists())

    def test_starting_an_already_running_server_leaves_its_socket_alone(self):
        self.lab.sock.touch()
        self.lab.save({"procs": {"server": {"pid": 123}}})
        with (patch.object(sys, "argv", ["lab.py", self.lab.name, "server", "start", "--rex", sys.executable]),
              patch("core.alive", return_value=True), patch.object(Lab, "spawn") as spawn,
              self.assertRaisesRegex(SystemExit, "server is already running")):
            main()
        spawn.assert_not_called()
        self.assertTrue(self.lab.sock.exists())

    def test_api_revision_cap_is_passed_only_when_requested(self):
        self.lab.sock.touch()
        for command in (["gui", "start"], ["tui"]):
            for options in ([], *(["--api-revision", cap] for cap in ("20", "28", "29", "30", "31", "39", "41", "47", "52", "55", "57", "65", "67", "68", "69", "70", "71", "72", "73", "74", "75"))):
                with (self.subTest(command=command, options=options),
                      patch.dict(os.environ, {"REX_OX_API_REVISION": "21"}),
                      patch.object(sys, "argv", ["lab.py", self.lab.name, *command, "--bin", sys.executable, *options]),
                      patch("lab.backend"), patch("lab.display_env", return_value={}), patch("lab.warn_default"),
                      patch.object(Lab, "spawn") as spawn, patch("lab.time.sleep"), patch("tui.drive") as drive,
                      patch("builtins.print")):
                    main()
                env = spawn.call_args.args[2] if command[0] == "gui" else drive.call_args.args[1]
                if options:
                    self.assertEqual(env["REX_OX_API_REVISION"], options[1])
                else:
                    self.assertNotIn("REX_OX_API_REVISION", env)

    def test_revision_pair_accepts_only_the_qualified_range(self):
        for revision in (28, 29, 30, 31, 32, 33, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, *range(56, 76)):
            self.assertEqual(revision_pair(f"{revision},20"), (revision, 20))
            self.assertEqual(revision_pair(f"27,{revision}"), (27, revision))
        for pair in ("19,20", "75,76", "76,75", "41", "41,41,41", "invalid,41"):
            with self.subTest(pair=pair), self.assertRaises(argparse.ArgumentTypeError):
                revision_pair(pair)

    def test_vulkan_manifest_selection_uses_the_installed_host_driver(self):
        drivers = self.lab.dir / "drivers"
        drivers.mkdir()
        (drivers / "lvp_icd.unrelated.json").touch()
        self.assertIsNone(lab_vulkan_driver(drivers))
        generic = drivers / "lvp_icd.json"
        generic.touch()
        self.assertEqual(lab_vulkan_driver(drivers), generic)
        native = drivers / f"lvp_icd.{os.uname().machine}.json"
        native.touch()
        self.assertEqual(lab_vulkan_driver(drivers), native)

    def test_gui_ignores_caller_vulkan_overrides(self):
        self.lab.sock.touch()
        env = dict.fromkeys(("VK_ICD_FILENAMES", "VK_DRIVER_FILES", "VK_ADD_DRIVER_FILES"), "caller.json")
        for driver in (None, self.lab.dir / "lvp_icd.json"):
            with (self.subTest(driver=driver), patch.dict(os.environ, env),
                  patch.object(sys, "argv", ["lab.py", self.lab.name, "gui", "start", "--bin", sys.executable]),
                  patch("lab.lab_vulkan_driver", return_value=driver), patch("lab.backend"),
                  patch("lab.display_env", return_value={}), patch("lab.warn_default"), patch("lab.time.sleep"),
                  patch.object(Lab, "spawn") as spawn, patch("builtins.print")):
                main()
            actual = spawn.call_args.args[2]
            self.assertNotIn("VK_DRIVER_FILES", actual)
            self.assertNotIn("VK_ADD_DRIVER_FILES", actual)
            self.assertEqual(actual.get("VK_ICD_FILENAMES"), str(driver) if driver else None)

    def test_api_revision_below_the_floor_is_refused(self):
        with (patch.object(sys, "argv", ["lab.py", self.lab.name, "gui", "start", "--bin", sys.executable,
                                         "--api-revision", "19"]),
              patch("sys.stderr"), self.assertRaises(SystemExit)):
            main()

    def test_headless_processes_do_not_inherit_the_callers_session(self):
        caller_vars = (
            "DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "XAUTHORITY", "SESSION_MANAGER",
            "DBUS_SESSION_BUS_ADDRESS", "DBUS_STARTER_ADDRESS", "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP",
            "DESKTOP_SESSION", "DESKTOP_STARTUP_ID", "XDG_SESSION_ID", "XDG_SESSION_DESKTOP",
            "XDG_SEAT", "XDG_ACTIVATION_TOKEN", "XDG_CONFIG_DIRS", "XDG_DATA_DIRS", "GNOME_SETUP_DISPLAY",
            "GDMSESSION", "KDE_FULL_SESSION", "SWAYSOCK", "SSH_AUTH_SOCK", "SSH_AGENT_PID", "SSH_ASKPASS",
            "GPG_AGENT_INFO", "GPG_TTY", "GNUPGHOME", "GNOME_KEYRING_CONTROL", "KEYRING_CONTROL",
            "GTK_USE_PORTAL", "GIO_USE_PORTALS", "XDG_DESKTOP_PORTAL_DIR", "LIBPORTAL_DEBUG",
            "GSETTINGS_BACKEND", "DCONF_PROFILE", "BASH_ENV", "ZDOTDIR", "REX_HOME", "REX_CONFIG", "REX_SOCKET",
            "REX_SSH_COMMAND", "OSC7577_TOKEN",
        )
        with patch.dict(os.environ, {**dict.fromkeys(caller_vars, "caller"), "PATH": "/test/bin", "LANG": "C"}):
            env = self.lab.env()
        self.assertEqual(set(caller_vars) & env.keys(), set())
        self.assertEqual(env["PATH"], "/test/bin")
        self.assertEqual(env["LANG"], "C")
        self.assertEqual(env["HOME"], str(self.lab.home))
        self.assertEqual(env["XDG_RUNTIME_DIR"], str(self.lab.run))
        self.assertEqual(env["REX_RUNTIME_DIR"], str(self.lab.rex_run))

    def test_lab_prompt_uses_a_no_op_title_hook(self):
        with patch.dict(os.environ):
            os.environ.pop("PROMPT_COMMAND", None)
            self.assertEqual(self.lab.env().get("PROMPT_COMMAND"), ":")
            os.environ["PROMPT_COMMAND"] = "host_title_hook"
            self.assertEqual(self.lab.env().get("PROMPT_COMMAND"), ":")

    def test_an_explicit_lab_agent_socket_is_allowed(self):
        socket = self.lab.run / "agent.sock"
        with patch.dict(os.environ, {"SSH_AUTH_SOCK": "/caller/agent.sock"}):
            self.assertEqual(self.lab.env(SSH_AUTH_SOCK=socket)["SSH_AUTH_SOCK"], str(socket))

    def test_bare_x11_has_no_desktop_identity(self):
        self.lab.save({"display": {"kind": "x11", "name": ":99"}, "procs": {}})
        with patch.dict(os.environ, {"DISPLAY": ":0", "XDG_SESSION_TYPE": "wayland", "XDG_CURRENT_DESKTOP": "GNOME",
                                     "XAUTHORITY": "/caller/Xauthority"}):
            env = self.lab.env(**display_env(self.lab))
        self.assertEqual(env["DISPLAY"], ":99")
        self.assertEqual(env["XAUTHORITY"], str(self.lab.xauthority))
        self.assertEqual(env["XDG_SESSION_TYPE"], "x11")
        self.assertNotIn("XDG_CURRENT_DESKTOP", env)
        self.assertNotIn("WAYLAND_DISPLAY", env)

    def test_wayland_uses_the_lab_gnome_session_and_bus(self):
        bus = f"unix:path={self.lab.run}/bus"
        self.lab.save({"display": {"kind": "wayland", "name": "rexlab"}, "dbus": bus, "procs": {}})
        with patch.dict(os.environ, {"XDG_SESSION_TYPE": "x11", "XDG_CURRENT_DESKTOP": "KDE",
                                     "WAYLAND_DISPLAY": "caller", "DBUS_SESSION_BUS_ADDRESS": "caller"}):
            env = self.lab.env(**display_env(self.lab))
            gnome_env = Gnome(self.lab).env()
        self.assertEqual(env["WAYLAND_DISPLAY"], "rexlab")
        for session in (env, gnome_env):
            self.assertEqual(session["XDG_SESSION_TYPE"], "wayland")
            self.assertEqual(session["XDG_CURRENT_DESKTOP"], "GNOME")
            self.assertEqual(session["DBUS_SESSION_BUS_ADDRESS"], bus)
            self.assertNotIn("DISPLAY", session)

    def test_xvfb_must_match_the_recorded_process(self):
        display = {"kind": "x11", "name": ":99"}
        self.lab.save({"display": display, "procs": {"xvfb": {"pid": 123, "argv": ["Xvfb", ":99"]}}})
        for command in (b"", b"Xvfb\0:100\0"):
            with (patch("core.Path.read_bytes", return_value=command),
                  self.assertRaisesRegex(SystemExit, "Xvfb on :99 is not running")):
                self.lab.require_xvfb(display)
        with patch("core.Path.read_bytes", return_value=b"Xvfb\0:99\0"):
            self.lab.require_xvfb(display)

    def test_abstract_x11_socket_is_treated_as_occupied(self):
        # Use a high display number to avoid interfering with desktop displays.
        n = 1000000 + os.getpid()
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(f"\0/tmp/.X11-unix/X{n}")
            with (patch("lab.range", return_value=[n, n + 1], create=True),
                  patch("lab.Path.exists", return_value=False)):
                self.assertEqual(free_display(), f":{n + 1}")
            with (patch.object(self.lab, "spawn") as spawn,
                  self.assertRaisesRegex(SystemExit, f"display :{n} is taken")):
                x11_start(self.lab, f":{n}", "1280x800")
            spawn.assert_not_called()

    def test_xvfb_readiness_timeout_reaps_the_unready_child(self):
        self.lab.save({"procs": {"xvfb": {"pid": 456, "argv": ["Xvfb", ":98"]}}})
        child = Mock(pid=123, **{"poll.return_value": None})
        with (patch("lab.matches_process", return_value=False), patch.object(self.lab, "spawn", return_value=child),
              patch.object(self.lab, "forget", wraps=self.lab.forget) as forget,
              patch("lab.time.monotonic", side_effect=[0, 11]),
              self.assertRaisesRegex(SystemExit, "Xvfb did not start")):
            x11_start(self.lab, ":9876", "1280x800")
        child.terminate.assert_called_once_with()
        child.wait.assert_called_once_with(timeout=3)
        self.assertEqual([args for args, _ in forget.call_args_list], [("xvfb", 456), ("xvfb", 123)])
        self.assertEqual(self.lab.load(), {"procs": {}})

    def test_xvfb_start_interrupted_by_sigterm_reaps_the_child(self):
        child = Mock(pid=123)
        previous = signal.getsignal(signal.SIGTERM)

        def spawn(*_args, **_kwargs):
            signal.getsignal(signal.SIGTERM)(signal.SIGTERM, None)
            return child

        with (patch.object(self.lab, "spawn", side_effect=spawn), patch.object(self.lab, "forget") as forget,
              self.assertRaises(SystemExit) as stopped):
            x11_start(self.lab, ":9876", "1280x800")
        self.assertEqual(stopped.exception.code, 128 + signal.SIGTERM)
        self.assertEqual(signal.getsignal(signal.SIGTERM), previous)
        child.terminate.assert_called_once_with()
        child.wait.assert_called_once_with(timeout=3)
        forget.assert_called_once_with("xvfb", 123)
        self.assertNotIn("display", self.lab.load())

    def test_teardown_does_not_signal_a_reused_xvfb_pid(self):
        state = {"procs": {"xvfb": {"pid": 123, "argv": ["Xvfb", ":99"]}}}
        with (patch("core.Path.read_bytes", return_value=b"other\0"), patch("core.kill_group") as stop,
              patch("lab.kill_group") as stop_all, patch("lab.check", return_value=0)):
            self.lab.save(state)
            self.lab.stop("xvfb")
            self.assertEqual(self.lab.load(), {"procs": {}})
            self.lab.save(state)
            self.assertEqual(down(self.lab), 0)
        stop.assert_not_called()
        stop_all.assert_not_called()
        self.assertEqual(self.lab.load(), {"procs": {}})

    def test_stop_and_down_check_the_helper_group_identity(self):
        roles = ("save-watch", "clipboard", "registry", "accessibility")
        boot = "fixture-boot"
        records = ({"identity": [boot, 99]}, {"identity": [boot, 98]},
                   {"identity": ["previous-boot", 99]}, {})
        proc = {"pid": 123, "argv": ["before-exec"]}
        read_text = type(self.lab.dir).read_text
        # comm can contain spaces and a closing parenthesis.
        fields = [b"S", b"1", b"123", b"123"] + [b"0"] * 15 + [b"99"]
        stat = b"123 (after exec) helper) " + b" ".join(fields)

        def fixture_text(path):
            return boot if path.name == "boot_id" else read_text(path)

        for cleanup in ("stop", "down"):
            for role in roles:
                for record in records:
                    with (self.subTest(cleanup=cleanup, role=role, record=record),
                          patch("core.Path.read_bytes", return_value=stat),
                          patch("core.Path.read_text", autospec=True, side_effect=fixture_text),
                          patch("core.os.killpg", side_effect=[None, ProcessLookupError]) as signal_group,
                          patch("lab.check", return_value=0)):
                        self.lab.save({"procs": {role: proc | record}})
                        if cleanup == "stop":
                            self.lab.stop(role)
                        else:
                            self.assertEqual(down(self.lab), 0)
                        expected = [(123, signal.SIGTERM)] if record == records[0] else []
                        self.assertEqual([args for args, _ in signal_group.call_args_list if args[1]], expected)
                        self.assertEqual(self.lab.load(), {"procs": {}})

    def test_helper_registration_records_identity(self):
        child = Mock(pid=123)
        with (patch("core.subprocess.Popen", return_value=child),
              patch("core.helper_group_identity", return_value=["fixture-boot", 99]) as identity):
            self.assertIs(self.lab.spawn("clipboard", ["sh"], {}), child)
        identity.assert_called_once_with(child.pid)
        self.assertEqual(self.lab.load()["procs"]["clipboard"]["identity"], ["fixture-boot", 99])

    def test_helper_identity_is_checked_again_before_sigkill(self):
        proc = {"pid": 123, "identity": ["fixture-boot", 99]}
        with (patch("core.helper_group_identity", side_effect=[proc["identity"], ["fixture-boot", 100]]),
              patch("core.os.killpg") as signal_group,
              patch("core.time.time", side_effect=[0, 4])):
            stop_helper_group(proc)
        signal_group.assert_called_once_with(123, signal.SIGTERM)

    def test_spawn_reaps_child_if_registration_fails(self):
        child = Mock(pid=123)
        with (patch("core.subprocess.Popen", return_value=child), patch("core.os.killpg") as killpg,
              patch.object(self.lab, "save", side_effect=OSError("cannot save state")),
              self.assertRaisesRegex(OSError, "cannot save state")):
            self.lab.spawn("record", ["ffmpeg"], {})
        killpg.assert_called_once_with(123, signal.SIGKILL)
        child.wait.assert_called_once_with()
        self.assertEqual(self.lab.load(), {"procs": {}})

    def test_reaped_pid_does_not_remove_a_new_recorder(self):
        state = {"procs": {"record": {"pid": 456}}}
        self.lab.save(state)
        self.lab.forget("record", 123)
        self.assertEqual(self.lab.load(), state)

    def test_concurrent_recorder_cleanup_cannot_restore_display_after_down(self):
        progress = self.lab.dir / "logs" / "pending.progress"
        progress.touch()
        self.lab.save({"procs": {"record": {"pid": 123, "progress": str(progress)}, "xvfb": {"pid": 456}},
                       "display": {"kind": "x11"}, "rex": "fake-rex"})
        recorder = Lab(self.lab.name)
        started = threading.Event()
        finished = threading.Event()

        def cleanup():
            progress.unlink()
            started.set()
            recorder.forget("record", 123)
            finished.set()

        worker = threading.Thread(target=cleanup, daemon=True)

        def wait_for_acknowledgment(_seconds):
            self.assertTrue(recorder.load()["procs"]["record"]["stopping"])
            worker.start()
            self.assertTrue(started.wait(timeout=2))
            with (self.lab.dir / "lab.lock").open("a") as lock:
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.assertFalse(finished.is_set())

        def record(*_args):
            self.assertEqual(down(self.lab), 0)

        with (patch.object(sys, "argv", ["lab.py", self.lab.name, "record", "scene", "--seconds", "1"]),
              patch("lab.record", side_effect=record), patch("builtins.print"),
              patch("recording.time.sleep", side_effect=wait_for_acknowledgment), patch("core.kill_group"),
              patch("lab.kill_group"), patch("lab.check", return_value=0)):
            main()
        worker.join(timeout=2)
        self.assertTrue(finished.is_set())
        self.assertEqual(self.lab.load(), {"procs": {}, "rex": "fake-rex"})


if __name__ == "__main__":
    unittest.main()
