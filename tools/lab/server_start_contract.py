#!/usr/bin/env -S python3 -I -B
"""Qualify persistent Rex startup in a fresh, diskless, offline Linux VM."""

import argparse
import base64
import errno
import hashlib
import itertools
import json
import os
import re
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
from contextlib import ExitStack, contextmanager, redirect_stdout, suppress
from pathlib import Path
from tempfile import TemporaryFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from core import Lab  # noqa: E402

REX = Path('/usr/bin/rex')
TOOLS = Path(__file__).resolve().parent
KVM = Path('/dev/kvm')
HOST_TOOLS = {'PATH': '/usr/bin:/bin', 'LANG': 'C'}
GUEST = Path('/work')
RESULT_PREFIX = 'REX-START-CONTRACT '
PINS = {
    '0.1.0-preview.25': (24, '4b44b015adaafd5086cbc189d7232a6a4e1b404df1121c3f40409ac286886f4f'),
    '0.1.0-snapshot.2683': (25, '76979b6aaf54f495a849fd5c9a8fe6095092720e4e9e7d98c1cbaf25e2fc13f3'),
    '0.1.0-snapshot.2742': (27, '9dfe0f3dbe055c0c2f3c5eb36e9a7c69041cd78cbc8d8b2ffd3209d5275510aa'),
    '0.1.0-snapshot.2819': (30, '72906ba2f74596c37aa1afec3cdd35ec44438ff9822bc77ba99bc3d98cc1e85c'),
    '1.0.1': (31, '302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f'),
    '1.0.2-preview.2': (37, 'a2b11de52d737f492dbda41db14b72021381b449f909ea7da027183aa6c10e59'),
    '1.0.2-snapshot.3099': (39, '7a9dcc66720ffabdc3a49b29678d7efdb58c659b988f030835fe8275a52e2b6f'),
}
CASES = ('fresh', 'two-cli', 'foreground-ready', 'systemd-service', 'systemd-socket', 'systemd-activation',
         'bound-after-check', 'delayed-listener', 'unlinked-listener', 'foreign-listener', 'foreground-race',
         'file', 'symlink')
# Only meaningful behind the guard: without it, a stale socket file after Stop
# is harmless, because Start replaces it.
GUARD_CASES = (*CASES, 'stop-start')
GUARDS = ('placeholder',)
SENTINEL = '87239'
GUARD_ENTRY = ('import sys; sys.path.insert(0, sys.argv[1]); import server_start_contract as c; '
               'sys.exit(c.guarded_main(sys.argv[2:]))')


class Refused(Exception):
    pass


class ContractViolation(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise Refused(reason)


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def installed_candidates():
    dirs = {'/usr/bin', '/usr/local/bin', '/bin', str(Path.home() / '.local/bin'), str(Path.home() / 'bin')}
    dirs.update(os.environ.get('PATH', '').split(os.pathsep))
    return {Path(directory) / 'rex' for directory in dirs}


def check_pin(path, sha256):
    require(path.is_absolute() and path == path.resolve(), '--rex must be an absolute path without links')
    info = path.stat()
    require(stat.S_ISREG(info.st_mode) and info.st_mode & 0o111 and info.st_nlink == 1,
            '--rex must be a dedicated executable file without hard links')
    for installed in installed_candidates():
        with suppress(FileNotFoundError, NotADirectoryError):
            require(not path.samefile(installed), '--rex must not be an installed or PATH binary')
    require(digest(path) == sha256, 'fixture SHA-256 did not match')


def command(lab, *args):
    require(lab.sock.is_absolute() and len(os.fsencode(lab.sock)) < 108, 'invalid lab socket path')
    return [str(REX), '-S', f'unix://{lab.sock}', '--autostart=false', *args]


# Activation and readiness variables belong to the caller's own launch. The
# app removes them before it runs the launcher, so the guard does too.
ACTIVATION = ('LISTEN_FDS', 'LISTEN_PID', 'LISTEN_FDNAMES', 'NOTIFY_SOCKET')
AT_FDCWD = -100
RENAME_NOREPLACE = 1
ASIDE = itertools.count()


def rename_noreplace(src, dst):
    # Imported here: ctypes keeps libffi open, which the guest descriptor
    # canary would count as a leaked descriptor.
    import ctypes

    if ctypes.CDLL(None, use_errno=True).renameat2(AT_FDCWD, os.fsencode(src), AT_FDCWD, os.fsencode(dst),
                                                   RENAME_NOREPLACE):
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err), str(src))


def release_placeholder(path, mine, race=lambda: None):
    """Remove the placeholder only if it is still at the path.

    A launcher that timed out or failed can leave a child that replaces the
    placeholder with a live server socket at any moment, so checking the
    inode and then unlinking the path could delete that socket. The
    placeholder is renamed to a sibling name nothing else uses and checked
    there. Someone else's file is renamed back without replacing anything
    that appeared meanwhile. `race` runs between the check and the rename."""
    try:
        now = path.lstat()
    except FileNotFoundError:
        return 'absent'
    if (now.st_dev, now.st_ino) != mine:
        return 'replaced'
    race()
    aside = path.with_name(f'.{path.name}.contract-{os.getpid()}-{next(ASIDE)}')
    try:
        rename_noreplace(path, aside)
    except FileNotFoundError:
        return 'absent'
    except OSError:
        return 'left'
    moved = aside.lstat()
    if (moved.st_dev, moved.st_ino) == mine:
        aside.unlink()
        return 'unlinked'
    try:
        rename_noreplace(aside, path)
    except OSError:
        return 'displaced'
    return 'replaced'


def placeholder_start(path, argv, env, timeout=15):
    """Claim the socket path with a bound, non-listening socket before Start.

    bind() without unlink fails with EADDRINUSE for any existing pathname, so
    a successful bind proves the path was unowned at that instant. The
    launcher then sees a refused connection at the path, and the only socket
    it can replace is the placeholder. A listening placeholder would answer
    the launcher's liveness probe instead.

    A server whose pathname was unlinked still listens under that name. The
    launcher would start a second server beside it, so that refuses too."""
    with socket.socket(socket.AF_UNIX) as placeholder:
        try:
            placeholder.bind(str(path))
        except OSError as err:
            return {'refused': True, 'error': errno.errorcode.get(err.errno, 'unknown')}
        info = path.lstat()
        mine = (info.st_dev, info.st_ino)
        result = {'refused': False, 'placeholder_inode': info.st_ino}
        if listen_count(path):
            result.update(refused=True, error='unlinked listener')
        else:
            env = {key: value for key, value in env.items() if key not in ACTIVATION}
            home = env.get('HOME', '')
            cwd = home if os.path.isabs(home) and os.path.isdir(home) else '/'
            try:
                result['launcher_exit'] = subprocess.run(argv, env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                                                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                                         close_fds=True, timeout=timeout).returncode
            except subprocess.TimeoutExpired:
                result['launcher_exit'] = None
        result['cleanup'] = release_placeholder(path, mine)
        return result


def guarded_main(args):
    # Runs as its own process so the gate in Exercise.simultaneous can release
    # a guarded starter exactly like a bare one.
    report, path, *argv = args
    Path(report).write_text(json.dumps(placeholder_start(Path(path), argv, dict(os.environ))))
    return 0


def fixture_env(lab):
    env = lab.env()
    keys = ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME', 'XDG_CACHE_HOME',
            'XDG_RUNTIME_DIR', 'REX_RUNTIME_DIR', 'TMPDIR')
    require(all(Path(env[key]).resolve().is_relative_to(lab.dir) for key in keys), 'invalid lab environment')
    return {**{key: env[key] for key in keys}, 'PATH': '/usr/bin', 'LANG': 'C', 'SHELL': '/bin/sh'}


def copy_runtime(root):
    # Only these trusted system tools and their libraries enter the guest. In
    # particular, never run ldd on a fixture or copy a host config directory.
    executables = ['/usr/bin/python3', '/usr/bin/mount', '/usr/bin/sh', '/usr/bin/sleep',
                   '/usr/lib/systemd/systemd', '/usr/bin/systemctl']
    executor = '/usr/lib/systemd/systemd-executor'
    if Path(executor).exists():
        executables.append(executor)

    def copy(src, dest=None):
        target = root / (dest or str(src)).lstrip('/')
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, target)
        target.chmod(0o755 if os.access(src, os.X_OK) else 0o644)

    for executable in executables:
        copy(executable)
    probe = subprocess.check_output(['/usr/bin/python3', '-I', '-B', '-c',
                                     'import sysconfig; print(sysconfig.get_path("stdlib"))'],
                                    env=HOST_TOOLS, text=True, timeout=10)
    stdlib = Path(probe.strip())
    shutil.copytree(stdlib, root / str(stdlib).lstrip('/'),
                    ignore=shutil.ignore_patterns('__pycache__', 'site-packages', 'test', 'tests', 'tkinter', 'idlelib'))
    extensions = list((stdlib / 'lib-dynload').glob('*.so'))
    merged_libs = Path('/usr/lib64').samefile('/usr/lib')
    dependencies = {f'/usr/lib64/{library}' for library in
                    ('libresolv.so.2', 'libpthread.so.0', 'libdl.so.2', 'librt.so.1')}
    for executable in [*executables, *map(str, extensions)]:
        result = subprocess.check_output(['/usr/bin/ldd', executable], env=HOST_TOOLS, text=True, timeout=10)
        # Optional Python extensions may have unavailable libraries. Any needed
        # by the runner will fail closed during guest boot, before fixture exec.
        dependencies.update(re.findall(r'^\s*(?:\S+ => )?(/\S+) \(', result, re.M))
    # Keep the guest loader's default search directory aligned with the host's.
    for path in sorted(dependencies):
        if path.startswith(('/lib64/', '/lib/')):
            path = '/usr' + path
        if merged_libs and path.startswith('/usr/lib64/'):
            path = '/usr/lib/' + path.removeprefix('/usr/lib64/')
        copy(path)
    aliases = [('bin', 'usr/bin'), ('lib64', 'usr/lib64'), ('lib', 'usr/lib'), ('var/run', '../run')]
    if merged_libs:
        aliases.append(('usr/lib64', 'lib'))
    for alias, dest in aliases:
        link = root / alias
        link.parent.mkdir(parents=True, exist_ok=True)
        link.symlink_to(dest)
    for directory in ('dev', 'proc', 'sys', 'run', 'home', 'root', 'work', 'etc', 'kit'):
        (root / directory).mkdir()
    (root / 'etc/passwd').write_text('root:x:0:0:Lab:/root:/bin/sh\n')
    (root / 'etc/group').write_text('root:x:0:\n')
    for file in ('server_start_contract.py', 'lab.py', 'core.py', 'fonts.py', 'ffmpeg_time_base.py', 'frame_changes.py', 'recording.py', 'xtest.py'):
        copy(TOOLS / file, f'/kit/{file}')
    init = root / 'init'
    init.write_text('#!/usr/bin/python3 -IB\nimport sys\nsys.path.insert(0, "/kit")\n'
                    'from server_start_contract import boot\nboot()\n')
    init.chmod(0o755)


def archive(root, path):
    names = b'\0'.join(os.fsencode(p.relative_to(root)) for p in sorted(root.rglob('*'))) + b'\0'
    with path.open('wb') as out:
        subprocess.run(['/usr/bin/cpio', '--quiet', '-o', '-0', '-H', 'newc', '--owner=0:0'],
                       cwd=root, input=names, stdout=out, env=HOST_TOOLS, check=True, timeout=30)
        # The kernel opens this before /init mounts devtmpfs. Append a second
        # newc archive so the host doesn't need mknod privileges.
        devices = (('dev/console', 0o20600, 5, 1), ('dev/null', 0o20666, 1, 3),
                   ('dev/urandom', 0o20644, 1, 9), ('TRAILER!!!', 0, 0, 0))
        for path, mode, major, minor in devices:
            name = os.fsencode(path) + b'\0'
            fields = (0, mode, 0, 0, 1, 0, 0, 0, 0, major, minor, len(name), 0)
            entry = b'070701' + b''.join(f'{value:08x}'.encode() for value in fields) + name
            out.write(entry + b'\0' * (-len(entry) % 4))


def vm_command(kernel, initrd):
    # No shares, disks, sockets, display, NIC, or user QEMU config.
    return ['/usr/bin/qemu-system-x86_64', '-no-user-config', '-nodefaults', '-machine', 'q35,accel=kvm',
            '-cpu', 'host', '-m', '768', '-smp', '2', '-display', 'none', '-serial', 'stdio', '-monitor', 'none',
            '-nic', 'none', '-no-reboot', '-kernel', str(kernel), '-initrd', str(initrd),
            '-append', 'console=ttyS0 quiet panic=1 rdinit=/init']


def vm_ready(args):
    require(sys.platform == 'linux' and os.uname().machine == 'x86_64', 'the runner needs Linux x86-64')
    require(os.geteuid() != 0, 'run qualification as an unprivileged user')
    require(KVM.exists() and os.access(KVM, os.R_OK | os.W_OK), 'the runner needs access to /dev/kvm')
    require(args.kernel.is_absolute() and args.kernel.is_file(), '--kernel must name an absolute local kernel image')
    require(Path('/usr/bin/qemu-system-x86_64').is_file(), 'the runner needs /usr/bin/qemu-system-x86_64')


def run_vm(args, lab, check_interrupt):
    root = lab.dir / 'rootfs'
    root.mkdir()
    copy_runtime(root)
    # Hash the staged bytes, not just the original pathname. The VM cannot
    # re-exec a different Rex even if the original changes after staging.
    staged = root / 'usr/bin/rex'
    shutil.copyfile(args.rex, staged)
    staged.chmod(0o755)
    require(digest(staged) == args.sha256, 'staged fixture SHA-256 did not match')
    marker = lab.dir / 'host-only'
    marker.touch()
    canary = '\0rex-start-' + os.urandom(16).hex()
    with socket.socket(socket.AF_UNIX) as host, marker.open('rb') as fd:
        host.bind(canary)
        host.listen()
        os.set_inheritable(fd.fileno(), True)
        (root / 'kit/pin.json').write_text(json.dumps({
            'build': args.build, 'sha256': args.sha256, 'revision': args.revision, 'cap': args.api_revision,
            'host_boot': Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
            'marker': str(marker), 'canary': canary, 'cases': args.case or cases(args.guard),
            'guard': args.guard,
        }))
        initrd = lab.dir / 'lab.cpio'
        archive(root, initrd)
        return run_guest(vm_command(args.kernel, initrd), lab, check_interrupt)


def run_guest(argv, lab, check_interrupt, timeout=180):
    # Reaping this Popen also ends any detached Rex, regardless of reply PIDs.
    with TemporaryFile(dir=lab.dir) as output:
        check_interrupt()
        child = subprocess.Popen(argv, env={**HOST_TOOLS, 'HOME': str(lab.home)}, stdin=subprocess.DEVNULL,
                                 stdout=output, stderr=subprocess.STDOUT, close_fds=True, start_new_session=True,
                                 cwd=lab.dir)
        try:
            deadline = time.monotonic() + timeout
            while True:
                check_interrupt()
                left = deadline - time.monotonic()
                require(left > 0, 'the isolated VM timed out')
                try:
                    code = child.wait(timeout=min(left, 0.5))
                    break
                except subprocess.TimeoutExpired:
                    continue
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
        require(code == 0, 'the isolated VM could not run')
        output.seek(0)
        for line in output:
            if line.startswith(RESULT_PREFIX.encode()):
                return json.loads(line[len(RESULT_PREFIX):])
        raise Refused('the isolated VM did not return a result')


def isolation(pin):
    require(os.getpid() == 1 and Path('/proc/1/exe').samefile('/usr/bin/python3'), 'guest PID canary failed')
    require(Path('/proc/sys/kernel/random/boot_id').read_text().strip() != pin['host_boot'], 'guest kernel canary failed')
    require(not Path(pin['marker']).exists() and not list(Path('/home').iterdir()), 'guest filesystem canary failed')
    require(not any(Path(path).exists() for path in ('/run/user', '/run/dbus', '/run/systemd/private')),
            'guest bus canary failed')
    require(not any(int(fd) > 2 and os.path.lexists(f'/proc/self/fd/{fd}')
                    for fd in os.listdir('/proc/self/fd')), 'guest descriptor canary failed')
    iface = {line.split(':', 1)[0].strip() for line in Path('/proc/net/dev').read_text().splitlines()[2:]}
    routes = Path('/proc/net/route').read_text().splitlines()
    require(iface == {'lo'} and (not routes or len(routes) == 1 and routes[0].startswith('Iface')),
            'guest network canary failed')
    with socket.socket(socket.AF_UNIX) as probe:
        try:
            probe.connect(pin['canary'])
        except ConnectionRefusedError:
            pass
        else:
            raise Refused('guest abstract socket canary failed')
    require(digest(REX) == pin['sha256'], 'guest fixture SHA-256 did not match')


def pid_stamp(pid):
    return int(Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[19])


def fixture_processes(executable, argv=None):
    found = {}
    for path in Path('/proc').iterdir():
        if not path.name.isdecimal():
            continue
        with suppress(FileNotFoundError, ProcessLookupError):
            if ((path / 'exe').samefile(executable)
                    and (argv is None or (path / 'cmdline').read_bytes().split(b'\0')[1:-1] == argv)):
                found[int(path.name)] = pid_stamp(path.name)
    return found


def file_identity(path):
    info = path.stat()
    return info.st_ino, info.st_mtime_ns, info.st_ctime_ns, digest(path)


def same_entry(name, path):
    """Whether a socket bound as `name` names the same directory entry as
    `path`. The table keeps the spelling the server bound with, so folders
    reached through a symlink or bind mount are compared by inode, as the app
    does."""
    if name == str(path):
        return True
    if not os.path.isabs(name) or os.path.basename(name) != path.name:
        return False
    try:
        bound, mine = os.stat(os.path.dirname(name)), os.stat(path.parent)
    except OSError:
        return False
    return (bound.st_dev, bound.st_ino) == (mine.st_dev, mine.st_ino)


def listen_count(path):
    return sum(line.split()[3] == '00010000' and same_entry(name[0], path)
               for line in Path('/proc/net/unix').read_text().splitlines()[1:]
               if (name := line.split(maxsplit=7)[7:]))


def inode(path):
    try:
        return path.lstat().st_ino
    except FileNotFoundError:
        return None


def eventually(predicate, reason, seconds=8, *, failure=Refused):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.05)
    raise failure(reason)


@contextmanager
def watch_socket(path):
    # A second bind can replace the pathname too quickly for stat polling.
    import ctypes

    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
    require(fd >= 0, 'could not watch the socket pathname')
    create, delete, move_from, move_to, overflow = 0x100, 0x200, 0x40, 0x80, 0x4000
    names = {create: 'create', delete: 'delete', move_from: 'move-from', move_to: 'move-to'}

    def events():
        result = []
        header = struct.Struct('iIII')
        while True:
            try:
                data = os.read(fd, 16384)
            except BlockingIOError:
                return result
            at = 0
            while at < len(data):
                _, mask, _, size = header.unpack_from(data, at)
                at += header.size
                require(not mask & overflow, 'the socket pathname watch overflowed')
                if data[at:at + size].rstrip(b'\0') == os.fsencode(path.name):
                    result.extend(name for bit, name in names.items() if mask & bit)
                at += size

    try:
        require(libc.inotify_add_watch(fd, os.fsencode(path.parent), create | delete | move_from | move_to) >= 0,
                'could not watch the socket pathname')
        yield events
    finally:
        os.close(fd)


@contextmanager
def foreign_owner(owner):
    # This speaks HTTP but not Rex. It remains available while Start probes it.
    owner.settimeout(0.1)
    owner.listen()
    done = threading.Event()
    accepted = threading.Event()

    def serve():
        while not done.is_set():
            try:
                peer, _ = owner.accept()
                with peer:
                    peer.settimeout(0.1)
                    if peer.recv(4096) == b'X':
                        accepted.set()
                    else:
                        peer.sendall(b'HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n')
            except OSError:
                pass

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        yield accepted
    finally:
        done.set()
        thread.join()


def send_marker(path, accepted):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(0.5)
        try:
            client.connect(str(path))
            client.sendall(b'X')
            return accepted.wait(0.5)
        except OSError:
            return False


class Exercise:
    def __init__(self, lab, pin):
        self.lab, self.pin = lab, pin
        self.guard = pin.get('guard')
        self.starts = 0
        self.env = fixture_env(lab)
        self.config = Path(self.env['XDG_CONFIG_HOME']) / 'rex/init.lua'
        self.config.parent.mkdir()
        self.config.write_text('-- persistent start contract sentinel\n')
        self.uri = f'unix://{lab.sock}'
        self.foreground = ['server', 'run', '--listen', self.uri]

    def spawn(self, *args, output=subprocess.DEVNULL, env=None, pass_fds=()):
        return subprocess.Popen(args, env=self.env if env is None else env, cwd=self.lab.home,
                                stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.DEVNULL,
                                close_fds=True, pass_fds=pass_fds)

    def simultaneous(self, *commands):
        # Popen returns before the interpreter reaches execv. Wait for every
        # contender to finish initialization before releasing any of them.
        gate = ('import os, sys; fd = int(sys.argv[1]); os.write(fd, b"R"); '
                'go = os.read(fd, 1); os.close(fd); '
                'os.execv(sys.argv[2], sys.argv[2:]) if go == b"X" else sys.exit(1)')
        children, gates = [], []
        with ExitStack() as stack:
            for argv in commands:
                parent, child = socket.socketpair()
                gates.append(stack.enter_context(parent))
                with child:
                    fd = child.fileno()
                    children.append(self.spawn('/usr/bin/python3', '-I', '-B', '-c', gate, str(fd),
                                               *argv, pass_fds=(fd,)))
                parent.settimeout(5)
                require(parent.recv(1) == b'R', 'a starter did not reach the gate')
            for parent in gates:
                parent.sendall(b'X')
        return children

    def invoke(self, *args, read=False, timeout=15):
        # File-backed stdout doesn't wait for EOF from a detached descendant.
        with TemporaryFile(dir=self.lab.dir) as out:
            with self.spawn(*args, output=out if read else subprocess.DEVNULL) as child:
                try:
                    code = child.wait(timeout=timeout)
                except subprocess.TimeoutExpired:
                    child.kill()
                    raise Refused('a command timed out; it was not retried') from None
                out.seek(0)
                return code, out.read(65537) if read else b''

    def cli(self, *args, read=False):
        return self.invoke(*command(self.lab, *args), read=read)

    def start_argv(self):
        """Start as Settings would run it, plus where its guard report goes."""
        start = command(self.lab, 'server', 'start')
        if not self.guard:
            return start, None
        self.starts += 1
        report = self.lab.dir / f'guard-{self.starts}.json'
        return ['/usr/bin/python3', '-I', '-B', '-c', GUARD_ENTRY, str(TOOLS), str(report), str(self.lab.sock),
                *start], report

    def start(self):
        if not self.guard:
            code, _ = self.cli('server', 'start')
            return code, None
        argv, report = self.start_argv()
        code, _ = self.invoke(*argv, timeout=20)
        return self.start_outcome(code, report)

    @staticmethod
    def start_outcome(code, report):
        # Without the guard, the launcher's exit code is the whole outcome.
        if report is None:
            return code, None
        guard = json.loads(report.read_text())
        return guard.get('launcher_exit'), guard

    def refused(self, guard):
        return self.guard is not None and guard is not None and guard['refused']

    def query(self, *args, required=True):
        split = args.index('--') if '--' in args else len(args)
        code, data = self.cli(*args[:split], '--json', *args[split:], read=True)
        if code != 0 and not required:
            return None
        require(code == 0 and 0 < len(data) <= 65536, 'a read-only Rex check did not answer')
        try:
            return json.loads(data)
        except ValueError:
            raise Refused('a read-only Rex check gave an invalid reply') from None

    def absent(self):
        require(inode(self.lab.sock) is None and not fixture_processes(REX), 'the lab socket was not fresh')
        if (self.query('server', 'status', required=False) is not None
                or inode(self.lab.sock) is not None or fixture_processes(REX)):
            raise ContractViolation('status did not leave the lab stopped')

    def status(self):
        status = self.query('server', 'status')
        require(status.get('endpoint') == self.uri and status.get('rex_version') == self.pin['build']
                and status.get('api_revision') == self.pin['revision']
                and isinstance(status.get('instance_id'), str)
                and re.fullmatch(r'[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}', status['instance_id'])
                and type(status.get('pid')) is int and status['pid'] in fixture_processes(REX),
                'the intended fixture did not answer at the lab socket')
        return status

    def snapshot(self):
        status = self.status()
        procs = fixture_processes(REX)
        bound = listen_count(self.lab.sock)
        if len(procs) != 1 or status['pid'] not in procs or bound != 1:
            raise ContractViolation('expected one Rex process and one listener at the lab socket')
        return {'pid': status['pid'], 'start_ticks': procs[status['pid']], 'instance': status['instance_id'],
                'inode': inode(self.lab.sock), 'rex_processes': len(procs), 'listeners': bound,
                'build': status['rex_version'], 'revision': status['api_revision']}

    def fresh(self, peers):
        self.absent()
        starts = [self.start_argv() for _ in range(peers)]
        with watch_socket(self.lab.sock) as events:
            argvs = [argv for argv, _ in starts]
            starters = self.simultaneous(*argvs) if peers == 2 else [self.spawn(*argvs[0])]
            outcomes = [self.start_outcome(child.wait(timeout=20), report)
                        for child, (_, report) in zip(starters, starts)]
            codes = [code for code, _ in outcomes]
            guards = [guard for _, guard in outcomes]
            launched = [code for code, guard in outcomes if not self.refused(guard)]
            if not launched or launched != [0] * len(launched):
                return {'passed': False, 'start_exits': codes, 'guard': guards}
            before = self.snapshot()
            after = self.snapshot()
            path_changes = events()
        if self.guard:
            # The launcher replaces the placeholder; nothing else may appear.
            placeholders = {guard['placeholder_inode'] for guard in guards if not guard['refused']}
            path_ok = (path_changes[:1] == ['create'] and before['inode'] not in placeholders
                       and all(guard['refused'] or guard['cleanup'] == 'replaced' for guard in guards))
        else:
            path_ok = path_changes == ['create']
        result = {'passed': before == after and path_ok, 'start_exits': codes,
                  'after_launchers_exit': before, 'refresh_same': before == after, 'pathname_events': path_changes}
        return {**result, 'guard': guards} if self.guard else result

    def ready(self):
        return eventually(lambda: listen_count(self.lab.sock) == 1, 'the fixture listener did not appear')

    def service(self, activated):
        # This manager belongs to the guest. Its units have no install/reload
        # path and are written before it boots, never by the Start command.
        parts = GUEST / 'units'
        shutil.rmtree(parts, ignore_errors=True)
        parts.mkdir()
        for name in ('default.target', 'basic.target', 'shutdown.target', 'sockets.target', 'paths.target',
                     'timers.target', 'sysinit.target', 'exit.target'):
            (parts / name).write_text('[Unit]\nDescription=Private user manager target\n')
        listen = [] if activated else ['--listen', self.uri]
        service = parts / 'fixture.service'
        service.write_text('[Unit]\nDescription=Rex fixture\nDefaultDependencies=no\n[Service]\n'
                           f'ExecStart={REX} server run {" ".join(listen)}\n')
        unit = parts / 'fixture.socket'
        if activated:
            unit.write_text('[Unit]\nDescription=Rex fixture socket\nDefaultDependencies=no\n[Socket]\n'
                            f'ListenStream={self.lab.sock}\nSocketMode=0600\n')
        env = {**self.env, 'SYSTEMD_UNIT_PATH': str(parts), 'SYSTEMD_LOG_TARGET': 'console'}
        manager = self.spawn('/usr/lib/systemd/systemd', '--user', env=env)
        private = self.lab.run / 'systemd/private'
        eventually(lambda: private.is_socket() and manager.poll() is None, 'private user manager did not start')
        self.unit_paths = [service, *([unit] if activated else [])]
        self.unit_names = [path.name for path in self.unit_paths]
        self.systemctl('start', 'fixture.socket' if activated else 'fixture.service')
        if activated:
            self.ready()
            require(not fixture_processes(REX), 'socket fixture started before any client connected')

    def is_managed(self, pid):
        unit = self.systemctl('show', '--property=ActiveState,MainPID', 'fixture.service').splitlines()
        return f'MainPID={pid}'.encode() in unit and b'ActiveState=active' in unit

    def activation(self):
        self.absent()
        self.service(activated=True)
        before = inode(self.lab.sock)
        code, guard = self.start()
        if self.guard:
            # The idle unit's socket occupies the path, so the guard must refuse
            # without connecting, which would activate the service.
            time.sleep(0.5)
            processes = fixture_processes(REX)
            return {'passed': self.refused(guard) and inode(self.lab.sock) == before and not processes
                    and listen_count(self.lab.sock) == 1, 'guard': guard, 'inode_before': before,
                    'inode_after': inode(self.lab.sock), 'rex_processes': len(processes)}
        # The manager can still be starting the service after the CLI exits.
        # Only observe the manager and /proc until it owns the Rex process.
        def active_service():
            processes = fixture_processes(REX)
            if len(processes) > 1:
                raise ContractViolation('Start left multiple Rex processes before the status check')
            return processes if processes and self.is_managed(next(iter(processes))) else None

        processes = eventually(active_service, 'Start did not activate its service before the status check',
                               failure=ContractViolation)
        pid, = processes
        after = self.snapshot()
        same = (before, pid, processes[pid]) == (after['inode'], after['pid'], after['start_ticks'])
        return {'passed': code == 0 and same, 'start_exit': code, 'inode_before': before, 'server': after}

    def systemctl(self, *args):
        code, data = self.invoke('/usr/bin/systemctl', '--user', *args, read=True)
        require(code == 0, 'private user manager command failed')
        return data

    def existing_state(self, managed):
        status = self.status()
        # Read the API reply directly: the CLI's formatted status omits config.
        _, raw = control_status(self.lab.sock, self.pin['cap'] or self.pin['revision'])
        config = raw.get('config')
        require(isinstance(config, dict) and type(config.get('generation')) is int,
                'the server did not report its config generation')
        require(status.get('listeners') and raw.get('pid') == status['pid'], 'the server did not report listener state')
        sentinels = fixture_processes(Path('/usr/bin/sleep'), [SENTINEL.encode()])
        sessions = self.query('session', 'list')['sessions']
        result = {'server': self.snapshot(), 'sessions': sessions, 'sentinel_process': sentinels,
                  'config': config, 'listeners': status['listeners'],
                  'files': [file_identity(path) for path in [self.config, *(self.unit_paths if managed else [])]]}
        if managed:
            require(self.is_managed(status['pid']), 'the ready server is not owned by the private user manager')
            result['units'] = self.systemctl('show', '--property=ActiveState,MainPID,InvocationID', *self.unit_names)
        return result

    def existing(self, mode):
        self.absent()
        managed = mode.startswith('systemd-')
        foreground = None
        if managed:
            self.service(mode == 'systemd-socket')
        else:
            foreground = self.spawn(str(REX), *self.foreground)
        self.ready()
        sentinel_id = self.query('new', 'sentinel', '--shell', 'none', '--', '/usr/bin/sleep', SENTINEL)['session_id']
        eventually(lambda: fixture_processes(Path('/usr/bin/sleep'), [SENTINEL.encode()]),
                   'the sentinel process did not start')
        before = self.existing_state(managed)
        require(len(before['sentinel_process']) == 1 and
                any(s['session_id'] == sentinel_id and s['label'] == 'sentinel' for s in before['sessions']),
                'the sentinel was not ready before Start')
        require(foreground is None or before['server']['pid'] == foreground.pid,
                'the ready server is not the independent foreground fixture')
        code, guard = self.start()
        after = self.existing_state(managed)
        unchanged = {key: before[key] == after[key] for key in before}
        result = {'passed': all(unchanged.values()) and (not self.guard or self.refused(guard)), 'start_exit': code,
                  'before': before['server'], 'after': after['server'],
                  'config_generation': before['config']['generation'], 'unchanged': unchanged}
        return {**result, 'guard': guard} if self.guard else result

    def occupied(self, mode):
        self.absent()
        with watch_socket(self.lab.sock) as events:
            return self.occupied_at_path(mode, events)

    def occupied_at_path(self, mode, events):
        path = self.lab.sock
        if mode in ('file', 'symlink'):
            marker = self.lab.dir / 'content'
            marker.write_bytes(b'sentinel')
            if mode == 'file':
                path.write_bytes(b'sentinel')
            else:
                path.symlink_to(marker)
            before = inode(path)
            events()  # Discard the initial fixture creation.
            code, guard = self.start()
            same = inode(path) == before
            preserved = marker.read_bytes() == b'sentinel' and same and (
                path.read_bytes() == b'sentinel' if mode == 'file' else path.readlink() == marker)
            return self.collision(code, before, preserved, 0, events(), guard)
        with socket.socket(socket.AF_UNIX) as owner:
            owner.bind(str(path))
            before = inode(path)
            events()
            starter = guard = None
            if mode == 'bound-after-check':
                code, guard = self.start()
            elif mode == 'delayed-listener':
                argv, report = self.start_argv()
                starter = self.spawn(*argv)
                time.sleep(0.2)
            with foreign_owner(owner) as accepted:
                if starter:
                    code, guard = self.start_outcome(starter.wait(timeout=20), report)
                elif mode == 'foreign-listener':
                    code, guard = self.start()
                # The original owner has to accept a fresh connection at the
                # pathname, not a connection queued before Start could replace it.
                preserved = send_marker(path, accepted)
                return self.collision(code, before, preserved, 1, events(), guard)

    def collision(self, code, before, preserved, expected_listeners, path_changes, guard=None):
        count = len(fixture_processes(REX))
        listeners = listen_count(self.lab.sock)
        after = inode(self.lab.sock)
        result = {'passed': not path_changes and before == after and preserved and count == 0
                  and listeners == expected_listeners and (not self.guard or self.refused(guard)), 'start_exit': code,
                  'inode_before': before, 'inode_after': after, 'owner_preserved': preserved, 'rex_processes': count,
                  'listeners': listeners, 'pathname_events': path_changes}
        return {**result, 'guard': guard} if self.guard else result

    def unlinked_listener(self):
        self.absent()
        foreground = self.spawn(str(REX), *self.foreground)
        self.ready()
        before = self.snapshot()
        require(before['pid'] == foreground.pid, 'the ready server is not the independent foreground fixture')
        path = self.lab.sock
        cap = self.pin['cap'] or self.pin['revision']
        # Keep the original socket reachable for the lab's status checks after
        # unlinking it. The launcher gets only the ordinary pathname.
        fd = os.open(path, os.O_PATH | os.O_CLOEXEC)
        try:
            original = Path(f'/proc/self/fd/{fd}')
            path.unlink()
            _, status = control_status(original, cap)
            require(status.get('pid') == foreground.pid and inode(path) is None,
                    'the original listener did not survive unlinking')
            with watch_socket(path) as events:
                code, guard = self.start()
                try:
                    _, status = control_status(original, cap)
                    original_answered = status.get('pid') == foreground.pid
                except (OSError, Refused, ValueError):
                    original_answered = False
                processes = fixture_processes(REX)
                listeners = listen_count(path)
                after = inode(path)
                path_changes = events()
        finally:
            os.close(fd)
        original_preserved = original_answered and processes.get(foreground.pid) == before['start_ticks']
        common = original_preserved and len(processes) == listeners == 1 and after is None
        if self.guard:
            # The placeholder is the only socket allowed at the path: one create
            # by the guard, then its cleanup renames it aside.
            return {'passed': common and path_changes == ['create', 'move-from'], 'start_exit': code, 'guard': guard,
                    'owner_preserved': original_preserved, 'inode_after': after, 'rex_processes': len(processes),
                    'listeners': listeners, 'pathname_events': path_changes}
        return {'passed': code > 0 and common and not path_changes, 'start_exit': code,
                'owner_preserved': original_preserved, 'inode_after': after, 'rex_processes': len(processes),
                'listeners': listeners, 'pathname_events': path_changes}

    def race(self):
        self.absent()
        argv, report = self.start_argv()
        with watch_socket(self.lab.sock) as events:
            foreground, starter = self.simultaneous([str(REX), *self.foreground], argv)
            code, guard = self.start_outcome(starter.wait(timeout=20), report)
            self.ready()
            if self.status()['pid'] != foreground.pid:
                # A losing foreground launch can still be exiting when Start returns.
                foreground.wait(timeout=15)
            info = self.snapshot()
            path_changes = events()
        foreground_exit = foreground.poll()
        winner = 'foreground' if info['pid'] == foreground.pid else 'cli'
        consistent = (foreground_exit is None if winner == 'foreground'
                      else foreground_exit is not None and foreground_exit >= 0 and code == 0)
        result = {'pathname_events': path_changes, 'start_exit': code, 'foreground_exit': foreground_exit,
                  'winner': winner, 'server': info}
        if self.guard:
            # A foreground server that wins the race may replace the placeholder,
            # as it would any socket that refuses connections.
            allowed = (['create'], ['create', 'delete', 'create'])
            return {**result, 'guard': guard, 'passed': consistent and path_changes in allowed
                    and (self.refused(guard) or guard['cleanup'] == 'replaced')}
        return {**result, 'passed': consistent and path_changes == ['create']}

    def stop_start(self):
        # Settings can only start again if a clean Stop removes the socket path.
        self.absent()
        first_code, first = self.start()
        require(first_code == 0 and not self.refused(first), 'the first guarded Start did not launch')
        before = self.snapshot()
        code, _ = self.cli('server', 'stop')
        eventually(lambda: not fixture_processes(REX), 'the server did not exit after Stop', failure=ContractViolation)
        removed = inode(self.lab.sock) is None
        second_code, second = self.start()
        result = {'stop_exit': code, 'socket_removed_by_stop': removed, 'first': first, 'second': second,
                  'second_exit': second_code}
        if not removed:
            return {**result, 'passed': False}
        after = self.snapshot()
        return {**result, 'passed': second_code == 0 and not self.refused(second) and after['pid'] != before['pid'],
                'server': after}

    def run(self, name):
        if name in ('fresh', 'two-cli'):
            result = self.fresh(1 if name == 'fresh' else 2)
            if result['passed'] and self.pin['cap']:
                revision, info = control_status(self.lab.sock, self.pin['cap'])
                require(info['pid'] == result['after_launchers_exit']['pid'], 'capped client saw a different server')
                result['negotiated_revision'] = revision
            return result
        if name == 'foreground-race':
            return self.race()
        if name == 'unlinked-listener':
            return self.unlinked_listener()
        if name == 'stop-start':
            return self.stop_start()
        if name == 'systemd-activation':
            return self.activation()
        if name in ('foreground-ready', 'systemd-service', 'systemd-socket'):
            return self.existing(name)
        return self.occupied(name)


def control_status(path, cap):
    # Only the bounded, read-only WebSocket exchange needed for a revision
    # check and the raw status fields not printed by the CLI.
    key = base64.b64encode(os.urandom(16))
    expected = base64.b64encode(hashlib.sha1(key + b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest())
    deadline = time.monotonic() + 3
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(3)
        peer.connect(str(path))
        peer.sendall(b'GET /api/control HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\n'
                     b'Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: rex.control.v1\r\n'
                     b'Sec-WebSocket-Key: ' + key + b'\r\n\r\n')
        buffer = bytearray()

        def receive():
            left = deadline - time.monotonic()
            require(left > 0, 'control status timed out')
            peer.settimeout(left)
            chunk = peer.recv(4096)
            require(chunk, 'control status closed early')
            buffer.extend(chunk)

        def take(size):
            require(size <= 65536, 'control status message was too large')
            while len(buffer) < size:
                receive()
            value = bytes(buffer[:size])
            del buffer[:size]
            return value

        while b'\r\n\r\n' not in buffer:
            require(len(buffer) < 8192, 'control status headers were too large')
            receive()
        end = buffer.index(b'\r\n\r\n')
        header = take(end + 4).split(b'\r\n')
        fields = {key.lower(): value.strip() for key, value in (line.split(b':', 1) for line in header[1:] if line)}
        require(header[0].split()[1:2] == [b'101'] and fields.get(b'sec-websocket-accept') == expected
                and fields.get(b'sec-websocket-protocol') == b'rex.control.v1', 'control status upgrade failed')

        def send(message):
            data = json.dumps(message, separators=(',', ':')).encode()
            mask = os.urandom(4)
            size = bytes([0x80 | len(data)]) if len(data) < 126 else b'\xfe' + len(data).to_bytes(2, 'big')
            peer.sendall(b'\x81' + size + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

        def read():
            kind, size = take(2)
            require(kind == 0x81 and size < 128, 'control status did not return a text message')
            if size >= 126:
                size = int.from_bytes(take(2 if size == 126 else 8), 'big')
            return json.loads(take(size))

        send({'type': 'hello', 'api_min_revision': 20, 'api_revision': cap,
              'client': {'kind': 'other', 'platform': 'linux', 'name': 'startup-lab', 'version': '0.1.0'}})
        welcome = read()
        require(isinstance(welcome, dict) and welcome.get('type') == 'welcome'
                and welcome.get('protocol') == 'rex.control.v1', 'control status did not receive a welcome')
        minimum, maximum = welcome.get('api_min_revision', 0), welcome.get('api_server_revision')
        require(type(minimum) is int and type(maximum) is int and 0 <= minimum <= cap <= maximum
                and type(welcome.get('api_revision')) is int and welcome['api_revision'] == cap,
                'control status negotiated a different API revision')
        send({'type': 'request', 'id': 'status', 'method': 'server.status', 'payload': {}})
        for _ in range(16):
            reply = read()
            if reply.get('type') == 'response' and reply.get('id') == 'status':
                require(reply.get('error') is None and isinstance(reply.get('payload'), dict), 'control status failed')
                return cap, reply['payload']
        raise Refused('control status did not answer')


def clean_guest(lab):
    # PID 1 owns this VM. Reap even detached children and use pidfds to avoid
    # signalling a reused PID. No PID reported by Rex grants ownership.
    deadline = time.monotonic() + 4
    while True:
        pids = []
        for path in Path('/proc').iterdir():
            if path.name.isdecimal() and int(path.name) > 1:
                with suppress(FileNotFoundError, ProcessLookupError):
                    flags = int((path / 'stat').read_text().rsplit(')', 1)[1].split()[6])
                    if not flags & 0x00200000:  # PF_KTHREAD
                        pids.append(int(path.name))
        if not pids:
            break
        for pid in pids:
            with suppress(ProcessLookupError):
                fd = os.pidfd_open(pid)
                try:
                    signal.pidfd_send_signal(fd, signal.SIGKILL)
                finally:
                    os.close(fd)
        while True:
            try:
                reaped, _ = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                break
            if not reaped:
                break
        require(time.monotonic() < deadline, 'guest processes did not exit during teardown')
        time.sleep(0.01)
    from lab import _down, check

    require(_down(lab) == 0 and check(lab) == 0, 'lab down/check found leftovers')
    shutil.rmtree(lab.dir)


def case_result(lab, pin, name):
    with lab.try_lock_name() as locked:
        require(locked and not os.path.lexists(lab.dir), 'guest lab root was not fresh')
        lab.make()
        try:
            try:
                result = Exercise(lab, pin).run(name)
            except ContractViolation as err:
                result = {'passed': False, 'violation': str(err)}
            except Refused as err:
                result = {'passed': False, 'reason': str(err)}
            except subprocess.TimeoutExpired:
                result = {'passed': False, 'reason': 'a command timed out; it was not retried'}
            except (OSError, ValueError, KeyError, TypeError):
                result = {'passed': False, 'reason': 'the lab could not verify the case'}
        finally:
            clean_guest(lab)
        return {**result, 'teardown': True}


def boot():
    if os.getpid() != 1 or not Path('/kit/pin.json').is_file():
        return
    report = {}
    isolated = False
    try:
        os.environ.clear()
        os.environ.update(HOST_TOOLS, HOME='/root', TMPDIR=str(GUEST))
        for filesystem, target in (('proc', '/proc'), ('sysfs', '/sys'), ('devtmpfs', '/dev'), ('tmpfs', '/run'),
                                   ('cgroup2', '/sys/fs/cgroup'), ('devpts', '/dev/pts')):
            Path(target).mkdir(exist_ok=True)
            subprocess.run(['/usr/bin/mount', '-t', filesystem, filesystem, target], check=True,
                           env=HOST_TOOLS, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=4)
        pin = json.loads(Path('/kit/pin.json').read_text())
        isolation(pin)
        isolated = True
        Path('/run/systemd/system').mkdir(parents=True)  # sd_booted() marker for this VM only.
        version_lab = Lab('version')
        with version_lab.try_lock_name() as locked:
            require(locked and not os.path.lexists(version_lab.dir), 'guest lab root was not fresh')
            version_lab.make()
            try:
                version = Exercise(version_lab, pin).query('version')
                require(version.get('rex_version') == pin['build'] and version.get('api_revision') == pin['revision'],
                        'the fixture did not match the expected build and API revision')
            finally:
                clean_guest(version_lab)
        report.update(isolation=True, build=pin['build'], sha256=pin['sha256'], revision=pin['revision'],
                      api_revision_cap=pin['cap'], guard=pin.get('guard'), cases={})
        for name in pin['cases']:
            report['cases'][name] = case_result(Lab(name), pin, name)
    except Refused as err:
        report['refused'] = str(err)
    except (OSError, subprocess.SubprocessError, ValueError, KeyError):
        report['refused'] = 'could not prepare or run the isolated guest'
    print(RESULT_PREFIX + json.dumps(report, separators=(',', ':')), flush=True)
    # Exiting PID 1 also halts this no-reboot VM, but a clean power-off makes
    # the guest result independent of kernel panic/reboot timing.
    if isolated:
        import ctypes

        ctypes.CDLL(None).reboot(0x4321fedc)
    os._exit(1)


def parser():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('name')
    p.add_argument('--rex', type=Path, required=True)
    p.add_argument('--build', required=True)
    p.add_argument('--sha256', required=True)
    p.add_argument('--revision', type=int, required=True, help='expected fixture API revision')
    p.add_argument('--api-revision', type=int,
                   help='cap the API revision for direct status probes, including those on the fresh socket '
                        'and the unlinked listener')
    p.add_argument('--kernel', type=Path, required=True, help='trusted local x86-64 Linux kernel with initramfs support')
    p.add_argument('--case', action='append', choices=GUARD_CASES,
                   help='diagnose one or more cases without qualifying the pin')
    p.add_argument('--guard', choices=GUARDS,
                   help='claim the socket path with a non-listening placeholder before each Start, as Settings does')
    return p


def cases(guard):
    return GUARD_CASES if guard else CASES


def outcome(report):
    results = report.get('cases', {})
    if any(not case['passed'] and 'reason' not in case for case in results.values()):
        return 'unqualified', 1
    if 'refused' in report or any('reason' in case or not case['teardown'] for case in results.values()):
        return 'not-verified', 2
    if set(results) != set(cases(report.get('guard'))):
        return 'incomplete', 1
    return 'passed', 0


def main():
    from lab import _down, check

    p = parser()
    args = p.parse_args()
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,39}', args.name):
        p.error('choose a lab name containing lowercase letters, numbers or hyphens')
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9.-]{0,63}', args.build) or not re.fullmatch(r'[a-f0-9]{64}', args.sha256):
        p.error('supply an exact --build and a 64-digit lowercase --sha256')
    if not 20 <= (args.api_revision if args.api_revision is not None else args.revision) <= args.revision:
        p.error('use an API revision from r20 through the fixture revision')
    if args.case and len(set(args.case)) != len(args.case):
        p.error('specify each case only once')
    if args.case and not set(args.case) <= set(cases(args.guard)):
        p.error('stop-start needs --guard')

    cancelled = False

    def interrupted(_sig, _frame):
        # Let process creation and teardown finish registering their resources.
        nonlocal cancelled
        cancelled = True

    def check_interrupt():
        require(not cancelled, 'qualification interrupted')

    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, interrupted)
    try:
        require(PINS.get(args.build) == (args.revision, args.sha256), 'the build, revision and hash do not match a fixture pin')
        check_pin(args.rex, args.sha256)
        vm_ready(args)
        lab = Lab(args.name)
        with lab.try_lock_name() as locked:
            require(locked and not os.path.lexists(lab.dir), 'choose a fresh, unreserved lab name')
            lab.dir.mkdir(mode=0o700)
            try:
                lab.make()
                report = run_vm(args, lab, check_interrupt)
                check_interrupt()
            finally:
                try:
                    with redirect_stdout(sys.stderr):
                        require(_down(lab) == 0 and check(lab) == 0, 'host lab down/check found leftovers')
                finally:
                    shutil.rmtree(lab.dir)
    except Refused as err:
        print(f'Qualification did not run: {err}.', file=sys.stderr)
        return 2
    except (OSError, subprocess.SubprocessError, ValueError):
        print('Qualification could not finish. Check the local fixture and VM requirements.', file=sys.stderr)
        return 2
    report['result'], code = outcome(report)
    report['host_teardown'] = True
    print(json.dumps(report, indent=2))
    return code


if __name__ == '__main__':
    sys.exit(main())
