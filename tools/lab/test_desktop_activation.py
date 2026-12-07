import io
import os
from contextlib import redirect_stderr
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

import desktop_activation as activation


class ActivationWindowTests(unittest.TestCase):
    def test_workspace_excludes_auxiliary_windows_and_uses_the_requested_pid(self):
        trial = activation.Trial.__new__(activation.Trial)
        trial.windows = Mock(return_value=[(1, 10, 'Rex Ox', False), (2, 20, 'Rex Ox Diagnostics', False),
                                           (3, 20, 'Rex Ox — Lab host', False), (4, 20, 'Rex', False),
                                           (5, 20, 'Settings', False), (6, 20, 'About Rex Ox', False)])
        self.assertEqual(trial.workspace_ids(), {1, 3})
        self.assertEqual(trial.window(20), 3)
        self.assertEqual(trial.window(20, 'Settings'), 5)


class ActivationLabOwnershipTests(unittest.TestCase):
    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR') or '/var/tmp'))
        self.enterContext(patch.dict(os.environ, TMPDIR=scratch))
        self.enterContext(patch.object(activation.signal, 'signal'))
        self.lab = activation.RendererLab('activation-test')
        self.out = Path(scratch) / 'evidence'
        binary = Path(scratch) / 'gui-fixture'
        binary.write_bytes(b'REX_RUNTIME_DIR')
        self.enterContext(patch.object(sys, 'argv', [
            'desktop_activation.py', self.lab.name, '--bin', str(binary), '--rex', sys.executable,
            '--backend', 'x11', '--api-revision', '24', '--out', str(self.out),
        ]))

    def test_full_run_requires_revision_before_starting_the_lab(self):
        i = sys.argv.index('--api-revision')
        with patch.object(sys, 'argv', sys.argv[:i] + sys.argv[i + 2:]), \
             patch.object(activation, '_server_start') as start, \
             redirect_stderr(io.StringIO()) as stderr, self.assertRaises(SystemExit) as exc:
            activation.main()
        self.assertEqual(exc.exception.code, 2)
        self.assertIn('--api-revision is required unless you use --smoke', stderr.getvalue())
        start.assert_not_called()
        self.assertFalse(self.lab.dir.parent.exists())
        self.assertFalse(self.out.exists())

    def reject_name(self):
        with redirect_stderr(io.StringIO()) as stderr, self.assertRaises(SystemExit) as exc:
            activation.main()
        self.assertEqual(exc.exception.code, 2)
        self.assertIn('choose a fresh, unreserved lab name', stderr.getvalue())

    def test_reserved_name_is_rejected_before_the_winner_creates_its_directory(self):
        with self.lab.try_lock_name() as locked, patch.object(activation, '_server_start') as start:
            self.assertTrue(locked)
            self.assertFalse(self.lab.dir.exists())
            self.reject_name()
            start.assert_not_called()
            self.assertFalse(self.out.exists())

    def test_competitor_cannot_start_or_clean_up_while_winner_starts_and_tears_down(self):
        marker = self.lab.dir / 'winner'

        def start(lab, _rex):
            lab.make()
            marker.touch()
            self.reject_name()
            self.assertTrue(marker.is_file())

        def down(lab):
            self.reject_name()
            self.assertTrue(marker.is_file())
            return 0

        with patch.object(activation, '_server_start', side_effect=start) as server, \
             patch.object(activation, '_down', side_effect=down) as teardown, \
             patch.object(activation, 'check', return_value=0), \
             patch.object(activation, 'x11_start'), patch.object(activation, 'Trial'):
            activation.main()
            server.assert_called_once()
            teardown.assert_called_once()
        self.assertFalse(self.lab.dir.exists())
        with self.lab.try_lock_name() as locked:
            self.assertTrue(locked)

    def reject_output(self):
        with redirect_stderr(io.StringIO()) as stderr, self.assertRaises(SystemExit) as exc:
            activation.main()
        self.assertEqual(exc.exception.code, 2)
        self.assertIn('choose a fresh, unused evidence directory', stderr.getvalue())

    def test_existing_output_is_untouched_before_lab_start(self):
        logs = self.out / 'logs'
        logs.mkdir(parents=True)
        files = {self.out / 'checkpoint.png': b'old image', logs / 'gui.log': b'old log'}
        for path, data in files.items():
            path.write_bytes(data)
        with patch.object(activation, '_server_start') as start, patch.object(activation, '_down') as down:
            self.reject_output()
            start.assert_not_called()
            down.assert_not_called()
        self.assertFalse(self.lab.dir.exists())
        self.assertEqual({p for p in self.out.rglob('*') if p.is_file()}, set(files))
        for path, data in files.items():
            self.assertEqual(path.read_bytes(), data)

    def test_different_lab_name_cannot_share_reserved_output(self):
        other = activation.RendererLab('other-activation-test')
        image = self.out / 'checkpoint.png'

        def run():
            image.write_bytes(b'first run')
            competitor = sys.argv.copy()
            competitor[1] = other.name
            with patch.object(sys, 'argv', competitor + ['--smoke']):
                self.reject_output()
            self.assertFalse(other.dir.exists())
            self.assertEqual(image.read_bytes(), b'first run')

        with patch.object(activation, '_server_start') as start, \
             patch.object(activation, '_down', return_value=0) as down, \
             patch.object(activation, 'check', return_value=0), \
             patch.object(activation, 'x11_start') as x11, patch.object(activation, 'Trial') as trial:
            trial.return_value.run.side_effect = run
            activation.main()
            start.assert_called_once()
            x11.assert_called_once()
            trial.assert_called_once()
            down.assert_called_once()
        self.assertFalse(self.lab.dir.exists())
        self.assertEqual(list(self.out.iterdir()), [image])
        self.assertEqual(image.read_bytes(), b'first run')

    def test_existing_unreserved_lab_is_not_modified(self):
        self.lab.make()
        marker = self.lab.dir / 'existing'
        marker.touch()
        with patch.object(activation, '_server_start') as start, patch.object(activation, '_down') as down:
            self.reject_name()
            start.assert_not_called()
            down.assert_not_called()
        self.assertTrue(marker.is_file())
