import contextlib
import io
import os
from pathlib import Path
import signal
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab, reap_owned_group
from installed_prompts import (Failed, Interrupt, PromptLab, gui_challenge, gui_prompt, main,
                               require_fresh_capture, tui_prompt, verify_capture)
from prompt_pixels import READY, Screen


class PromptPixels(unittest.TestCase):
    result = bytes((110, 150, 190))
    prompt = bytes((180, 140, 100))

    def screen(self, *, rows=True, result_ink=True, prompt_ink=True):
        width, height = 48, 32
        pixels = bytearray(width * height * 3)

        def cell(x, y, color, ink):
            for dy in range(5):
                start = 3 * (width * (y + dy) + x)
                pixels[start:start + 12] = color * 4
                if ink and dy == 2:
                    pixels[start + 3:start + 9] = b"\0" * 6

        for i in range(7):
            cell(1 + 4 * i, 2, READY, 0 < i < 6)
        if rows:
            for y, count, color, ink in [(12, 4, self.result, result_ink), (17, 6, self.prompt, prompt_ink)]:
                for i in range(count + 2):
                    cell(1 + 4 * i, y, color, ink and 0 < i <= count)
        return Screen(width, height, bytes(pixels))

    def test_rejects_background_only_or_stale_frames(self):
        before = self.screen(rows=False)
        origin = before.terminal_origin()
        self.assertEqual(origin, (1, 2, 4, 5))
        result, prompt = (self.result, 4), (self.prompt, 6)
        self.assertTrue(self.screen().shows_prompt(origin, result, prompt))
        self.assertFalse(before.shows_prompt(origin, result, prompt))
        for missing in ({"result_ink": False}, {"prompt_ink": False}, {"result_ink": False, "prompt_ink": False}):
            flat = self.screen(**missing)
            self.assertTrue(flat.has_strip(self.result) and flat.has_strip(self.prompt))
            self.assertFalse(flat.shows_prompt(origin, result, prompt))

    def test_chooses_another_challenge_if_either_color_is_on_the_baseline(self):
        collision = bytes((160, 152, 138))
        for c in (collision, bytes(290 - value for value in collision)):
            with self.subTest(color=c), patch("installed_prompts.challenge", side_effect=[("old", 11891793),
                                                                                          ("new", 25072400)]):
                screen = Screen(8, 1, c * 8)
                self.assertEqual(gui_challenge(screen)[:2], ("new", 25072400))


class PackageDemo(unittest.TestCase):
    def setUp(self):
        root = self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")))
        self.lab = SimpleNamespace(dir=Path(root), sock=Path(root) / "server.sock", stop=lambda _: None,
                                   env=lambda **kwargs: {k: str(v) for k, v in kwargs.items()}, interrupt=Interrupt())
        self.args = SimpleNamespace(package_demo=True, backend="x11", api_revision=20,
                                    vulkan_driver=Path("/fixture/lavapipe.json"), grid_bin=Path("/fixture/lab_grid"))

    def test_capture_requires_a_fresh_consecutive_suffix(self):
        for name, marker, prompt in (("gui", " GUI-1234", " GUI-NEXT-1234$"),
                                     ("tui", "TUI-5678", "NEXT-5678$")):
            good = f"package ok\n{marker}\n{prompt}\n"
            with self.subTest(client=name), patch("installed_prompts.capture", return_value=good):
                verify_capture(self.lab, self.args, name, marker, prompt)
                self.assertEqual((self.lab.dir / f"{name}-capture.txt").read_text(), good)

            bad = {
                "echoed package text": f"rex-check$ printf 'package ok\\n'; printf ...\n{marker}\n{prompt}\n",
                "echoed nonce": f"package ok\nrex-check$ echo '{marker} {prompt}'\n",
                "old output": f"package ok\nrex-check$ other command\n{marker}\n{prompt}\n",
                "stale sequence": good + "unexpected output\n",
                "not exact": good.replace("package ok\n", " package ok\n"),
                "interleaved": good.replace(marker + "\n", marker + "\nextra line\n"),
            }
            for case, captured in bad.items():
                with (self.subTest(client=name, case=case), patch("installed_prompts.capture", return_value=captured),
                      self.assertRaisesRegex(Failed, "did not end with package ok")):
                    verify_capture(self.lab, self.args, name, marker, prompt)
            with (patch("installed_prompts.capture", return_value=good),
                  self.assertRaisesRegex(Failed, "already present before input")):
                require_fresh_capture(self.lab, self.args, marker.strip(), prompt.strip())

    def test_gui_enters_the_package_command_through_x11_in_both_record_modes(self):
        binary = Path("/usr/bin/rex-gui")
        for do_record in (False, True):
            self.args.record = do_record
            with (self.subTest(record=do_record), patch("installed_prompts.x11_start") as x11,
                  patch("installed_prompts.gui_start") as gui,
                  patch("installed_prompts.gui_challenge", return_value=("$((1000*10000+2000))", 10002000, b"a", b"b")),
                  patch("installed_prompts.frame") as frame, patch("installed_prompts.capture", side_effect=[
                      "Ready\nrex-check$\n", "package ok\n GUI-10002000\n GUI-NEXT-10002000$\n"]),
                  patch("installed_prompts.record") as record, patch("installed_prompts.backend") as backend):
                self.assertEqual(gui_prompt(self.lab, io.StringIO(), self.args, binary), ("GUI-NEXT-10002000$", 10002000))
            x11.assert_called_once_with(self.lab, None, "1280x800")
            self.assertEqual(gui.call_args.args[1:3], (str(binary), "package-demo"))
            self.assertEqual(gui.call_args.kwargs["api_revision"], 20)
            self.assertEqual(gui.call_args.kwargs["vulkan_driver"], self.args.vulkan_driver)
            self.assertEqual(frame.call_count, 2)
            if do_record:
                backend.assert_not_called()
                tokens = record.call_args.args[-1][1:]
            else:
                record.assert_not_called()
                tokens = backend.return_value.__enter__.return_value.run.call_args.args[0]
            self.assertEqual(tokens[-1], "enter")
            self.assertTrue(tokens[0].startswith(r"text:printf 'package ok\n'; x=$((1000*10000+2000)); "))
            self.assertNotIn("10002000", tokens[0])

    def test_tui_enters_the_package_command_through_the_pty_with_its_own_nonce(self):
        binary = Path("/usr/bin/rex-tui")
        with (patch("installed_prompts.drive", return_value=0) as drive,
              patch("installed_prompts.challenge", side_effect=[("old", 10002000), ("$((3000*10000+4000))", 30004000)]),
              patch("installed_prompts.capture", side_effect=[
                  "package ok\n GUI-10002000\n GUI-NEXT-10002000$\n",
                  "package ok\nTUI-30004000\nNEXT-30004000$\n"])):
            tui_prompt(self.lab, io.StringIO(), self.args, binary, "GUI-NEXT-10002000$", 10002000)
        argv, env, tokens, _ = drive.call_args.args
        self.assertEqual(argv, [str(binary), "-S", f"unix://{self.lab.sock}", "package-demo"])
        self.assertEqual(env["REX_OX_API_REVISION"], "20")
        self.assertEqual(drive.call_args.kwargs["grid_bin"], self.args.grid_bin)
        self.assertEqual(tokens[0], "wait-grid:GUI-NEXT-10002000$")
        entered = bytes.fromhex(tokens[1].removeprefix("bytes:")).decode()
        self.assertTrue(entered.startswith(r"printf 'package ok\n'; printf 'TUI-%d\n'"))
        self.assertTrue(entered.endswith("\r"))
        self.assertNotIn("30004000", entered)
        self.assertEqual(tokens[2:], [r"wait-grid-lines:TUI-30004000\nNEXT-30004000$", "detach", "wait-exit:0"])


class PromptChildren(unittest.TestCase):
    def setUp(self):
        root = self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")))
        self.enterContext(patch.dict(os.environ, TMPDIR=root))
        self.interrupt = Interrupt()
        self.lab = PromptLab("owned", self.interrupt)
        self.lab.make()
        self.addCleanup(self.lab.cleanup)

    def test_gui_prompt_passes_the_requested_manifest_to_the_child(self):
        explicit = self.lab.dir / "custom.json"
        explicit.touch()
        args = SimpleNamespace(backend="x11", api_revision=24, vulkan_driver=explicit, package_demo=False)
        self.lab.sock.touch()
        with (patch.dict(os.environ, VK_DRIVER_FILES="/caller/icd", VK_ADD_DRIVER_FILES="/extra/icd"),
              patch("lab.lab_vulkan_driver", return_value=self.lab.dir / "system.json"),
              patch("installed_prompts.x11_start"), patch("lab.backend"), patch("lab.display_env", return_value={}),
              patch("lab.warn_default"), patch("lab.time.sleep"), patch.object(self.lab, "spawn") as spawn,
              patch("installed_prompts.frame", side_effect=Failed("stop after launch")),
              self.assertRaisesRegex(Failed, "did not show the shell")):
            gui_prompt(self.lab, io.StringIO(), args, Path(sys.executable))
        role, _, env = spawn.call_args.args
        self.assertEqual(role, "gui")
        self.assertEqual(env["VK_ICD_FILENAMES"], str(explicit))
        self.assertNotIn("VK_DRIVER_FILES", env)
        self.assertNotIn("VK_ADD_DRIVER_FILES", env)

    def test_interrupts_during_spawn_and_stop_do_not_lose_the_child(self):
        lab, interrupt = self.lab, self.interrupt
        original_spawn = Lab.spawn

        def spawn_then_interrupt(lab, *args, **kwargs):
            child = original_spawn(lab, *args, **kwargs)
            interrupt.request(signal.SIGINT, None)
            return child

        with patch.object(Lab, "spawn", spawn_then_interrupt):
            child = lab.spawn("gui", [sys.executable, "-I", "-c", "import signal; signal.pause()"], lab.env())
        self.assertIs(lab.children["gui"], child)
        with self.assertRaises(KeyboardInterrupt):
            interrupt.check()

        def reap_then_interrupt(child):
            reap_owned_group(child)
            interrupt.request(signal.SIGHUP, None)

        with patch("installed_prompts.reap_owned_group", reap_then_interrupt):
            lab.stop("gui")
        self.assertEqual(interrupt.signum, signal.SIGHUP)
        self.assertIsNotNone(child.returncode)
        self.assertNotIn("gui", lab.load()["procs"])
        self.assertFalse(lab.children)

    def test_reaped_child_stays_owned_until_the_journal_write_succeeds(self):
        lab = self.lab
        child = lab.spawn("gui", [sys.executable, "-I", "-c", "import signal; signal.pause()"], lab.env())
        with (patch.object(lab, "save", side_effect=OSError("injected journal write failure")),
              self.assertRaisesRegex(OSError, "injected journal write failure")):
            lab.stop("gui")
        self.assertIsNotNone(child.returncode)
        self.assertEqual(lab.load()["procs"]["gui"]["pid"], child.pid)
        self.assertFalse(Lab(lab.name).load()["procs"])
        self.assertIs(lab.children["gui"], child)
        with patch("installed_prompts.reap_owned_group") as reap:
            self.assertTrue(lab.cleanup())
            reap.assert_not_called()
        self.assertFalse(lab.load()["procs"])
        self.assertFalse(lab.children)

    def test_cleanup_retries_a_failed_journal_write_without_signalling_again(self):
        lab = self.lab
        lab.spawn("server", [sys.executable, "-I", "-c", "import signal; signal.pause()"], lab.env())
        save = lab.save
        writes = 0

        def fail_first_write(state):
            nonlocal writes
            writes += 1
            if writes == 1:
                raise OSError("injected journal write failure")
            save(state)

        with (patch.object(lab, "save", side_effect=fail_first_write),
              patch("installed_prompts.reap_owned_group", wraps=reap_owned_group) as reap):
            self.assertTrue(lab.cleanup())
        reap.assert_called_once()
        self.assertFalse(lab.load()["procs"])
        self.assertFalse(lab.children)


class PathGuard(unittest.TestCase):
    def test_path_separator_is_refused_before_any_process_launch(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp"))))
        for scratch, fixture_dir in ((root / "bad:scratch", root), (root, root / "bad:fixture")):
            with self.subTest(scratch=scratch, fixture_dir=fixture_dir):
                argv = ["check-installed-prompts.sh", "guard", "--gui", str(root / "rex-gui"),
                        "--tui", str(root / "rex-tui"), "--grid-bin", str(root / "lab_grid"),
                        "--rex", str(fixture_dir / "rex"), "--version", "0.1.0", "--commit", "012abcd",
                        "--backend", "x11"]
                with (patch.object(sys, "argv", argv), patch.dict(os.environ, TMPDIR=str(scratch)),
                      patch("installed_prompts.executable", side_effect=lambda path, _: path),
                      patch("installed_prompts.is_installed_rex", return_value=False),
                      patch("installed_prompts.signal.signal"), patch("installed_prompts.run") as run,
                      contextlib.redirect_stderr(io.StringIO()) as stderr):
                    self.assertEqual(main(), 1)
                run.assert_not_called()
                self.assertIn("PATH separator ':'", stderr.getvalue())
                self.assertFalse((scratch / "rex-lab").exists())


if __name__ == "__main__":
    unittest.main()
