"""Exercise one combined update and its offline return path inside the update sandbox."""

import json
import os
from pathlib import Path
import signal
import subprocess
import time

from desktop_updates import (BASE, UPDATE, Feed, PORT, backend, gui_start, install, installer_tools,
                             publish, require, rex_command, selected, server_start, x11_start)
from smoke import BoundsFile


def wait_for(query, label, timeout=60):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if result := query():
            return result
        time.sleep(.1)
    raise RuntimeError(f'timed out waiting for {label}')


def clients(lab, argument):
    # The successor is not the original process group. Only track clients from
    # this sandbox's store, never a process inferred from a window title.
    store = lab.dir / 'data/.rex-ox-installer-v1'
    for proc in Path('/proc').glob('[0-9]*'):
        try:
            if not (proc / 'exe').readlink().is_relative_to(store):
                continue
            args = (proc / 'cmdline').read_bytes().split(b'\0')
            if args[1:2] == [argument]:
                yield int(proc.name)
        except FileNotFoundError:
            pass


def command(display, title):
    display.run(['ctrl+shift+p', 'sleep:0.3', 'text:' + title, 'sleep:0.3', 'enter'])


def click(display, window, bounds, name):
    bounds.wait_for(name, timeout=30)
    display.activate(window)
    time.sleep(.5)
    x, y = (display.window_place(window) if hasattr(display, 'window_place')
            else display.window_buffer_rect(window)[:2])
    dx, dy = bounds.wait_for(name).center
    move = f'move:{x+dx},{y+dy}'
    if hasattr(display, 'held_click'):
        display.run([move, move])
        display.held_click(1, .16)
    else:
        display.run([move, 'sleep:0.2', 'click'])


def broken_release(lab):
    directory = lab.dir / 'broken'
    directory.mkdir()
    (directory / 'rex-tui').symlink_to(Path('/fixture') / UPDATE / 'rex-tui')
    gui = directory / 'rex-gui'
    gui.write_text(f'''#!/bin/sh
if [ "$1" = --version ]; then echo "rex-gui {UPDATE} workspace-restore-v1"; exit 0; fi
echo "$1" >> "$HOME/attempts"
exit 42
''')
    gui.chmod(0o755)
    return directory


def exercise_relaunch(lab, kind, case):
    server_start(lab, '/fixture/rex')
    subprocess.run(rex_command(lab, ['new', 'alpha', '-c', str(lab.home), '--', '/usr/bin/env', 'PS1=lab$ ', '/bin/sh', '-i']),
                   env=lab.env(), check=True, timeout=15, stdout=subprocess.DEVNULL)
    if kind == 'x11':
        x11_start(lab, None, '1280x800')
    else:
        from gnome import Gnome
        Gnome(lab).start('1400x900', private_system_bus=True)
    try:
        with Feed(PORT) as feed, backend(lab) as display:
            drive(lab, display, case, feed)
    finally:
        for argument in (b'--internal-update-workspaces-v1', b'--internal-update-supervisor'):
            for pid in clients(lab, argument):
                os.kill(pid, signal.SIGTERM)
            wait_for(lambda: not list(clients(lab, argument)), 'client shutdown', 10)


def drive(lab, display, case, feed):
    arch = os.uname().machine
    tools = installer_tools(lab.dir / 'tools', feed)
    env = lab.env(PATH=tools)
    feed.expect(BASE, publish(lab.dir, BASE, arch, Path('/fixture') / BASE))
    install(env, '--tarball', '--version', 'v' + BASE)
    first = selected(env, BASE)
    binaries = broken_release(lab) if case == 'failed' else Path('/fixture') / UPDATE
    assets = publish(lab.dir, UPDATE, arch, binaries)
    feed.expect(UPDATE, {}, listing=True)
    gui = lab.home / '.local/bin/rex-gui'
    gui_start(lab, str(gui), None, False, '{"check_for_updates_automatically":false}', True, 'off',
              bounds=True, gui_path=tools)
    original = lab.load()['procs']['gui']['pid']
    bounds = BoundsFile(lab.dir / 'bounds.jsonl')
    command(display, 'install update and relaunch')
    about = display.wait_for_window('About Rex Ox', original)
    bounds.wait_for('about-restart-confirm', timeout=30)
    feed.finish()
    feed.expect(UPDATE, assets, hold=True)
    display.activate(about)
    display.run(['sleep:0.3', 'tab', 'sleep:0.2', 'enter'])
    require(feed.held.wait(20), 'missing update download')
    require(selected(env, BASE) == first, 'selection changed before verification')
    (tools / 'curl').unlink()
    feed.release.set()
    child = b'--internal-update-workspaces-v1'
    pid = wait_for(lambda: next(clients(lab, child), None), 'successor', 90)
    display.wait_for_window('Rex Ox', pid)
    wait_for(lambda: not list(clients(lab, b'--internal-update-supervisor')), 'readiness')
    # Each new desktop truncates the probe. Don't keep cached buttons from
    # the predecessor's last frame in the reader.
    bounds = BoundsFile(lab.dir / 'bounds.jsonl')
    require(list(clients(lab, child)) == [pid], 'duplicate relaunch')
    require((Path('/proc') / str(pid) / 'exe').samefile(gui), 'wrong client reopened')
    time.sleep(1)
    display.run(['text:echo reopened', 'enter'])
    capture = rex_command(lab, ['capture', '-s', 'alpha', '--trim'])
    wait_for(lambda: 'reopened' in subprocess.check_output(capture, env=lab.env(), text=True, timeout=5).splitlines(),
             'input on the original session', 15)
    print(json.dumps(dict(case=case, successor=True, session='alpha', requests=len(feed.requests))), flush=True)
    if case == 'failed':
        require(selected(env, BASE) == first, 'wrong fallback')
        command(display, 'install update and relaunch')
        display.wait_for_window('About Rex Ox', pid)
        bounds.wait_for('about-check-updates', timeout=20)
        time.sleep(1)
        offered = bounds.read().keys() & {'about-restart-confirm', 'about-previous-version', 'about-install-update'}
        require(not offered, f'failed version was offered again: {sorted(offered)}')
        require((lab.home / 'attempts').read_text().splitlines() == [child.decode()], 'wrong failed launch count')
    else:
        selected(env, UPDATE, first)
        if case == 'about':
            command(display, 'about rex ox')
            about = display.wait_for_window('About Rex Ox', pid)
            click(display, about, bounds, 'about-previous-version')
            bounds.wait_for('about-restart', timeout=30)
        else:
            display.run(['ctrl+shift+q'])
            wait_for(lambda: not list(clients(lab, child)), 'normal quit')
            install(env, '--rollback')
        require(selected(env, BASE) == first, 'rollback did not restore the original release')
    feed.finish()
