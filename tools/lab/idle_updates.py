"""Observe desktop visibility and focus in the loopback-only update sandbox."""

from contextlib import closing
import ctypes
import json
import os
from pathlib import Path
import subprocess
import time

import lab as kit
from desktop_updates import BASE, UPDATE, INTERRUPTED as NEWER, Feed, PORT, gui_start, install, publish, require, selected
from managed_x11 import private_x11_backend
from relaunch_updates import click, clients, close_window, command, drive, wait_for, workspaces
from smoke import BoundsFile
from tui import Pty
from xtest import XEvent, XID

OTHER = '''import gi
import sys
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk
app = Gtk.Application(application_id="invalid.example.Alpha." + sys.argv[1])
def show(app):
    w = Gtk.ApplicationWindow(application=app, title="Lab Alpha")
    w.set_default_size(340, 220)
    if sys.argv[1] == 'cover': w.fullscreen()
    w.present()
app.connect('activate', show)
app.run([])
'''


def exercise_idle(lab, kind, case):
    x11 = kind == 'x11'
    try:
        with private_x11_backend(x11), Feed(PORT) as feed, kit.backend(lab) as display:
            if x11:
                lab.spawn('wm', ['openbox', '--sm-disable'], lab.env(**kit.display_env(lab)))
                wait_for(lambda: display.property(display.root(), '_NET_SUPPORTING_WM_CHECK'), 'Openbox', 5)
            drive(lab, display, case, feed)
    finally:
        for role in ('other', 'cover', 'peer', 'wm'):
            lab.stop(role)


def meta(wid):
    return f'global.get_window_actors().map(a => a.meta_window).find(w => w.get_id() === {wid})'


def minimize(display, wid):
    if hasattr(display, 'message'):
        display.message(wid, 'WM_CHANGE_STATE', [3])
    else:
        display.result(f'{meta(wid)}.minimize(); JSON.stringify(true)')


def reveal(display, wid):
    if hasattr(display, 'message'):
        display.message(wid, '_NET_ACTIVE_WINDOW', [2, 0])
        wait_for(lambda: display.property(wid, 'WM_STATE')[:1] == [1], 'unminimize', 5)
    display.activate(wid)


def other(lab, display, role):
    process = lab.spawn(role, ['/usr/bin/python3', '-I', '-c', OTHER, role], lab.env(GSK_RENDERER='cairo', **kit.display_env(lab)))
    wid = display.wait_for_window('Lab Alpha', process.pid)
    display.activate(wid)
    return wid


def watch(display, wid):
    # Subscribe before the switch: checking the final active window alone misses a flash.
    if hasattr(display, 'message'):
        x, connection = display.x, display.dpy
        x.XSelectInput.argtypes = [ctypes.c_void_p, XID, ctypes.c_long]
        x.XSelectInput(connection, wid, 1 << 21)  # FocusChangeMask
        x.XSelectInput(connection, display.root(), 1 << 19)  # SubstructureNotifyMask
        x.XSync(connection, True)
        x.XPending.argtypes = [ctypes.c_void_p]
        x.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.POINTER(XEvent)]

        def events():
            event = XEvent()
            seen = []
            while x.XPending(connection):
                x.XNextEvent(connection, ctypes.byref(event))
                if event.client.type in (10, 19):  # FocusOut, MapNotify
                    seen.append(event.client.type)
            return seen
        return events
    display.result('global.idleEvents = new Set(); global.idleFrames = 0; '
                   'global.display.connect("notify::focus-window", () => global.idleEvents.add("focus")); '
                   'global.stage.connect("after-paint", () => { if (global.get_window_actors().some(a => '
                   f'a.meta_window.get_id() !== {wid} && a.is_mapped() && a.get_paint_opacity() > 0)) '
                   'global.idleEvents.add("paint"); global.idleFrames++; }); '
                   'global.stage.queue_redraw(); JSON.stringify(true)')

    def events():
        require(display.result('JSON.stringify(global.idleFrames)') > 0, 'missing compositor frames')
        return display.result('JSON.stringify([...global.idleEvents])')
    return events


def observe(lab, display, window, trace):
    def report(action):
        # GNOME can delay suspension for several seconds after a minimize.
        time.sleep(5 if not hasattr(display, 'message') else 1)
        states = [line.split()[-1] for line in trace.read_text().splitlines() if ' workspace-visible ' in line]
        require(states, 'missing visibility markers')
        print(json.dumps(dict(action=action, visible=states[-1])), flush=True)
        return states[-1] == 'true'

    focus = other(lab, display, 'other')
    require(report('partial'), 'partial coverage reported hidden')
    cover = other(lab, display, 'cover')
    if hasattr(display, 'message'):
        wait_for(lambda: display.window_size(cover) == (1280, 800), 'fullscreen cover', 5)
    else:
        wait_for(lambda: display.result(f'JSON.stringify({meta(cover)}.is_fullscreen())'), 'fullscreen cover', 5)
    report('covered')
    lab.stop('cover')
    display.activate(focus)
    if hasattr(display, 'message'):
        display.message(window, '_NET_WM_DESKTOP', [1, 2])
        wait_for(lambda: display.property(window, '_NET_WM_DESKTOP') == [1], 'workspace change', 5)
        report('other-workspace')
        display.message(window, '_NET_WM_DESKTOP', [0, 2])
    else:
        for index in (1, 0):
            display.result(f'{meta(window)}.change_workspace_by_index({index}, false); JSON.stringify(true)')
            if index:
                report('other-workspace')
    reveal(display, window)
    require(report('revealed'), 'missing reveal')
    minimize(display, window)
    report('minimized')
    reveal(display, window)
    return focus


def races(lab, display, gui, tools, workspace, focus, first, automatic):
    # Pause extraction before ready-v1 and the selector rename after commit-v1.
    for tool in ('tar', 'mv'):
        path = tools / tool
        path.unlink()
        path.write_text('''#!/bin/sh
if [ "$1" = -xzf ] && [ "${0##*/}" = tar ] && ! [ -f "$HOME/before" ]; then
    : > "$HOME/before"
    while ! [ -f "$HOME/resume" ]; do /usr/bin/sleep .05; done
elif [ "$1" = -Tf ] && [ "$4" = "$XDG_DATA_HOME/.rex-ox-installer-v1/current" ]; then
    echo switch >> "$HOME/after"
    while ! [ -f "$HOME/commit" ]; do /usr/bin/sleep .05; done
fi
exec /usr/bin/${0##*/} "$@"
''')
        path.chmod(0o755)
    peer = lab.spawn('peer', [str(gui), '--new-process'], lab.env(PATH=tools, **kit.display_env(lab)))
    peer_window = display.wait_for_window('Rex Ox', peer.pid)
    minimize(display, peer_window)
    minimize(display, workspace)
    display.activate(focus)
    before = lab.home / 'before'
    after = lab.home / 'after'
    store = lab.dir / 'data/.rex-ox-installer-v1/current'
    time.sleep(16)
    require(not before.exists() and store.readlink() == first, 'peer allowed a switch')
    lab.stop('peer')
    wait_for(before.exists, 'staging after peer exit', 35)

    def opt_in(enabled):
        path = lab.dir / 'config/rex-gui/settings.json'
        settings = json.loads(path.read_text())
        settings['install_updates_automatically'] = enabled
        temporary = path.with_suffix('.new')
        temporary.write_text(json.dumps(settings))
        temporary.replace(path)

    if automatic:
        opt_in(False)
    else:
        reveal(display, workspace)
        time.sleep(.5)
    (lab.home / 'resume').touch()
    wait_for((lab.dir / 'data/.rex-ox-update-v1/transaction.json').exists, 'proposal', 15)
    time.sleep(6 if automatic else 3)
    require(not after.exists() and store.readlink() == first, 'pre-commit veto was ignored')
    if automatic:
        opt_in(True)
    else:
        minimize(display, workspace)
        display.activate(focus)
    wait_for(after.exists, 'new commit after another wait', 40)
    if automatic:
        opt_in(False)
    else:
        reveal(display, workspace)
        time.sleep(.5)
    (lab.home / 'commit').touch()
    wait_for(lambda: store.readlink() != first, 'selector rename', 10)
    time.sleep(15 if automatic else 5)
    pid = lab.load()['procs']['gui']['pid']
    require(Path(f'/proc/{pid}/exe').exists() and not list(clients(lab, b'--internal-update-supervisor')),
            'quit after revocation')
    print(json.dumps(dict(peer=True, quick_hidden=True, veto=True, deferred=True, automatic=automatic)), flush=True)


def attached_workspaces(lab):
    cmd = kit.rex_command(lab, ['client', 'list', '--json'])
    rows = json.loads(subprocess.check_output(cmd, env=lab.env(), timeout=5))['clients']
    return sorted(sid for row in rows
                  if row['info']['name'] == 'rex-gui' and row.get('connection_state', 'connected') == 'connected'
                  for sid in row.get('session_ids') or [])


def drive_idle(lab, display, case, feed, tools, assets, first):
    if not case.startswith('auto'):
        return handoff(lab, display, case, feed, tools, assets, first)
    argv = [str(lab.home / '.local/bin/rex-tui'), '-S', f'unix://{lab.sock}', 'alpha']
    with closing(Pty(argv, lab.env(TERM='xterm-256color'), 90, 25, None)) as tui:
        tui.wait(lambda _: b'lab$' in tui.tail, time.monotonic() + 10)
        handoff(lab, display, case, feed, tools, assets, first)
        require(tui.poll() is None, 'running terminal client exited')
        os.write(tui.fd, b'echo still-attached\r')
        tui.wait(lambda _: b'still-attached' in tui.tail, time.monotonic() + 10)
        print(json.dumps(dict(tui=True, session='alpha')), flush=True)


def handoff(lab, display, case, feed, tools, assets, first):
    gui = lab.home / '.local/bin/rex-gui'
    trace = lab.dir / 'visibility.log'
    automatic = case.startswith('auto')
    multiple = case in ('idle', 'auto-about', 'auto-installer')
    settings = {'check_for_updates_automatically': automatic, 'install_updates_automatically': automatic}
    if automatic:
        feed.expect(UPDATE, assets, listing=True, hold=True)
    gui_start(lab, str(gui), None, False, json.dumps(settings), True, 'off',
              bounds=True, gui_path=tools, terminal_trace=trace)
    original = lab.load()['procs']['gui']['pid']
    workspace = workspaces(display, original)[0]
    focus = observe(lab, display, workspace, trace)
    bounds = BoundsFile(lab.dir / 'bounds.jsonl')
    if multiple:
        command(display, 'new window')
        wait_for(lambda: len(workspaces(display, original)) == 2, 'second workspace', 15)
        time.sleep(2)
        display.activate(workspace)
    if case in ('idle-races', 'auto-races'):
        command(display, 'toggle quick terminal')
        wait_for(lambda: len(workspaces(display, original)) == 2, 'Quick Terminal', 10)
        quick = next(w for w in workspaces(display, original) if w != workspace)
        close_window(display, quick)
        wait_for(lambda: workspaces(display, original) == [workspace], 'hidden Quick Terminal', 10)
        display.activate(workspace)
        time.sleep(.5)
    if automatic:
        require(feed.held.wait(45), 'missing background download')
        if multiple:
            sessions = attached_workspaces(lab)
            require(len(set(sessions)) == 2, 'expected two different session attachments')
        require(selected(lab.env(PATH=tools), BASE) == first, 'switch before verification')
        feed.release.set()
        bounds.wait_for('update-notice-install', timeout=40)
        command(display, 'about rex ox')
    else:
        feed.expect(UPDATE, assets, listing=True)
        command(display, 'relaunch when idle')
    about = display.wait_for_window('About Rex Ox', original)
    bounds.wait_for('about-cancel-idle', timeout=30)
    wait_for(lambda: list((lab.dir / 'cache').rglob('receipt.json')), 'saved download', 40)
    feed.finish()
    if case != 'auto-failed':
        (tools / 'curl').unlink()
        if automatic:
            feed.disconnect()
    time.sleep(1)
    if case == 'idle-quit':
        click(display, about, bounds, 'about-cancel-idle')
        bounds.wait_gone('about-cancel-idle')
        click(display, about, bounds, 'about-idle')
        bounds.wait_for('about-cancel-idle')
    close_window(display, about)
    time.sleep(1)
    if case == 'idle-quit':
        display.activate(focus)
        time.sleep(13)
        require(selected(lab.env(PATH=tools), BASE) == first, 'inactive visible window allowed a switch')
        display.activate(workspace)
        display.run(['sleep:0.3', 'ctrl+shift+q'])
        wait_for(lambda: not Path(f'/proc/{original}/exe').exists(), 'explicit quit', 10)
        time.sleep(11)
        require(not list(clients(lab, b'--internal-update-supervisor')) and
                not list(clients(lab, b'--internal-update-workspaces-v1')), 'explicit quit relaunched')
        require(selected(lab.env(PATH=tools), BASE) == first, 'explicit quit installed an update')
        print(json.dumps(dict(case=case, inactive=True, cancel=True, quit=True)), flush=True)
        return
    if case in ('idle-races', 'auto-races'):
        races(lab, display, gui, tools, workspace, focus, first, automatic)
        if automatic:
            selected(lab.env(PATH=tools), UPDATE, first)
            require((lab.home / 'after').read_text().splitlines() == ['switch'], 'repeated switch')
            reveal(display, workspace)
            display.run(['sleep:0.5', 'ctrl+shift+q'])
            wait_for(lambda: not Path(f'/proc/{original}/exe').exists(), 'normal quit', 10)
            return
    minimize(display, workspace)
    if multiple:
        second = next(w for w in workspaces(display, original) if w != workspace)
        display.activate(second)
        time.sleep(12)
        require(selected(lab.env(PATH=tools), BASE) == first, 'second workspace did not block')
        minimize(display, second)
    display.activate(focus)
    time.sleep(1)
    events = watch(display, focus)
    child = b'--internal-update-workspaces-v1'
    pid = wait_for(lambda: next(clients(lab, child), None), 'quiet relaunch', 50)
    wait_for(lambda: not list(clients(lab, b'--internal-update-supervisor')), 'quiet readiness', 30)
    time.sleep(1)
    ids = workspaces(display, pid)
    observed = events()
    print(json.dumps(dict(case=case, windows=len(ids), interruptions=observed)), flush=True)
    require(len(ids) == (2 if multiple else 1) and not observed, 'visible restore or focus change')
    for wid in ids:
        if hasattr(display, 'message'):
            require(display.property(wid, 'WM_STATE')[:1] == [3], 'not iconic')
        else:
            require(display.result(f'JSON.stringify({meta(wid)}.minimized)'), 'not minimized')
    if automatic and multiple:
        wait_for(lambda: attached_workspaces(lab) == sessions, 'same session attachments', 15)
    if case in ('idle-failed', 'auto-failed'):
        require(selected(lab.env(PATH=tools), BASE) == first, 'wrong fallback')
        require((lab.home / 'attempts').read_text().splitlines() == [child.decode()], 'wrong launch count')
    else:
        selected(lab.env(PATH=tools), UPDATE, first)
    if case == 'idle-races':
        require((lab.home / 'after').read_text().splitlines() == ['switch'], 'repeated switch')
    if case == 'auto-failed':
        # Keep both the listing and the download helper live. Any asset request
        # after fallback must fail the feed's request-order assertion.
        feed.expect(UPDATE, {}, listing=True)
        make_check_due(lab)
        require(feed.listed.wait(45), 'missing check for the failed release')
        time.sleep(16)
        feed.finish()
        require(list(clients(lab, child)) == [pid] and len((lab.home / 'attempts').read_text().splitlines()) == 1,
                'failed update repeated')
        require(selected(lab.env(PATH=tools), BASE) == first, 'failed update switched again')
        print(json.dumps(dict(reoffered=UPDATE, repeated=False)), flush=True)
    reveal(display, ids[0])
    if case == 'auto-about':
        bounds = BoundsFile(lab.dir / 'bounds.jsonl')
        command(display, 'about rex ox')
        about = display.wait_for_window('About Rex Ox', pid)
        click(display, about, bounds, 'about-previous-version')
        bounds.wait_for('about-restart', timeout=30)
        close_window(display, about)
        reveal(display, ids[0])
    display.run(['sleep:0.5', 'ctrl+shift+q'])
    wait_for(lambda: not list(clients(lab, child)), 'normal quit', 10)
    feed.finish()
    if automatic and multiple:
        if case == 'auto-installer':
            install(lab.env(PATH=tools), '--rollback')
        require(selected(lab.env(PATH=tools), BASE) == first, 'wrong offline rollback')
        with Feed(PORT) as next_feed:
            after_rollback(lab, display, gui, tools, next_feed, first)


def make_check_due(lab):
    for name in ('last-release-check', 'release-check.json'):
        (lab.dir / 'state/rex-gui' / name).unlink(missing_ok=True)


def after_rollback(lab, display, gui, tools, feed, first):
    # Keep the old listing and watch for even an attempted second transfer.
    lab.stop('gui')
    feed.install_curl(tools)
    gui_start(lab, str(gui), None, False, None, True, 'off', gui_path=tools)
    original = lab.load()['procs']['gui']['pid']
    workspace = workspaces(display, original)[0]
    minimize(display, workspace)
    time.sleep(46)
    require(selected(lab.env(PATH=tools), BASE) == first, 'reinstalled rolled-back release')
    feed.finish()
    reveal(display, workspace)
    display.run(['sleep:0.5', 'ctrl+shift+q'])
    wait_for(lambda: not Path(f'/proc/{original}/exe').exists(), 'normal quit', 10)
    lab.stop('gui')
    make_check_due(lab)
    feed.expect(NEWER, publish(lab.dir, NEWER, os.uname().machine, Path('/fixture') / NEWER), listing=True)
    gui_start(lab, str(gui), None, False, None, True, 'off', gui_path=tools)
    original = lab.load()['procs']['gui']['pid']
    minimize(display, workspaces(display, original)[0])
    child = b'--internal-update-workspaces-v1'
    pid = wait_for(lambda: next(clients(lab, child), None), 'newer release', 80)
    wait_for(lambda: not list(clients(lab, b'--internal-update-supervisor')), 'newer readiness', 30)
    selected(lab.env(PATH=tools), NEWER, first)
    reveal(display, workspaces(display, pid)[0])
    display.run(['sleep:0.5', 'ctrl+shift+q'])
    wait_for(lambda: not list(clients(lab, child)), 'normal quit', 10)
    feed.finish()
