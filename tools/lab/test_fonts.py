"""Font visibility without sharing HOME or writable caches."""

import contextlib
import io
import os
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path
from unittest.mock import patch

from core import Lab
from fonts import default_family, warn_default


class FontEnvironmentTests(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix="rex-ox-font-test-", dir="/var/tmp")
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)
        self.home = self.root / "source & <fonts>"
        self.data = self.root / "external-data"
        self.environ = patch.dict(os.environ, {"HOME": str(self.home), "XDG_DATA_HOME": str(self.data),
                                              "TMPDIR": str(self.root)}, clear=True)
        self.environ.start()
        self.addCleanup(self.environ.stop)
        self.lab = Lab("fonts")
        self.lab.make()

    def test_real_font_dirs_are_plain_entries_and_cache_stays_in_lab(self):
        env = self.lab.env()
        config = Path(env["FONTCONFIG_FILE"])
        self.assertTrue(config.is_relative_to(self.lab.dir))
        root = ET.parse(config).getroot()
        self.assertEqual(root.findtext("include"), "/etc/fonts/fonts.conf")
        self.assertEqual([node.text for node in root.findall("dir")],
                         [str(self.home / ".local/share/fonts"), str(self.home / ".fonts"),
                          str(self.data / "fonts")])
        self.assertTrue(all(not node.attrib for node in root.findall("dir")))
        cache = Path(root.findtext("cachedir"))
        self.assertTrue(cache.is_relative_to(self.lab.dir / "cache"))
        self.assertTrue(cache.is_dir())
        self.assertEqual(env["HOME"], str(self.lab.home))
        self.assertEqual(env["XDG_DATA_HOME"], str(self.lab.dir / "data"))
        self.assertEqual(env["REX_RUNTIME_DIR"], str(self.lab.rex_run))

    def test_default_data_directory_is_deduplicated(self):
        for value in (None, "", "relative-data"):
            with self.subTest(value=value):
                os.environ.pop("XDG_DATA_HOME", None)
                if value is not None:
                    os.environ["XDG_DATA_HOME"] = value
                root = ET.parse(self.lab.env()["FONTCONFIG_FILE"]).getroot()
                self.assertEqual([node.text for node in root.findall("dir")],
                                 [str(self.home / ".local/share/fonts"), str(self.home / ".fonts")])

    def test_pinned_directory_replaces_real_font_dirs(self):
        pinned = self.root / "pinned & fonts"
        pinned.mkdir()
        os.environ["REX_LAB_FONT_DIR"] = str(pinned)
        root = ET.parse(self.lab.env()["FONTCONFIG_FILE"]).getroot()
        self.assertEqual(root.findtext("include"), "/etc/fonts/fonts.conf")
        self.assertEqual([node.text for node in root.findall("dir")], [str(pinned)])

    def test_bad_pinned_directory_fails_early(self):
        os.environ["REX_LAB_FONT_DIR"] = str(self.root / "missing")
        with self.assertRaisesRegex(SystemExit, "REX_LAB_FONT_DIR"):
            self.lab.env()

    def test_inherited_fontconfig_cannot_redirect_the_lab(self):
        os.environ.update(FONTCONFIG_FILE="external.conf", FONTCONFIG_PATH="external")
        env = self.lab.env()
        self.assertEqual(env["FONTCONFIG_FILE"], str(self.lab.dir / "fonts.conf"))
        self.assertNotIn("FONTCONFIG_PATH", env)

    def test_unchanged_config_is_not_rewritten(self):
        config = Path(self.lab.env()["FONTCONFIG_FILE"])
        before = config.stat().st_mtime_ns
        self.lab.env()
        self.assertEqual(config.stat().st_mtime_ns, before)


class FontWarningTests(unittest.TestCase):
    def test_family_is_read_from_gui_source(self):
        source = Path(__file__).resolve().parents[2] / "crates/gui/src/stage.rs"
        self.assertIn(f'pub const FONT_FAMILY: &str = "{default_family()}";', source.read_text())

    def warning(self, resolved):
        env = {"FONTCONFIG_FILE": "/lab/fonts.conf"}
        with patch("fonts.subprocess.run", return_value=subprocess.CompletedProcess([], 0, resolved)) as run:
            with contextlib.redirect_stderr(io.StringIO()) as stderr:
                warn_default(env)
        run.assert_called_once_with(["fc-match", "-f", "%{family}", default_family()], env=env,
                                    capture_output=True, text=True, check=True, timeout=None)
        return stderr.getvalue()

    def test_matching_family_is_quiet_including_aliases_and_case(self):
        self.assertEqual(self.warning(default_family()), "")
        self.assertEqual(self.warning("Alias," + default_family().upper()), "")

    def test_fallback_warns_once_without_claiming_a_substring_is_a_match(self):
        for resolved in ("Fallback Mono", default_family() + " Extra", "", "Fallback\nMono"):
            with self.subTest(resolved=resolved):
                warning = self.warning(resolved)
                self.assertEqual(len(warning.splitlines()), 1)
                self.assertIn("warning: default terminal font " + default_family(), warning)
                self.assertIn("in this lab", warning)

    def test_failed_or_missing_fc_match_warns_instead_of_blocking_start(self):
        for error in (FileNotFoundError(), subprocess.CalledProcessError(1, "fc-match")):
            with self.subTest(error=error):
                with patch("fonts.subprocess.run", side_effect=error):
                    with contextlib.redirect_stderr(io.StringIO()) as stderr:
                        warn_default({})
                self.assertEqual(len(stderr.getvalue().splitlines()), 1)
                self.assertIn("warning: cannot check", stderr.getvalue())

    def test_opt_in_timeout_reports_a_plain_error(self):
        with (patch("fonts.subprocess.run", side_effect=subprocess.TimeoutExpired("fc-match", 5)) as run,
              self.assertRaisesRegex(SystemExit, "fc-match did not finish")):
            warn_default({}, timeout=5)
        self.assertEqual(run.call_args.kwargs["timeout"], 5)


if __name__ == "__main__":
    unittest.main()
