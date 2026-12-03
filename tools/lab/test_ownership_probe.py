import contextlib
import fcntl
import io
import os
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, PropertyMock, patch

from core import scratch_root
from ownership_probe import (Cancelled, ControlPeer, Interrupt, ProbeFailure, ProbeLab, Scenario, dedicated_server,
                             direct_attachments, require_owners, run, welcome_identity)
from ownership_fixture import Fixture, Sample
from socket_fixture import socket_directory


class OwnershipChecks(unittest.TestCase):
    def test_two_calls_keep_identity_and_ignore_a_reply_for_another_request(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.send_json = Mock()
        peer.message = Mock(side_effect=[
            {"type": "response", "id": "other", "payload": {"wrong": True}},
            {"type": "response", "id": "1", "payload": {"first": True}},
            {"type": "response", "id": "2", "payload": {"second": True}},
        ])
        self.assertEqual(peer.call('session.view'), {"first": True})
        self.assertEqual(peer.call('session.list_blocks'), {"second": True})
        self.assertEqual([call.args[0]['id'] for call in peer.send_json.call_args_list], ['1', '2'])

    def test_swapped_owners_fail_even_with_the_same_set_of_clients(self):
        with self.assertRaisesRegex(ProbeFailure, 'owner'):
            require_owners({'full-block-1': 'full-client-B', 'full-block-2': 'full-client-A'},
                           {'full-block-1': 'full-client-A', 'full-block-2': 'full-client-B'})

    def test_wrong_welcome_revision_is_not_an_offer_check(self):
        welcome = {'type': 'welcome', 'protocol': 'rex.control.v1', 'api_revision': 20,
                   'client': {'id': 'full-client-A'}}
        with self.assertRaisesRegex(ProbeFailure, 'revision'):
            welcome_identity(welcome, 24)

    def test_duplicate_client_identity_is_ambiguous(self):
        row = {'client_id': 'full-client-A', 'connection_state': 'connected'}
        with self.assertRaisesRegex(ProbeFailure, 'identity'):
            direct_attachments([row, row, dict(row, client_id='full-client-B')], {'full-client-A', 'full-client-B'})

    def test_missing_ack_and_stale_epoch_do_not_prove_a_grid(self):
        fixture = Fixture('/unused', '1', 'epoch')
        with self.assertRaisesRegex(ValueError, 'acknowledgment'):
            fixture.read_ack(None, 1)
        with self.assertRaisesRegex(ValueError, 'epoch'):
            fixture.read_ack(['old', '1', 1, 93, 28, 0, 0, 0], 1)
        with self.assertRaisesRegex(ValueError, 'wrong PTY acknowledgment'):
            fixture.read_ack(['epoch', '1', 1, 93, 28, 0, 0, 0], 2)
        self.assertEqual(fixture.read_ack(['epoch', '1', 1, 93, 28, 0, 0, 0], 1), Sample(93, 28, 0, 0, 0))

    def test_stable_phase_rejects_a_change_after_the_first_matching_sample(self):
        scenario = Scenario(Mock(client_id='A'), Mock(client_id='B'), {'A', 'B'}, '/unused', '/unused', Mock(), Mock())
        large, narrow = Sample(93, 28, 0, 0, 0), Sample(72, 19, 0, 0, 0)
        for grid, watch_input, samples, reason in [
            (narrow.grid, False, [narrow, large], 'grid'),
            (large.grid, False, [large, narrow], 'grid'),
            (None, True, [large, Sample(93, 28, 0, 1, 0)], 'misrouted'),
        ]:
            with self.subTest(grid=grid), patch.object(scenario.fixtures['P1'], 'sample', side_effect=samples):
                with self.assertRaisesRegex(ProbeFailure, reason):
                    scenario.sample_ptys(['P1'], grid, settle=True, watch_input=watch_input)

    def test_upgrade_requires_websocket_and_connection_headers(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.sock = Mock()
        # The challenge and accept value from the WebSocket handshake example.
        response = (b'HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Protocol: rex.control.v1\r\n'
                    b'Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n')
        with patch('terminal_link.secrets.token_bytes', return_value=b'the sample nonce'):
            for headers in (b'Upgrade: websocket\r\n', b'Connection: Upgrade\r\n',
                            b'Upgrade: websocket\r\nConnection: close\r\n',
                            b'Upgrade: websocket\r\nConnection: upgrade\r\nSec-WebSocket-Extensions: permessage-deflate\r\n'):
                peer.stream = io.BytesIO(response + headers + b'\r\n')
                with self.subTest(headers=headers), self.assertRaisesRegex(ValueError, 'upgrade'):
                    peer.upgrade(time.monotonic() + 5)
            peer.stream = io.BytesIO(response + b'Upgrade: WebSocket\r\nConnection: keep-alive, UpGrade\r\n\r\n')
            peer.upgrade(time.monotonic() + 5)

    def test_text_message_requires_utf8_even_when_the_bytes_parse_as_json(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.sock = Mock()
        payload = '{}'.encode('utf-16')
        peer.stream = io.BytesIO(bytes([0x81, len(payload)]) + payload)
        with self.assertRaisesRegex(ValueError, 'invalid Rex control JSON'):
            peer.message(time.monotonic() + 5)

    def test_ping_and_eof_are_handled_with_an_open_request(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.sock = Mock()
        peer.stream = io.BytesIO(b'\x89\x01!')
        peer.send_request('session.view')
        with self.assertRaisesRegex(ValueError, 'closed'):
            peer.finish_request()
        self.assertEqual(peer.sock.sendall.call_args.args[0][:2], b'\x8a\x81')
        with self.assertRaisesRegex(ProbeFailure, 'already pending'):
            peer.send_request('session.view')

    def test_fragmented_response_with_an_interleaved_ping(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.sock = Mock()
        start = b'{"type":"response","id":"1",'
        end = b'"payload":{"value":42}}'
        peer.stream = io.BytesIO(bytes([0x01, len(start)]) + start + b'\x89\x01!' + bytes([0x80, len(end)]) + end)
        self.assertEqual(peer.call('session.view'), {'value': 42})
        self.assertEqual(peer.sock.sendall.call_args.args[0][:2], b'\x8a\x81')

    def test_message_limit_applies_across_fragments(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.sock = Mock()
        peer.stream = io.BytesIO(b'\x01\x04    \x80\x02{}')
        with patch('terminal_link.FRAME_LIMIT', 5), self.assertRaisesRegex(ValueError, 'oversized'):
            peer.message(time.monotonic() + 5)

    def test_view_event_for_a_different_session_is_not_a_refresh(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.events.append(('different-session', 99))
        with self.assertRaisesRegex(ProbeFailure, 'unexpected session'):
            peer.changed('expected-session', 1)

    def test_stale_event_cannot_trigger_refresh(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.events.append(('session', 3))
        peer.message = Mock(return_value={'type': 'event', 'payload': {'type': 'session_event', 'payload': {
            'session_id': 'session', 'event': {'type': 'session_view_changed', 'payload': {'revision': 4}},
        }}})
        self.assertEqual(peer.changed('session', 4), 4)
        peer.message.assert_called_once()

    def test_event_newer_than_last_checkpoint_can_still_predate_focus(self):
        writer = Mock(client_id='A')
        observer = ControlPeer('/unused', 24, 'B')
        observer.client_id = 'B'
        observer.events.append(('session', 5))
        observer.message = Mock(side_effect=TimeoutError)
        scenario = Scenario(writer, observer, {'A', 'B'}, '/unused', '/unused', Mock(), Mock())
        scenario.session = 'session'
        scenario.revision = 4
        with patch('ownership_probe.View.read', return_value=Mock(revision=6)) as read:
            with self.assertRaises(TimeoutError):
                scenario.checkpoint('focus', attached=(), tree={}, owners={}, refresh=observer)
        read.assert_called_once_with(writer, 'session')

    def test_oversized_frames_are_rejected_without_reading_the_body(self):
        peer = ControlPeer('/unused', 24, 'A')
        peer.sock = Mock()
        header = b'\x81\x7f' + (1024 * 1024 + 1).to_bytes(8, 'big')
        peer.stream = io.BytesIO(header + b'not-a-body')
        with self.assertRaisesRegex(ValueError, 'oversized'):
            peer.receive(time.monotonic() + 5)
        self.assertEqual(peer.stream.tell(), len(header))


class ScratchTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix='rex-ox-ownership-', dir=scratch_root().parent)
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)


class PtyChecks(ScratchTest):
    def test_child_reports_kernel_winsize_and_exact_raw_input_counts(self):
        fixture = Fixture(self.root, '1', 'epoch')
        active = self.root / 'active'
        active.touch()
        with contextlib.ExitStack() as cleanup:
            master, slave = os.openpty()
            for fd in (master, slave):
                cleanup.callback(os.close, fd)
            fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', 28, 93, 0, 0))
            argv = fixture.layout(self.root)['block']['options']['command']
            child = subprocess.Popen(argv, stdin=slave, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

            def stop():
                active.unlink(missing_ok=True)
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)

            cleanup.callback(stop)
            self.assertEqual(fixture.sample(time.monotonic() + 5, lambda: None), Sample(93, 28, 0, 0, 0))
            os.write(master, b'jkk?')  # No newline; a cooked child would not receive this.
            fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', 19, 72, 0, 0))
            self.assertEqual(fixture.sample(time.monotonic() + 5, lambda: None), Sample(72, 19, 1, 2, 1))
            self.assertEqual(fixture.sequence, 2)
            stop()
            self.assertEqual(child.returncode, 0)

    def test_missing_child_times_out_instead_of_reusing_previous_ack(self):
        fixture = Fixture(self.root, '1', 'epoch')
        fixture.ack.write_text('["epoch", "1", 1, 93, 28, 0, 0, 0]')
        fixture.sequence = 1
        with self.assertRaisesRegex(ValueError, 'missing PTY acknowledgment'):
            fixture.sample(time.monotonic() + .04, lambda: None)


class LifecycleChecks(ScratchTest):
    def setUp(self):
        super().setUp()
        with patch('core.scratch_root', return_value=self.root / 'rex-lab'):
            self.lab = ProbeLab('own')
        self.interrupt = Interrupt()
        self.steps = []

        def start(lab, rex):
            self.steps.append('server up')
            self.assertTrue(lab.dir.is_relative_to(self.root))
            self.assertTrue((lab.dir / 'ownership' / 'active').exists())
            lab.server = Mock(pid=42)
            lab.server.wait.side_effect = lambda **kw: self.steps.append('reap')

        def down(lab):
            self.steps.append('down and check')
            self.assertFalse((lab.dir / 'ownership' / 'active').exists())
            return 0

        for target, effect in [('_server_start', start), ('_down', down)]:
            patcher = patch('ownership_probe.' + target, side_effect=effect)
            patcher.start()
            self.addCleanup(patcher.stop)

    def peers(self, *, fail_second=False):
        sockets = self.enterContext(socket_directory('server.sock', parent=self.root))
        self.enterContext(patch.object(ProbeLab, 'sock', new_callable=PropertyMock, return_value=sockets / 'server.sock'))

        @contextlib.contextmanager
        def connect(path, revision, alias, **kwargs):
            self.steps.append('open ' + alias)
            self.assertEqual(path, self.lab.sock)
            self.assertEqual(kwargs['expected_pid'], 42)
            if alias == 'B' and fail_second:
                raise ProbeFailure('second peer failed')
            try:
                yield Mock(client_id=alias, selected_revision=revision)
            finally:
                self.steps.append('close ' + alias)
        return patch('ownership_probe.ControlPeer', side_effect=connect)

    def test_failed_second_peer_closes_first_and_reaps_server(self):
        with self.peers(fail_second=True), self.assertRaisesRegex(ProbeFailure, 'second peer failed'):
            run(self.lab, '/unused', 20, Mock(), self.interrupt)
        self.assertEqual(self.steps, ['server up', 'open A', 'open B', 'close A', 'down and check', 'reap'])
        self.assertFalse(self.lab.dir.exists())

    def test_forced_cancellation_closes_both_peers_before_teardown(self):
        def cancel(phase, **actual):
            self.assertEqual(phase, 'welcome')
            self.interrupt.request(signal.SIGTERM, None)

        with self.peers(), self.assertRaises(Cancelled):
            run(self.lab, '/unused', 20, cancel, self.interrupt)
        self.assertEqual(self.steps, ['server up', 'open A', 'open B', 'close B', 'close A', 'down and check', 'reap'])
        self.assertFalse(self.lab.dir.exists())

    def test_refuses_to_touch_an_existing_directory(self):
        self.lab.make()
        with self.assertRaisesRegex(ProbeFailure, 'fresh'):
            run(self.lab, '/unused', 20, Mock(), self.interrupt)
        self.assertTrue(self.lab.dir.is_dir())
        self.assertEqual(self.steps, [])

    def test_rejects_replaceable_scratch_before_reserving_the_lab(self):
        shared = self.root / 'shared'
        shared.mkdir()
        shared.chmod(0o777)
        with patch('core.scratch_root', return_value=shared / 'rex-lab'):
            lab = ProbeLab('own')
            with self.assertRaisesRegex(ProbeFailure, 'scratch'):
                run(lab, '/unused', 20, Mock(), self.interrupt)
        self.assertFalse(lab.dir.parent.exists())
        self.assertEqual(self.steps, [])

    def test_rejects_aliases_of_the_user_installed_binary(self):
        installed = self.root / '.local/bin/rex'
        installed.parent.mkdir(parents=True)
        installed.touch(mode=0o700)
        alias = self.root / 'alias'
        alias.hardlink_to(installed)
        lab_binary = self.root / 'lab-rex'
        lab_binary.touch(mode=0o700)
        with patch('core.pwd.getpwuid', return_value=Mock(pw_dir=str(self.root))):
            with self.assertRaisesRegex(ProbeFailure, 'dedicated'):
                dedicated_server(alias)
            self.assertEqual(dedicated_server(lab_binary), lab_binary)

    def test_rejects_a_path_install_under_another_name(self):
        installed = self.root / 'rex'
        installed.touch(mode=0o700)
        alias = self.root / 'lab-rex'
        alias.hardlink_to(installed)
        with patch.dict(os.environ, PATH=str(self.root)), self.assertRaisesRegex(ProbeFailure, 'dedicated'):
            dedicated_server(alias)

    def test_wrong_unix_endpoint_is_closed_before_sending_hello(self):
        root = self.enterContext(socket_directory('server.sock', parent=self.root))
        path = root / 'server.sock'
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(str(path))
            listener.listen()
            peer = ControlPeer(path, 20, 'A', expected_pid=os.getpid() + 1)
            with self.assertRaisesRegex(ValueError, 'not the lab'):
                with peer:
                    self.fail('connected to the wrong process')
            self.assertEqual(peer.sock.fileno(), -1)
            conn, _ = listener.accept()
            with conn:
                conn.settimeout(1)
                self.assertEqual(conn.recv(1), b'')
