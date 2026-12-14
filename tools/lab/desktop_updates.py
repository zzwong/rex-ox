#!/usr/bin/env python3
"""Exercise the installed desktop updater on a disposable display."""

import argparse
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / 'tools/lab'), str(ROOT / 'scripts')]

from core import Lab, is_installed_rex, prepare_private_directory, scratch_root
from lab import backend, check, down, gui_start, rex_command, server_start, x11_start
from release_payload import CLIENTS, DESKTOP, FILES
from smoke import BoundsFile
from update_feed import PORT, Feed

BASE, UPDATE, INTERRUPTED = '9.0.1', '9.0.2', '9.0.3'
SERVER_SHA256 = '302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f'
TOOLS = ('awk cat chmod cmp find findmnt flock getconf grep gzip head id install jq ln mkdir mktemp '
         'mv python3 readlink realpath rm rmdir sha256sum sort stat sync tail tar uname').split()


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def publish(root, version, arch, binaries=None):
    """Use version-only stand-ins for selection and interrupted transfers."""
    sums = {'x86_64': 'SHA256SUMS', 'aarch64': 'SHA256SUMS-aarch64'}[arch]
    directory = root / version
    directory.mkdir()
    stem = f'rex-ox-{version}-linux-{arch}'
    package = directory / f'{stem}.tar.gz'
    with tarfile.open(package, 'w:gz', compresslevel=1) as archive:
        for name in sorted(FILES):
            member = tarfile.TarInfo(f'{stem}/{name}')
            body = b'Lab Alpha\n'
            if name == DESKTOP:
                body = b'[Desktop Entry]\nName=Lab Alpha\nExec=rex-gui\n'
            if name in CLIENTS:
                member.mode = 0o755
                client = Path(name).name
                if binaries:
                    with (binaries / client).open('rb') as stream:
                        member.size = os.fstat(stream.fileno()).st_size
                        archive.addfile(member, stream)
                    continue
                body = f'#!/bin/sh\n[ "$1" = --version ] || exit 42\necho "{client} {version}"\n'.encode()
            member.size = len(body)
            archive.addfile(member, BytesIO(body))
    checksum = digest(package)
    (directory / sums).write_text(f'{checksum} *{package.name}\n')
    assets = [dict(kind='tar', name=package.name, sha256=checksum, min_glibc='2.34')]
    # The installer requires both entries for modern ARM releases, even in tarball mode.
    if arch == 'aarch64':
        assets.append(dict(kind='rpm', name=f'rex-ox-{version}-1.aarch64.rpm'))
    manifest = directory / f'{stem}.manifest-v1.json'
    manifest.write_text(json.dumps(dict(schema=1, product='rex-ox', version=version, arch=arch, assets=assets)))
    return {p.name: p for p in (manifest, directory / sums, package)}


def installer_tools(directory, feed):
    directory.mkdir()
    for name in TOOLS:
        (directory / name).symlink_to(Path('/usr/bin') / name)
    feed.install_curl(directory)
    return directory


def install(env, *args, failure=None):
    result = subprocess.run(['/bin/sh', ROOT / 'scripts/install.sh', *args], cwd=env['HOME'], env=env,
                            capture_output=True, text=True, timeout=90)
    if failure:
        require(result.returncode != 0 and failure in result.stderr, result.stderr)
    else:
        require(result.returncode == 0, result.stderr)


def selected(env, version, previous=None):
    store = Path(env['XDG_DATA_HOME']) / '.rex-ox-installer-v1'
    current = store / 'current'
    link = current / '.previous'
    target = current.readlink()
    saved = link.readlink() if link.is_symlink() else None
    require(saved == previous and (saved is not None or not link.exists()), 'wrong rollback record')
    versions = []
    for name in sorted(CLIENTS):
        binary = Path(env['HOME']) / '.local' / name
        require(binary.samefile(current / name), 'client does not follow current')
        output = subprocess.check_output([binary, '--version'], text=True, env=env, timeout=10).strip()
        require(output.split()[:2] == [binary.name, version], 'unexpected client version')
        versions.append(output)
    print(json.dumps(dict(current=str(target), previous=str(saved) if saved else None, versions=versions)), flush=True)
    return target


def manual_update(lab, feed, tools, assets):
    feed.expect(UPDATE, {}, listing=True)
    gui = lab.home / '.local/bin/rex-gui'
    gui_start(lab, str(gui), 'alpha', False, '{"check_for_updates_automatically":true,"download_updates_automatically":false}', False, 'off',
              bounds=True, gui_path=tools)
    pid = lab.load()['procs']['gui']['pid']
    bounds = BoundsFile(lab.dir / 'bounds.jsonl')
    with backend(lab) as display:
        workspace = display.wait_for_window('Rex Ox', pid)
        x, y = display.window_place(workspace)
        dx, dy = bounds.wait_for('update-notice-install', timeout=60).center
        feed.finish()
        # About shares the notice's recent listing. No installer request
        # (including a second lookup of latest) is expected before consent.
        display.run([f'move:{x+dx},{y+dy}', 'click'])
        about = display.wait_for_window('About Rex Ox', pid)
        display.activate(about)
        bounds.wait_for('about-install-update', timeout=20)
        feed.finish()
        display.run(['tab'])
        feed.expect(UPDATE, assets, hold=True)
        display.run(['enter'])
        require(feed.held.wait(15), 'About did not request the tagged archive')
        selected(lab.env(PATH=tools), BASE)
        feed.release.set()
        bounds.wait_for('about-previous-version', timeout=90)
    feed.finish()
    lab.stop('gui')


def exercise(lab):
    arch = os.uname().machine
    server_start(lab, '/fixture/rex')
    subprocess.run(rex_command(lab, ['new', 'alpha', '-c', str(lab.home), '--', '/bin/sh', '-i']),
                   env=lab.env(), check=True, timeout=15, stdout=subprocess.DEVNULL)
    x11_start(lab, None, '1280x800')
    with Feed(PORT) as feed:
        tools = installer_tools(lab.dir / 'tools', feed)
        env = lab.env(PATH=tools)
        feed.expect(BASE, publish(lab.dir, BASE, arch, Path('/fixture') / BASE))
        install(env, '--tarball', '--version', 'v' + BASE)
        feed.finish()
        first = selected(env, BASE)
        manual_update(lab, feed, tools, publish(lab.dir, UPDATE, arch, Path('/fixture') / UPDATE))
        second = selected(env, UPDATE, first)
        require(second != first, 'current did not change')
        gui_start(lab, str(lab.home / '.local/bin/rex-gui'), None, False, None, True, 'off', gui_path=tools)
        require(lab.running('gui'), 'updated client quit before showing a workspace')
        print(json.dumps(dict(launch=UPDATE, workspace=True)))
        lab.stop('gui')
        feed.expect(INTERRUPTED, publish(lab.dir, INTERRUPTED, arch), latest=True, interrupt=True)
        install(env, '--tarball', '--update', failure=f'Could not download rex-ox-{INTERRUPTED}')
        feed.finish()
        require(selected(env, UPDATE, first) == second, 'interruption changed current')
        require(not list(lab.dir.glob('rex-ox-install.*')), 'partial download left behind')
        print(json.dumps(dict(requests=feed.requests, count=len(feed.requests))), flush=True)
    # A rollback must not need even the local transport.
    (tools / 'curl').unlink()
    install(env, '--rollback')
    require(selected(env, BASE) == first, 'rollback did not restore the original release')


def sandbox(rex, builds, relaunch=None, display='x11'):
    require(os.uname().machine == 'x86_64', 'the live lab needs an x86-64 server fixture')
    require(not is_installed_rex(rex) and digest(rex) == SERVER_SHA256, 'need a dedicated stable 1.0.1 fixture')
    mounts = ['--ro-bind', rex, '/fixture/rex']
    versions = (BASE, UPDATE, INTERRUPTED) if relaunch in ('auto-about', 'auto-installer') else (BASE, UPDATE)
    for version in versions:
        for client in sorted(CLIENTS):
            name = Path(client).name
            path = builds / version / name
            for installed in (shutil.which(name), Path.home() / '.local/bin' / name, Path('/usr/bin') / name):
                if installed and Path(installed).exists():
                    require(not path.samefile(installed), 'refusing an installed client')
            mounts.extend(['--ro-bind', path, f'/fixture/{version}/{name}'])
    run_sandbox(mounts, relaunch=relaunch, display=display)


def run_sandbox(mounts, *, installer_only=False, relaunch=None, display='x11'):
    root = scratch_root()
    prepare_private_directory(root)
    for name in ('rex', 'rex-gui', 'rex-tui'):
        if (Path('/usr/bin') / name).exists():
            mounts.extend(['--ro-bind', '/dev/null', f'/usr/bin/{name}'])
    with tempfile.TemporaryDirectory(dir=root) as work:
        # A new PID namespace also reaps a detached installer on failure. Expose no
        # host runtime sockets, desktop, home, or inherited service environment.
        command = [
            'bwrap', '--unshare-all', '--die-with-parent', '--clearenv',
            '--ro-bind', '/usr', '/usr', '--ro-bind', '/etc', '/etc', '--ro-bind', '/sys', '/sys',
            '--symlink', 'usr/bin', '/bin', '--symlink', 'usr/lib64', '/lib64', '--symlink', 'usr/lib', '/lib',
            '--dev', '/dev', '--proc', '/proc', '--tmpfs', '/tmp', '--dir', '/run',
            '--ro-bind', ROOT / 'tools/lab', '/src/tools/lab',
            '--ro-bind', ROOT / 'crates/gui/src/stage.rs', '/src/crates/gui/src/stage.rs',
            '--ro-bind', ROOT / 'scripts/install.sh', '/src/scripts/install.sh',
            '--ro-bind', ROOT / 'scripts/release_payload.py', '/src/scripts/release_payload.py',
            *mounts, '--bind', work, '/work', '--chdir', '/work', '--setenv', 'PATH', '/usr/bin',
            '--setenv', 'TMPDIR', '/work', '--setenv', 'HOME', '/work', '--setenv', 'LANG', 'C.UTF-8',
            '/usr/bin/python3', '-I', '-B', '-c',
            'import sys; sys.path.insert(0,"/src/tools/lab"); import desktop_updates; '
            f'desktop_updates.run(installer_only={installer_only!r}, relaunch={relaunch!r}, display={display!r})',
        ]
        try:
            result = subprocess.run(command, timeout=300)
        except subprocess.TimeoutExpired:
            raise SystemExit('desktop update lab timed out') from None
        if result.returncode:
            raise SystemExit('desktop update lab failed')


def run(*, installer_only=False, relaunch=None, display='x11'):
    require(socket.if_nameindex() == [(1, 'lo')] and scratch_root() == Path('/work/rex-lab'),
            'expected a private loopback-only lab')
    lab = Lab('update')
    try:
        if installer_only:
            from tarball_updates import exercise_installer
            exercise_installer(lab)
        elif relaunch:
            from relaunch_updates import exercise_relaunch
            exercise_relaunch(lab, display, relaunch)
        else:
            exercise(lab)
    finally:
        require(down(lab) == 0 and check(lab) == 0, 'lab teardown failed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--installer-only', action='store_true')
    parser.add_argument('--relaunch', choices=['about', 'installer', 'failed', 'deadline', 'close', 'concurrent',
                                               'idle', 'idle-failed', 'idle-races', 'idle-quit',
                                               'auto-about', 'auto-installer', 'auto-failed', 'auto-races'])
    parser.add_argument('--backend', choices=['x11', 'gnome'], default='x11')
    parser.add_argument('--rex', type=Path)
    parser.add_argument('--builds', type=Path)
    args = parser.parse_args()
    if args.backend != 'x11' and not args.relaunch:
        parser.error('--backend gnome requires --relaunch')
    if args.installer_only and not (args.rex or args.builds or args.relaunch):
        run_sandbox([], installer_only=True)
    elif not args.installer_only and args.rex and args.builds:
        sandbox(args.rex.resolve(), args.builds.resolve(), args.relaunch, args.backend)
    else:
        parser.error('use --installer-only or supply both --rex and --builds')
