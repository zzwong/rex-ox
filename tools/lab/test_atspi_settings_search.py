"""Check probe safety and retry policy without opening a display or a bus."""

from pathlib import Path
import os
import pwd
import sys
import tempfile
import unittest
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_settings_search import output_path, read_exact_app
from core import scratch_root


class AtspiError(Exception):
    pass


def wait_for_read(_what, read):
    for _ in range(2):
        if answer := read():
            return answer
    raise TimeoutError


class ProbeTests(unittest.TestCase):
    def test_defunct_node_restarts_the_read_from_a_fresh_exact_pid_root(self):
        bus = Mock()
        bus.app.side_effect = ["old root", "current root"]
        read = Mock(side_effect=[AtspiError("atspi_error: Unknown object '/old'"), "found"])
        self.assertEqual(read_exact_app(bus, 47, wait_for_read, AtspiError, "node", read), "found")
        self.assertEqual([call.args for call in bus.app.call_args_list], [(47,), (47,)])
        self.assertEqual([call.args for call in read.call_args_list], [("old root",), ("current root",)])

    def test_retry_is_bounded_and_does_not_hide_other_errors(self):
        bus = Mock()
        expired = Mock(side_effect=AtspiError("Unknown object"))
        with self.assertRaises(TimeoutError):
            read_exact_app(bus, 47, wait_for_read, AtspiError, "node", expired)
        self.assertEqual(expired.call_count, 2)
        read = Mock(side_effect=AtspiError("Permission denied"))
        with self.assertRaisesRegex(AtspiError, "Permission denied"):
            read_exact_app(bus, 47, wait_for_read, AtspiError, "node", read)
        read.assert_called_once()

    def test_valid_absence_does_not_retry_an_optional_read(self):
        bus = Mock()
        read = Mock(return_value=None)
        self.assertIsNone(read_exact_app(bus, 47, wait_for_read, AtspiError, "node", read, optional=True))
        read.assert_called_once()

    def test_output_refuses_tmp_real_config_and_symlink_aliases(self):
        home = Path(pwd.getpwuid(os.getuid()).pw_dir)
        for denied in (Path("/tmp/spotlight-evidence"), home / ".config/spotlight-evidence"):
            with self.subTest(denied=denied), self.assertRaises(ValueError):
                output_path(denied)
        with tempfile.TemporaryDirectory(dir=scratch_root().parent) as directory:
            root = Path(directory)
            (root / "alias").symlink_to("/tmp")
            with self.assertRaises(ValueError):
                output_path(root / "alias/new-directory")
            self.assertEqual(output_path(root / "evidence"), root.resolve() / "evidence")
