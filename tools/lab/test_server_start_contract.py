import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, PropertyMock, patch

import server_start_contract as contract
from core import Lab
from socket_fixture import socket_directory


LAB_TOOLS = Path(__file__).resolve().parent


class ContractCliTests(unittest.TestCase):
    def test_missing_pin_is_refused_without_launching_fixture(self):
        # An executable canary catches accidental dispatch, even for a version probe.
        with tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR') or '/var/tmp') as directory:
            root = Path(directory)
            fixture = root / 'rex'
            marker = root / 'executed'
            fixture.write_text(f'#!/bin/sh\ntouch "{marker}"\n')
            fixture.chmod(0o700)
            run = subprocess.run(
                [sys.executable, '-I', '-B', str(LAB_TOOLS / 'server_start_contract.py'),
                 'guard', '--rex', str(fixture)],
                env={**os.environ, 'TMPDIR': directory}, capture_output=True, text=True, timeout=5,
            )
            self.assertEqual(run.returncode, 2, run.stderr)
            self.assertIn('--sha256', run.stderr)
            self.assertFalse(marker.exists())
            self.assertFalse((root / 'rex-lab').exists())


class ContractTests(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get('TMPDIR') or '/var/tmp'))
        self.root = Path(directory).resolve()
        self.enterContext(patch('core.scratch_root', return_value=self.root / 'rex-lab'))
        self.lab = Lab('guard')
        self.fixture = self.root / 'fixture'
        self.fixture.write_text('#!/bin/sh\nexit 99\n')
        self.fixture.chmod(0o700)
        self.sha = contract.digest(self.fixture)
        self.build, (self.revision, self.pin) = next(iter(contract.PINS.items()))
        self.argv = ['server_start_contract.py', self.lab.name, '--rex', str(self.fixture), '--build', self.build,
                     '--revision', str(self.revision), '--sha256', self.pin, '--kernel', '/not-a-kernel']

    def use_fixture_socket(self):
        root = self.enterContext(socket_directory('server.sock', parent=self.root))
        self.enterContext(patch.object(Lab, 'sock', new_callable=PropertyMock, return_value=root / 'server.sock'))

    def test_exact_direct_start_and_status_commands(self):
        self.use_fixture_socket()
        prefix = ['/usr/bin/rex', '-S', f'unix://{self.lab.sock}', '--autostart=false']
        self.assertEqual(contract.command(self.lab, 'server', 'start'), prefix + ['server', 'start'])
        self.assertEqual(contract.command(self.lab, 'server', 'status', '--json'),
                         prefix + ['server', 'status', '--json'])

    def test_fixture_environment_is_allowlisted(self):
        self.lab.make()
        self.assertTrue(self.lab.dir.is_relative_to(self.root))
        host = dict.fromkeys(('HOME', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME',
                              'XDG_RUNTIME_DIR', 'REX_RUNTIME_DIR', 'PATH', 'REX_CONFIG', 'REX_SERVER', 'REX_SOCKET',
                              'REX_SESSION', 'REX_HOME', 'DBUS_SESSION_BUS_ADDRESS', 'DBUS_SYSTEM_BUS_ADDRESS',
                              'DISPLAY', 'WAYLAND_SOCKET', 'LISTEN_PID', 'LISTEN_FDS', 'LD_PRELOAD'), '/host')
        with patch.dict(os.environ, host):
            env = contract.fixture_env(self.lab)
        self.assertEqual(env, {'HOME': str(self.lab.home), 'TMPDIR': str(self.lab.dir),
                               'XDG_RUNTIME_DIR': str(self.lab.run), 'REX_RUNTIME_DIR': str(self.lab.rex_run),
                               'XDG_CONFIG_HOME': str(self.lab.dir / 'config'), 'XDG_CACHE_HOME': str(self.lab.dir / 'cache'),
                               'XDG_DATA_HOME': str(self.lab.dir / 'data'), 'XDG_STATE_HOME': str(self.lab.dir / 'state'),
                               'PATH': '/usr/bin', 'SHELL': '/bin/sh', 'LANG': 'C'})

    def test_pin_rejects_path_aliases_and_changed_bytes(self):
        with patch.object(contract, 'installed_candidates', return_value=set()):
            contract.check_pin(self.fixture, self.sha)
            with self.assertRaisesRegex(contract.Refused, 'SHA-256'):
                contract.check_pin(self.fixture, '0' * 64)
            with self.assertRaisesRegex(contract.Refused, 'absolute'):
                contract.check_pin(Path('fixture'), self.sha)
            link = self.root / 'link'
            link.symlink_to(self.fixture)
            with self.assertRaisesRegex(contract.Refused, 'without links'):
                contract.check_pin(link, self.sha)
            link.unlink()
            os.link(self.fixture, link)
            with self.assertRaisesRegex(contract.Refused, 'without hard links'):
                contract.check_pin(link, self.sha)
            link.unlink()
        with patch.object(contract, 'installed_candidates', return_value={self.fixture}):
            with self.assertRaisesRegex(contract.Refused, 'installed or PATH'):
                contract.check_pin(self.fixture, self.sha)

    def test_unknown_pin_never_dispatches(self):
        self.argv[self.argv.index('--sha256') + 1] = '0' * 64
        with (patch.object(sys, 'argv', self.argv), patch('sys.stderr'), patch.object(contract, 'check_pin') as pin,
              patch('subprocess.Popen') as spawn, patch.object(contract.signal, 'signal')):
            self.assertEqual(contract.main(), 2)
            pin.assert_not_called()
            spawn.assert_not_called()
        self.assertFalse(self.lab.dir.exists())

    def test_unsupported_vm_never_dispatches(self):
        with (patch.object(sys, 'argv', self.argv), patch('sys.stderr'), patch.object(contract, 'check_pin'),
              patch.object(contract, 'KVM', self.root / 'missing-kvm'), patch('subprocess.Popen') as spawn,
              patch.object(contract.signal, 'signal')):
            self.assertEqual(contract.main(), 2)
            spawn.assert_not_called()
        self.assertFalse(self.lab.dir.exists())

    def test_duplicate_case_never_dispatches(self):
        with (patch.object(sys, 'argv', self.argv + ['--case', 'fresh'] * 2), patch('sys.stderr'),
              patch.object(contract, 'check_pin') as pin, patch.object(contract.signal, 'signal'),
              self.assertRaises(SystemExit) as error):
            contract.main()
        self.assertEqual(error.exception.code, 2)
        pin.assert_not_called()

    def test_refuses_reserved_and_reused_roots(self):
        with (patch.object(sys, 'argv', self.argv), patch('sys.stderr'), patch.object(contract, 'check_pin'),
              patch.object(contract, 'vm_ready'), patch('subprocess.Popen') as spawn,
              patch.object(contract.signal, 'signal')):
            with self.lab.try_lock_name() as locked:
                self.assertTrue(locked)
                self.assertEqual(contract.main(), 2)
            self.assertFalse(self.lab.dir.exists())
            self.lab.make()
            self.lab.sock.write_text('previous run')
            self.assertEqual(contract.main(), 2)
            self.assertEqual(self.lab.sock.read_text(), 'previous run')
            spawn.assert_not_called()

    def test_outcomes_dont_waive_unsafe_results_or_missing_evidence(self):
        passed = {'passed': True, 'teardown': True}
        unsafe = {'passed': False, 'teardown': True}
        unavailable = {**unsafe, 'reason': 'private user manager did not start'}
        self.assertEqual(contract.outcome({'cases': {'fresh': passed}}), ('incomplete', 1))
        self.assertEqual(contract.outcome({'cases': {'systemd-service': unavailable}}), ('not-verified', 2))
        self.assertEqual(contract.outcome({'cases': {'bound-after-check': unsafe, 'systemd-service': unavailable}}),
                         ('unqualified', 1))
        self.assertEqual(contract.outcome({'cases': dict.fromkeys(contract.CASES, passed)}), ('passed', 0))

    def test_activation_checks_for_a_server_before_probing_the_socket(self):
        self.lab.make()
        exercise = contract.Exercise(self.lab, {})
        with (patch.object(exercise, 'absent'), patch.object(exercise, 'service'),
              patch.object(exercise, 'cli', return_value=(0, b'')),
              patch.object(contract, 'inode', return_value=11),
              patch.object(contract, 'fixture_processes', return_value={}),
              patch.object(contract.time, 'monotonic', side_effect=[0, 0, 9]), patch.object(contract.time, 'sleep'),
              patch.object(exercise, 'snapshot', return_value={'inode': 11, 'pid': 42, 'start_ticks': 5}) as snapshot):
            with self.assertRaisesRegex(contract.ContractViolation, 'before the status check'):
                exercise.activation()
            snapshot.assert_not_called()

    def test_activation_waits_for_the_manager_and_requires_a_successful_start(self):
        self.lab.make()
        exercise = contract.Exercise(self.lab, {})
        for code in (0, 1):
            with (self.subTest(code=code), patch.object(exercise, 'absent'), patch.object(exercise, 'service'),
                  patch.object(exercise, 'cli', return_value=(code, b'')), patch.object(contract, 'inode', return_value=11),
                  patch.object(contract, 'fixture_processes', side_effect=[{}, {42: 5}, {42: 5}]),
                  patch.object(exercise, 'is_managed', side_effect=[False, True]), patch.object(contract.time, 'sleep'),
                  patch.object(exercise, 'snapshot', return_value={'inode': 11, 'pid': 42, 'start_ticks': 5})):
                self.assertEqual(exercise.activation()['passed'], code == 0)

    def test_lost_seeded_session_and_process_fail_the_contract(self):
        self.lab.make()
        exercise = contract.Exercise(self.lab, {'revision': 24, 'cap': None})
        status = {'pid': 42, 'listeners': [{'endpoint': exercise.uri}]}
        raw = {'pid': 42, 'config': {'generation': 1}}
        session = {'session_id': 'seed', 'label': 'sentinel'}
        with (patch.object(exercise, 'absent'), patch.object(exercise, 'ready'),
              patch.object(exercise, 'spawn', return_value=Mock(pid=42)),
              patch.object(exercise, 'status', return_value=status), patch.object(exercise, 'snapshot', return_value=status),
              patch.object(exercise, 'query', side_effect=[session, {'sessions': [session]}, {'sessions': []}]),
              patch.object(exercise, 'cli', return_value=(0, b'')),
              patch.object(contract, 'control_status', return_value=(24, raw)),
              patch.object(contract, 'fixture_processes', side_effect=[{55: 1}, {55: 1}, {}])):
            result = exercise.existing('foreground-ready')
        self.assertFalse(result['unchanged']['sessions'])
        self.assertFalse(result['unchanged']['sentinel_process'])
        self.assertEqual(contract.outcome({'cases': {'foreground-ready': result}}), ('unqualified', 1))

    def test_capped_status_requires_a_shared_revision_and_a_successful_reply(self):
        headers = (b'HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Protocol: rex.control.v1\r\n'
                   b'Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n')

        def frame(message):
            data = json.dumps(message, separators=(',', ':')).encode()
            return bytes([0x81, len(data)]) + data

        welcome = {'type': 'welcome', 'protocol': 'rex.control.v1', 'api_revision': 20, 'api_server_revision': 25}
        reply = {'type': 'response', 'id': 'status', 'payload': {'pid': 42}}
        for changes, response, reason in [({}, reply, None), ({'api_min_revision': 21}, reply, 'API revision'),
                                          ({}, {**reply, 'error': {'code': 'failed'}}, 'control status failed')]:
            with (self.subTest(changes=changes, response=response), patch('socket.socket') as sock,
                  patch('os.urandom', side_effect=lambda size: b'the sample nonce'[:size])):
                peer = sock.return_value.__enter__.return_value
                peer.recv.side_effect = [headers, frame({**welcome, **changes}), frame(response)]
                if reason:
                    with self.assertRaisesRegex(contract.Refused, reason):
                        contract.control_status(self.lab.sock, 20)
                else:
                    self.assertEqual(contract.control_status(self.lab.sock, 20), (20, {'pid': 42}))

    def test_starters_wait_for_every_participant_before_exec(self):
        self.lab.make()
        exercise = contract.Exercise(self.lab, {})
        marker = self.root / 'started'
        children = []
        spawn = exercise.spawn

        def fail_second_gate(*args, **kwargs):
            child = spawn('/usr/bin/false') if children else spawn(*args, **kwargs)
            children.append(child)
            self.addCleanup(child.wait, timeout=5)
            return child

        with patch.object(exercise, 'spawn', side_effect=fail_second_gate):
            with self.assertRaises(contract.Refused):
                exercise.simultaneous(['/usr/bin/touch', str(marker)], ['/usr/bin/true'])
        self.assertNotEqual(children[0].wait(timeout=5), 0)
        self.assertFalse(marker.exists())

    def test_two_starters_cannot_replace_the_first_socket(self):
        self.use_fixture_socket()
        self.lab.make()
        exercise = contract.Exercise(self.lab, {})

        def start_both(*_):
            self.lab.sock.touch()
            self.lab.sock.unlink()
            self.lab.sock.touch()
            return [Mock(**{'wait.return_value': 0}) for _ in range(2)]

        with (patch.object(exercise, 'absent'), patch.object(exercise, 'simultaneous', side_effect=start_both),
              patch.object(exercise, 'snapshot', return_value={'inode': 42})):
            result = exercise.fresh(2)
        self.assertEqual(result['pathname_events'], ['create', 'delete', 'create'])
        self.assertFalse(result['passed'])

    def test_start_must_refuse_an_unlinked_live_listener(self):
        self.use_fixture_socket()
        self.lab.make()
        exercise = contract.Exercise(self.lab, {'revision': 24, 'cap': None})
        pid, start_ticks = 42, 5

        def read_status(original, _cap):
            with socket.socket(socket.AF_UNIX) as peer:
                peer.settimeout(0.5)
                peer.connect(str(original))
            return 24, {'pid': pid}

        for mode in ('refused', 'success', 'rebound', 'owner-lost', 'process-added'):
            with self.subTest(mode=mode), socket.socket(socket.AF_UNIX) as owner:
                owner.bind(str(self.lab.sock))
                owner.listen()
                processes = {pid: start_ticks}

                def start(*_):
                    self.assertFalse(self.lab.sock.exists())
                    if mode == 'rebound':
                        with socket.socket(socket.AF_UNIX) as second:
                            second.bind(str(self.lab.sock))
                        self.lab.sock.unlink()
                    if mode == 'owner-lost':
                        owner.close()
                    if mode == 'process-added':
                        processes[43] = 6
                    return (0 if mode == 'success' else 1), b''

                with (patch.object(exercise, 'absent'), patch.object(exercise, 'ready'),
                      patch.object(exercise, 'spawn', return_value=Mock(pid=pid)),
                      patch.object(exercise, 'snapshot', return_value={'pid': pid, 'start_ticks': start_ticks}),
                      patch.object(exercise, 'cli', side_effect=start) as cli,
                      patch.object(contract, 'control_status', side_effect=read_status),
                      patch.object(contract, 'fixture_processes', return_value=processes)):
                    result = exercise.run('unlinked-listener')
                cli.assert_called_once_with('server', 'start')
                self.assertEqual(result['passed'], mode == 'refused')
                self.assertEqual(result['owner_preserved'], mode != 'owner-lost')
                self.assertEqual(result['pathname_events'], ['create', 'delete'] if mode == 'rebound' else [])

    def test_vm_command_has_no_host_shares_or_external_network(self):
        argv = contract.vm_command(Path('/kernel'), Path('/private/image'))
        options = set(arg for arg in argv if arg.startswith('-'))
        self.assertEqual(options, {'-no-user-config', '-nodefaults', '-machine', '-cpu', '-m', '-smp', '-display',
                                   '-serial', '-monitor', '-nic', '-no-reboot', '-kernel', '-initrd', '-append'})
        for key in ('-nic', '-display', '-monitor'):
            self.assertEqual(argv[argv.index(key) + 1], 'none')
        self.assertEqual(argv[argv.index('-serial') + 1], 'stdio')

    def test_runtime_preserves_the_loader_and_compat_libraries_in_the_host_layout(self):
        def tool_output(argv, **_):
            if argv[0] == '/usr/bin/python3':
                return '/usr/lib/python-test\n'
            return '\t/lib64/ld-linux-x86-64.so.2 (0x1000)\n'

        def copy_file(_source, target):
            target.touch()

        for merged in (False, True):
            with self.subTest(merged=merged):
                image = self.root / f'image-{merged}'
                image.mkdir()
                with (patch.object(Path, 'samefile', return_value=merged),
                      patch('subprocess.check_output', side_effect=tool_output),
                      patch('shutil.copytree'), patch('shutil.copyfile', side_effect=copy_file)):
                    contract.copy_runtime(image)
                lib64 = image / 'usr/lib64'
                self.assertEqual(lib64.is_symlink(), merged)
                self.assertTrue((image / 'lib64/ld-linux-x86-64.so.2').is_file())
                default_lib = image / ('usr/lib' if merged else 'usr/lib64')
                self.assertTrue((default_lib / 'libresolv.so.2').is_file())

    def test_guest_timeout_kills_and_reaps_only_its_child(self):
        self.lab.make()
        with patch('subprocess.Popen') as spawn:
            child = spawn.return_value
            child.poll.return_value = None
            with self.assertRaisesRegex(contract.Refused, 'timed out'):
                contract.run_guest(['/usr/bin/qemu-system-x86_64'], self.lab, lambda: None, timeout=0)
            child.kill.assert_called_once_with()
            child.wait.assert_called_once_with()
            self.assertTrue(spawn.call_args.kwargs['close_fds'])
            self.assertEqual(spawn.call_args.kwargs['env'], {**contract.HOST_TOOLS, 'HOME': str(self.lab.home)})

    def test_pathname_watch_detects_replacement_between_reads(self):
        def event(mask, name):
            name += b'\0' * (4 - len(name) % 4)
            return struct.pack('iIII', 1, mask, 0, len(name)) + name

        data = (event(0x100, b'server.sock') + event(0x200, b'server.sock')
                + event(0x100, b'other.sock') + event(0x100, b'server.sock'))
        with (patch('ctypes.CDLL') as libc, patch('os.read', side_effect=[data, BlockingIOError]), patch('os.close')):
            libc.return_value.inotify_init1.return_value = 7
            libc.return_value.inotify_add_watch.return_value = 1
            with contract.watch_socket(self.lab.sock) as events:
                self.assertEqual(events(), ['create', 'delete', 'create'])


class PlaceholderGuardTests(unittest.TestCase):
    def setUp(self):
        self.root = self.enterContext(socket_directory('server.sock', 'content'))
        self.path = self.root / 'server.sock'
        self.marker = self.root / 'launched'
        self.launch = ['/bin/sh', '-c', f'touch "{self.marker}"']

    def guard(self, argv=None):
        return contract.placeholder_start(self.path, argv or self.launch, dict(os.environ), timeout=5)

    def assert_refused_intact(self, identity):
        result = self.guard()
        self.assertTrue(result['refused'], result)
        self.assertFalse(self.marker.exists())
        self.assertEqual(identity(), identity.before)
        return result

    def test_unowned_path_launches_once_and_cleans_up_only_its_own_placeholder(self):
        result = self.guard()
        self.assertEqual((result['refused'], result['launcher_exit'], result['cleanup']), (False, 0, 'unlinked'))
        self.assertTrue(self.marker.exists())
        self.assertFalse(os.path.lexists(self.path))

    def test_launcher_sees_a_non_listening_socket_and_may_replace_it(self):
        replace = ('import socket, sys, os, stat; p = sys.argv[1]; '
                   'assert stat.S_ISSOCK(os.lstat(p).st_mode); s = socket.socket(socket.AF_UNIX)\n'
                   'try:\n  s.connect(p)\nexcept ConnectionRefusedError:\n  pass\nelse:\n  sys.exit(3)\n'
                   'os.unlink(p); open(p, "w").close()')
        result = self.guard([sys.executable, '-I', '-B', '-c', replace, str(self.path)])
        self.assertEqual((result['launcher_exit'], result['cleanup']), (0, 'replaced'))
        self.assertTrue(self.path.is_file())
        self.assertNotEqual(self.path.lstat().st_ino, result['placeholder_inode'])

    def test_every_existing_pathname_refuses_and_stays_intact(self):
        content = self.root / 'content'
        content.write_bytes(b'sentinel')

        def identity():
            info = self.path.lstat()
            data = os.readlink(self.path) if self.path.is_symlink() else (
                self.path.read_bytes() if self.path.is_file() else None)
            return info.st_ino, info.st_mode, data

        def check(name):
            with self.subTest(name):
                identity.before = identity()
                self.assertEqual(self.assert_refused_intact(identity)['error'], 'EADDRINUSE')

        self.path.write_bytes(b'sentinel')
        check('regular file')
        self.path.unlink()
        self.path.symlink_to(content)
        check('symlink')
        self.path.unlink()
        with socket.socket(socket.AF_UNIX) as stale:
            stale.bind(str(self.path))
        check('stale socket file')
        self.path.unlink()
        with socket.socket(socket.AF_UNIX) as bound:
            bound.bind(str(self.path))
            check('bound, not listening')
            bound.listen()
            check('live listener')
        self.assertEqual(content.read_bytes(), b'sentinel')

    def test_unlinked_live_listener_refuses_before_launch(self):
        with socket.socket(socket.AF_UNIX) as server:
            server.bind(str(self.path))
            server.listen()
            self.path.unlink()
            result = self.guard()
        self.assertEqual((result['refused'], result['error'], result['cleanup']),
                         (True, 'unlinked listener', 'unlinked'))
        self.assertFalse(self.marker.exists())
        self.assertFalse(os.path.lexists(self.path))

    def test_launcher_runs_in_home_without_activation_variables(self):
        seen = self.root / 'seen.json'
        report = ('import json, os, sys; json.dump({"cwd": os.getcwd(), '
                  '"names": sorted(k for k in os.environ if k.startswith(("LISTEN_", "NOTIFY_")))}, '
                  'open(sys.argv[1], "w"))')
        env = {'HOME': str(self.root), 'LISTEN_FDS': '1', 'LISTEN_PID': '1', 'LISTEN_FDNAMES': 'rex',
               'NOTIFY_SOCKET': '/run/example.invalid/notify'}
        result = contract.placeholder_start(self.path, [sys.executable, '-I', '-B', '-c', report, str(seen)], env,
                                            timeout=5)
        self.assertEqual(result['launcher_exit'], 0, result)
        self.assertEqual(json.loads(seen.read_text()), {'cwd': str(self.root), 'names': []})

    def test_timed_out_launcher_leaves_the_socket_its_child_made_intact(self):
        child_pid = self.root / 'child.pid'
        launcher = ('import os, socket, sys, time\n'
                    'if os.fork() == 0:\n'
                    '    os.setsid(); os.unlink(sys.argv[1]); s = socket.socket(socket.AF_UNIX)\n'
                    '    s.bind(sys.argv[1]); s.listen()\n'
                    '    open(sys.argv[2], "w").write(str(os.getpid())); time.sleep(30)\n'
                    'time.sleep(30)')
        result = contract.placeholder_start(
            self.path, [sys.executable, '-I', '-B', '-c', launcher, str(self.path), str(child_pid)],
            dict(os.environ), timeout=1)
        pid = int(child_pid.read_text())
        try:
            self.assertEqual((result['launcher_exit'], result['cleanup']), (None, 'replaced'))
            with socket.socket(socket.AF_UNIX) as probe:
                probe.connect(str(self.path))
        finally:
            os.kill(pid, 9)

    def test_cleanup_puts_back_a_socket_that_replaced_the_placeholder_mid_check(self):
        with socket.socket(socket.AF_UNIX) as placeholder, socket.socket(socket.AF_UNIX) as server:
            placeholder.bind(str(self.path))
            info = self.path.lstat()

            def replace():
                self.path.unlink()
                server.bind(str(self.path))
                server.listen()

            self.assertEqual(contract.release_placeholder(self.path, (info.st_dev, info.st_ino), replace),
                             'replaced')
            with socket.socket(socket.AF_UNIX) as probe:
                probe.connect(str(self.path))
        self.assertEqual(sorted(p.name for p in self.root.iterdir()), ['server.sock'])

    def test_unlinked_listener_bound_through_a_symlinked_folder_refuses(self):
        real = self.root / 'real'
        real.mkdir()
        (self.root / 'link').symlink_to(real)
        path = real / 'server.sock'
        with socket.socket(socket.AF_UNIX) as server:
            server.bind(str(self.root / 'link' / 'server.sock'))
            server.listen()
            path.unlink()
            self.assertEqual(contract.listen_count(path), 1)
            result = contract.placeholder_start(path, self.launch, dict(os.environ), timeout=5)
        self.assertEqual((result['refused'], result['error']), (True, 'unlinked listener'))
        self.assertFalse(self.marker.exists())
        self.assertFalse(os.path.lexists(path))

    def test_guarded_report_from_a_separate_process(self):
        report = self.root / 'report.json'
        run = subprocess.run([sys.executable, '-I', '-B', '-c', contract.GUARD_ENTRY, str(LAB_TOOLS), str(report),
                              str(self.path), *self.launch], timeout=10)
        self.assertEqual(run.returncode, 0)
        self.assertEqual(json.loads(report.read_text())['cleanup'], 'unlinked')
        self.assertTrue(self.marker.exists())

    def test_guarded_matrix_needs_stop_start(self):
        passed = {'passed': True, 'teardown': True}
        self.assertEqual(contract.outcome({'guard': 'placeholder', 'cases': dict.fromkeys(contract.CASES, passed)}),
                         ('incomplete', 1))
        self.assertEqual(contract.outcome({'guard': 'placeholder',
                                           'cases': dict.fromkeys(contract.GUARD_CASES, passed)}), ('passed', 0))
        with (patch.object(sys, 'argv', ['server_start_contract.py', 'guard', '--rex', '/fixture', '--build', 'b',
                                         '--revision', '31', '--sha256', '0' * 64, '--kernel', '/k',
                                         '--case', 'stop-start']),
              patch('sys.stderr'), self.assertRaises(SystemExit) as error):
            contract.main()
        self.assertEqual(error.exception.code, 2)
