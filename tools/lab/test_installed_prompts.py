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
from installed_prompts import Failed, Interrupt, PromptLab, gui_challenge, gui_prompt, main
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
        args = SimpleNamespace(backend="x11", api_revision=24, vulkan_driver=explicit)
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
