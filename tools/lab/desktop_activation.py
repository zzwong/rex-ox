#!/usr/bin/env python3
"""Check desktop relaunch against one private server and display."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import LAVAPIPE, WORKSPACE_TITLE, is_installed_rex, is_workspace_title, prepare_private_directory
from gnome import Gnome
from lab import (_down, _server_start, api_revision, api_revision_env, backend, check,
                 display_env, endpoint, gui_start, rex_command, shot, x11_start)
from ownership_probe import ControlPeer
from renderer_startup import RendererLab, no_drivers, require_renderer_diagnostic
from xtest import CURRENT_TIME, INT, REVERT_TO_PARENT, XEvent, XID

GTK_LAUNCHER = '''
imports.gi.versions.Gtk = '4.0';
const {Gtk, Gdk, Gio, GLib} = imports.gi;
Gtk.init();
const window = new Gtk.Window({ title: 'Activation fixture', default_width: 360, default_height: 160 });
const key = new Gtk.EventControllerKey();
key.connect('key-pressed', (_, keyval) => {
    if (keyval !== Gdk.KEY_F8) return false;
    const ctx = window.get_display().get_app_launch_context();
    ctx.set_timestamp(key.get_current_event_time());
    const app = Gio.AppInfo.create_from_commandline(GLib.shell_quote(ARGV[0]), 'Rex Ox',
        Gio.AppInfoCreateFlags.SUPPORTS_STARTUP_NOTIFICATION);
    app.launch([], ctx);
    return true;
});
window.add_controller(key);
window.set_child(new Gtk.Label({ label: 'Press F8 to launch rex-gui' }));
window.present();
new GLib.MainLoop(null, false).run();
'''


def until(query, description, seconds=15):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if value := query():
            return value
        time.sleep(0.1)
    raise AssertionError(description)


class Trial:
    def __init__(self, lab, args):
        self.lab, self.args = lab, args
        self.wayland = args.backend == 'gnome'
        self.env = lab.env(**display_env(lab), **api_revision_env(args.api_revision),
                           REX_GUI_MOTION='off', VK_ICD_FILENAMES=LAVAPIPE)
        for key in ('GPUI_HEADLESS', 'REX_ASKPASS_SOCKET', 'VK_DRIVER_FILES', 'VK_ADD_DRIVER_FILES', 'LD_PRELOAD'):
            self.env.pop(key, None)
        self.no_gpu = dict(self.env, **no_drivers(lab.dir))
        self.bin = str(args.bin)
        self.n = 0

    def spawn(self, role, *args, env=None):
        return self.lab.spawn(role, [self.bin, *args], self.env if env is None else env)

    def rex(self, *args, lab=None):
        lab = lab or self.lab
        return subprocess.check_output(rex_command(lab, list(args)), env=lab.env(), text=True, timeout=10)

    def inventory(self, lab=None):
        clients = json.loads(self.rex('client', 'list', '--json', lab=lab))['clients']
        sessions = json.loads(self.rex('session', 'list', '--json', lab=lab))['sessions']
        return ({row['client_id']: row.get('connection_state', 'connected') for row in clients if row['info']['kind'] == 'app'},
                {s['session_id']: s['label'] for s in sessions})

    def xprop(self, *args):
        return subprocess.run(['xprop', *args], env=self.env, capture_output=True, text=True, timeout=5).stdout

    def windows(self):
        if self.wayland:
            return self.display.result('JSON.stringify(global.get_window_actors().map(a => a.meta_window)'
                                       '.map(w => [w.get_id(), w.get_pid(), w.get_title() ?? "", w.minimized]))')
        ids = re.findall(r'0x[0-9a-f]+', self.xprop('-root', '_NET_CLIENT_LIST'))
        ids = ids or [hex(wid) for wid, _ in self.display.windows()]
        rows = []
        for xid in ids:
            out = self.xprop('-id', xid, '_NET_WM_PID', '_NET_WM_NAME', '_NET_WM_STATE')
            pid = re.search(r'_NET_WM_PID.* = (\d+)', out)
            title = re.search(r'_NET_WM_NAME.* = "(.*)"', out)
            if pid and title:
                rows.append([int(xid, 16), int(pid[1]), title[1], '_NET_WM_STATE_HIDDEN' in out])
        return rows

    def focused(self):
        if self.wayland:
            return self.display.result('JSON.stringify(global.display.focus_window?.get_id() ?? 0)')
        run = re.search(r'0x[0-9a-f]+', self.xprop('-root', '_NET_ACTIVE_WINDOW'))
        focus, revert = XID(), INT()
        self.display.x.XGetInputFocus(self.display.dpy, focus, revert)
        active = int(run[0], 16) if run else 0
        # GTK may put X input focus on a child of its EWMH client window.
        return active if active == focus.value or (active == getattr(self, 'fixture', None) and focus.value > 1) else 0

    def focus(self, wid):
        if self.wayland:
            self.display.activate(wid)  # Arrange the starting state, never the result.
        else:
            d = self.display
            root = d.x.XDefaultRootWindow(d.dpy)
            event = XEvent()
            event.client.type, event.client.window, event.client.format = 33, wid, 32
            event.client.message_type = d.x.XInternAtom(d.dpy, b'_NET_ACTIVE_WINDOW', False)
            event.client.data.l[0] = 2  # Pager request, only for setting up the starting state.
            d.x.XSendEvent(d.dpy, root, False, (1 << 20) | (1 << 19), event)
            d.x.XFlush(d.dpy)
        until(lambda: self.focused() == wid, f'could not set starting focus to {wid}')

    def window(self, pid, title=WORKSPACE_TITLE):
        def matches(name):
            return is_workspace_title(name) if title == WORKSPACE_TITLE else name == title

        return until(lambda: next((w[0] for w in self.windows() if w[1] == pid and matches(w[2])), 0),
                     f'no {title} window for {pid}')

    def workspace_ids(self):
        return {w[0] for w in self.windows() if is_workspace_title(w[2])}

    def checkpoint(self, name, label=None, lab=None):
        self.n += 1
        stem = f'{self.n:02d}-{name}'
        windows, focused, inventory = self.windows(), self.focused(), self.inventory(lab)
        print(json.dumps(dict(step=name, windows=windows, focus=focused,
                              app_clients=inventory[0], sessions=inventory[1])), flush=True)
        if label:
            marker = f'ACTIVATION{self.n:03d}'
            self.display.run([f'text:printf {marker[:5]}"{marker[5:]}"\\\\n', 'enter'])
            until(lambda: marker in self.rex('capture', '-s', label, '--trim', lab=lab).splitlines(),
                  f'focused keyboard did not reach {label}')
        shutil.copyfile(shot(self.lab, stem, deadline=time.monotonic() + 10), self.args.out / f'{stem}.png')
        return windows, inventory

    def launch_button(self):
        root = self.lab.dir
        script = root / 'launcher.js'
        script.write_text(GTK_LAUNCHER)
        self.receipt = root / 'launcher-result'
        wrapper = root / 'launch-bare'
        wrapper.write_text('''#!/bin/sh
"$LAB_GUI" &
child=$!
printf 'pid=%s token=%s\\n' "$child" "${XDG_ACTIVATION_TOKEN:+present}" > "$LAB_RECEIPT"
wait "$child"
printf 'exit=%s\\n' "$?" >> "$LAB_RECEIPT"
''')
        wrapper.chmod(0o700)
        p = self.lab.spawn('launcher', ['gjs', str(script), str(wrapper)],
                           dict(self.env, LAB_GUI=self.bin, LAB_RECEIPT=str(self.receipt), GTK_A11Y='none'))
        self.fixture = self.window(p.pid, 'Activation fixture')

    def warm(self, name, wid, label, *, gesture=False, gpu=False):
        before, inventory = self.checkpoint(name + '-before')
        if gesture:
            assert self.focused() == self.fixture
            self.receipt.unlink(missing_ok=True)
            self.display.tap('F8')
            result = until(lambda: self.receipt.exists() and 'exit=' in (s := self.receipt.read_text()) and s,
                           'gesture did not run a bare process to completion')
            print(result.strip(), flush=True)  # Presence only, never the token.
            assert 'token=present' in result and 'exit=0' in result
        else:
            role = f'warm-{self.n}'
            proc = self.spawn(role, env=self.no_gpu if gpu else None)
            status = proc.wait(timeout=12)
            self.lab.forget(role, proc.pid)
            assert status == 0, (name, status)
        until(lambda: self.focused() == wid and any(w[0] == wid and not w[3] for w in self.windows()),
              f'{name}: existing window {wid} did not take focus')
        after, final = self.checkpoint(name + '-after', label)
        assert inventory == final and {tuple(w[:3]) for w in before} == {tuple(w[:3]) for w in after}, name

    def storage_failure_on_cold_start(self, server_state):
        (scope,) = self.lab.run.glob('rex-act1-*')
        before, inventory = server_state(), self.inventory()
        # Change permissions only after the bare launcher opens both the scope and its gate.
        gate = os.open(scope, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(gate, fcntl.LOCK_EX)
            proc = self.spawn('unpublished-cold')

            def waiting_at_gate():
                assert proc.poll() is None, 'cold launcher exited before it reached the gate'
                return sum(os.path.realpath(fd) == str(scope) for fd in Path(f'/proc/{proc.pid}/fd').glob('*')) >= 2

            until(waiting_at_gate, 'cold launcher did not reach the gate')
            try:
                scope.chmod(0o500)
                fcntl.flock(gate, fcntl.LOCK_UN)
                assert proc.wait(timeout=5) > 0
            finally:
                scope.chmod(0o700)
        finally:
            os.close(gate)
        log = (self.lab.dir / 'logs/unpublished-cold.log').read_text()
        assert 'could not advertise the workspace' in log and 'graphics driver' not in log
        assert not list(scope.iterdir()), 'failed publication left a socket behind'
        assert server_state() == before, 'failed publication left a client or attachment'
        assert self.checkpoint('cold-storage-failure') == ([], inventory)

    def storage_failure_on_explicit_open(self, a, owner):
        (scope,) = self.lab.run.glob('rex-act1-*')
        try:
            scope.chmod(0o500)
            self.focus(a)
            until(lambda: list(self.inventory()[0].values()).count('connected') == 1, 'second workspace client did not disconnect')
            before = self.inventory()
            self.display.run(['ctrl+shift+p', 'text:New Window', 'enter'])
            b = until(lambda: next(iter(self.workspace_ids() - {a}), 0), 'New Window was discarded')
            self.focus(b)
            new = until(lambda: (labels := self.inventory()[1].keys() - before[1].keys()) and next(iter(labels)),
                        'New Window did not create a session')
            clients, sessions = self.checkpoint('read-only-new-window', self.inventory()[1][new])[1]
            assert len(sessions) == len(before[1]) + 1 and list(clients.values()).count('connected') == 2
            log = (self.lab.dir / 'logs/named.log').read_text()
            assert 'could not advertise the workspace' in log and 'graphics driver' not in log
            assert any(w[:2] == [b, owner] for w in self.windows()) and len(list(scope.glob('w-*'))) == 1
            self.close(b)
            until(lambda: self.workspace_ids() == {a}, 'New Window did not close')

            for role, options in [('read-only-named', []), ('read-only-server', ['-S', endpoint(self.lab, False)])]:
                proc = self.spawn(role, *options, 'one')
                w = self.window(proc.pid)
                self.focus(w)
                self.checkpoint(role, 'one')
                assert 'desktop activation unavailable' in (self.lab.dir / f'logs/{role}.log').read_text()
                assert len(list(scope.glob('w-*'))) == 1
                self.close(w)
                until(lambda: self.workspace_ids() == {a}, f'{role} did not close')
            until(lambda: list(self.inventory()[0].values()).count('connected') == 1, 'explicit workspace clients did not disconnect')
            before = self.inventory()
            proc = self.spawn('read-only-bare')
            assert proc.wait(timeout=5) > 0
            assert 'unsafe desktop activation directory' in (self.lab.dir / 'logs/read-only-bare.log').read_text()
            assert self.workspace_ids() == {a} and self.inventory() == before
        finally:
            scope.chmod(0o700)
        self.focus(a)
        self.warm('storage-restored', a, 'one')

    def delayed_focus(self, a, owner):
        # Identify each advertisement before raising either window.
        (socket_a,) = self.lab.run.glob('rex-act1-*/w-*')
        self.rex('new', 'two', '-c', str(self.lab.home))
        second = self.spawn('delayed-focus-b', 'two')
        b = self.window(second.pid)
        socket_b = until(lambda: next((p for p in self.lab.run.glob('rex-act1-*/w-*') if p != socket_a), None),
                         'second workspace did not advertise')
        old_rank = socket_a.stat().st_mtime_ns
        self.focus(self.fixture)
        self.focus(a)
        until(lambda: socket_a.stat().st_mtime_ns > old_rank, 'A did not record the initial focus')
        self.checkpoint('delayed-a-active')
        self.focus(self.fixture)
        rank_a = socket_a.stat().st_mtime_ns
        self.checkpoint('delayed-a-background')
        saved = self.lab.dir / 'state/rex-gui/last-session.json'
        ids = {label: sid for sid, label in self.inventory()[1].items()}
        owner.send_signal(signal.SIGSTOP)
        try:
            until(lambda: '\tT (stopped)' in Path(f'/proc/{owner.pid}/status').read_text(), 'A did not stop')
            self.focus(a)
            self.focus(b)
            self.checkpoint('delayed-b-active', 'two')
            assert socket_b.stat().st_mtime_ns > rank_a == socket_a.stat().st_mtime_ns
            until(lambda: json.loads(saved.read_text())['session_id'] == ids['two'], 'B did not save its session')
            self.focus(self.fixture)
        finally:
            owner.send_signal(signal.SIGCONT)
        # Last-session persistence runs in the focus callback. Wait for it to
        # prove A saw the queued focus-in before exercising desktop activation.
        until(lambda: json.loads(saved.read_text())['session_id'] == ids['one'], 'A did not process the queued focus-in')
        rank_b = socket_b.stat().st_mtime_ns
        print(json.dumps(dict(delayed_a_rank_before=rank_a, delayed_a_rank_after=socket_a.stat().st_mtime_ns,
                              delayed_b_rank=rank_b)), flush=True)
        try:
            self.warm('delayed-focus', b, 'two', gesture=self.wayland)
        except AssertionError:
            self.checkpoint('delayed-focus-failed')
            raise
        assert socket_b.stat().st_mtime_ns > rank_b
        self.last_used_paused(a, socket_a, b, socket_b, second)
        if not self.wayland:
            self.focus_during_grab(a, socket_a, b, socket_b, second)

    def focus_during_grab(self, a, socket_a, b, socket_b, second):
        self.focus(a)
        until(lambda: socket_a.stat().st_mtime_ns > socket_b.stat().st_mtime_ns, 'A did not record focus')
        self.focus(self.fixture)
        rank_b = socket_b.stat().st_mtime_ns
        saved = self.lab.dir / 'state/rex-gui/last-session.json'
        (session_b,) = (sid for sid, label in self.inventory()[1].items() if label == 'two')
        second.send_signal(signal.SIGSTOP)
        try:
            until(lambda: '\tT (stopped)' in Path(f'/proc/{second.pid}/status').read_text(), 'B did not stop')
            with self.display.keyboard_grab():
                x, d = self.display.x, self.display.dpy
                x.XSetInputFocus(d, b, REVERT_TO_PARENT, CURRENT_TIME)

                def keyboard_focus():
                    focus, revert = XID(), INT()
                    x.XGetInputFocus(d, focus, revert)
                    return focus.value == b

                until(keyboard_focus, 'grab did not move keyboard focus to B')
                # Leave before ungrabbing or resuming B so neither a normal
                # FocusIn nor a query of the current focus can rank B.
                self.focus(self.fixture)
        finally:
            second.send_signal(signal.SIGCONT)
        until(lambda: json.loads(saved.read_text())['session_id'] == session_b, 'B did not process focus during the grab')
        assert self.focused() == self.fixture
        self.warm('focus-during-grab', b, 'two')
        assert socket_b.stat().st_mtime_ns > rank_b

    def last_used_paused(self, a, socket_a, b, socket_b, second):
        self.focus(a)
        until(lambda: socket_a.stat().st_mtime_ns > socket_b.stat().st_mtime_ns, 'A did not record focus')
        self.checkpoint('last-used-a-active', 'one')
        self.focus(self.fixture)
        before = (socket_a.stat().st_mtime_ns, socket_b.stat().st_mtime_ns)
        second.send_signal(signal.SIGSTOP)
        try:
            until(lambda: '\tT (stopped)' in Path(f'/proc/{second.pid}/status').read_text(), 'B did not stop')
            self.focus(b)
            self.display.run(['text:printf LAST"USEDTWO"\\\\n', 'enter'])
            self.focus(self.fixture)
            assert (socket_a.stat().st_mtime_ns, socket_b.stat().st_mtime_ns) == before
        finally:
            second.send_signal(signal.SIGCONT)
        until(lambda: 'LASTUSEDTWO' in self.rex('capture', '-s', 'two', '--trim').splitlines(),
              'queued input did not reach B')
        print(json.dumps(dict(last_used=b, ranks_before=before,
                              ranks_after=[socket_a.stat().st_mtime_ns, socket_b.stat().st_mtime_ns],
                              display_order=[socket_a.stat().st_atime_ns, socket_b.stat().st_atime_ns])), flush=True)
        try:
            self.warm('last-used-paused', b, 'two', gesture=self.wayland)
        except AssertionError:
            actual = self.focused()
            self.checkpoint('last-used-paused-failed', {a: 'one', b: 'two'}.get(actual))
            raise

    def focus_on_map(self, socket_a, b, sessions_before):
        # Openbox must focus the window on map, without a pager request.
        until(lambda: self.focused() == b, 'WM did not focus New Window on map')
        socket_b = until(lambda: next((p for p in self.lab.run.glob('rex-act1-*/w-*') if p != socket_a), None),
                         'New Window did not advertise')
        (label,) = until(lambda: [label for sid, label in self.inventory()[1].items() if sid not in sessions_before],
                         'New Window did not create a session')
        rank = socket_b.stat()
        self.warm('focus-on-map', b, label)
        assert rank.st_mtime_ns > 0 and 1 <= rank.st_atime <= 5 and rank.st_atime_ns != rank.st_mtime_ns, \
            'focus on map did not record a display order'

    def run(self):
        lab, args = self.lab, self.args
        self.rex('new', 'one', '-c', str(lab.home))
        if not args.smoke:
            with backend(lab, gnome_timeout=8) as self.display, ControlPeer(lab.sock, args.api_revision, 'activation') as peer:
                (session,) = peer.call('session.list')['sessions']
                peer.call('session.attach', session_id=session['session_id'])

                def server_state():
                    return [{c['client_id'] for c in reply['clients'] if c.get('info', {}).get('kind') != 'cli'} for reply in (
                        peer.call('client.list'), peer.call('session.list_clients', session_id=session['session_id']))]

                before = self.checkpoint('cold-failure-before')
                identities = server_state()
                failed = self.spawn('no-driver', env=self.no_gpu)
                assert failed.wait(timeout=5) > 0
                require_renderer_diagnostic((lab.dir / 'logs/no-driver.log').read_text())
                assert not list(lab.run.glob('rex-act1-*/w-*'))
                assert server_state() == identities, 'renderer failure left an identity or attachment'
                assert self.checkpoint('cold-failure-after') == before
                self.storage_failure_on_cold_start(server_state)
        gui_start(lab, self.bin, None, False, None, True, 'off', api_revision=args.api_revision)
        pid = lab.load()['procs']['gui']['pid']
        if not self.wayland:
            lab.spawn('wm', [args.wm], self.env)
            until(lambda: 'window id # 0x' in self.xprop('-root', '_NET_SUPPORTING_WM_CHECK'), 'no EWMH window manager')
        with backend(lab, gnome_timeout=8) as self.display:
            a = self.window(pid)
            self.focus(a)
            until(lambda: len(self.inventory()[0]) == 1, 'cold workspace did not attach')
            _, (clients, sessions) = self.checkpoint('cold', 'one')
            assert len(clients) == 1 and list(sessions.values()) == ['one']
            self.warm('foreground', a, 'one', gpu=True)
            if args.smoke:
                return
            self.close(a)
            until(lambda: not self.workspace_ids(), 'cold window stayed open')
            named = self.spawn('named', '-S', endpoint(lab, False), 'one')
            a = self.window(named.pid)
            self.focus(a)
            until(lambda: list(self.inventory()[0].values()) == ['connected'], 'explicit workspace did not attach')
            self.warm('explicit-receiver', a, 'one')
            self.launch_button()
            self.focus(self.fixture)
            self.warm('background', a, 'one', gesture=self.wayland)
            if self.wayland:
                self.display.eval(f'global.get_window_actors().find(a => a.meta_window.get_id() === {a}).meta_window.minimize()')
            else:
                import ctypes
                x = self.display.x
                x.XIconifyWindow.argtypes = [ctypes.c_void_p, XID, INT]
                x.XIconifyWindow(self.display.dpy, a, 0)
                x.XFlush(self.display.dpy)
            until(lambda: any(w[0] == a and w[3] for w in self.windows()), 'workspace not minimized')
            self.focus(self.fixture)
            self.warm('minimized', a, 'one', gesture=self.wayland)
            (socket_a,) = lab.run.glob('rex-act1-*/w-*')
            sessions_before = self.inventory()[1]
            self.display.run(['ctrl+shift+p', 'text:New Window', 'enter'])
            b = until(lambda: next(iter(self.workspace_ids() - {a}), 0), 'New Window did not open')
            assert any(w[:2] == [b, named.pid] for w in self.windows())
            if not self.wayland:
                self.focus_on_map(socket_a, b, sessions_before)
            self.focus(a)
            self.display.run(['ctrl+shift+comma'])
            settings = self.window(named.pid, 'Settings')
            self.focus(settings)
            if self.wayland:
                self.focus(self.fixture)
            self.warm('settings-after-a', a, 'one', gesture=self.wayland)
            self.close(b)
            self.close(settings)
            until(lambda: {b, settings}.isdisjoint(w[0] for w in self.windows()), 'auxiliary and second workspace did not close')
            self.focus(a)
            named.send_signal(signal.SIGSTOP)
            try:
                before = self.checkpoint('stopped-before')
                proc = self.spawn('stopped-warm')
                assert proc.wait(timeout=6) != 0
                assert 'not opening another window' in (lab.dir / 'logs/stopped-warm.log').read_text()
                assert self.checkpoint('stopped-after') == before
            finally:
                named.send_signal(signal.SIGCONT)
            self.storage_failure_on_explicit_open(a, named.pid)
            self.delayed_focus(a, named)

    def close(self, wid):
        if self.wayland:
            self.display.eval(f'global.get_window_actors().find(a => a.meta_window.get_id() === {wid}).meta_window.delete(global.get_current_time())')
        else:
            self.display.request_window_close(wid)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('name')
    p.add_argument('--bin', type=lambda s: Path(s).resolve(), required=True)
    p.add_argument('--rex', type=lambda s: Path(s).resolve(), required=True)
    p.add_argument('--backend', choices=('x11', 'gnome'), required=True)
    p.add_argument('--wm', default='openbox', help='EWMH window manager executable for private Xvfb')
    p.add_argument('--api-revision', type=api_revision, help='expected Rex workspace and observer revision (required for full runs)')
    p.add_argument('--smoke', action='store_true', help='only cold and warm startup')
    p.add_argument('--out', type=lambda s: Path(s).resolve(), required=True,
                   help='fresh evidence directory; must not already exist')
    args = p.parse_args()
    if not args.smoke and args.api_revision is None:
        p.error('--api-revision is required unless you use --smoke')
    lab = RendererLab(args.name)
    if not args.rex.is_file() or is_installed_rex(args.rex) or b'REX_RUNTIME_DIR' not in args.bin.read_bytes():
        p.error('need a dedicated Rex fixture and a rex-gui that reads REX_RUNTIME_DIR')
    if args.out.is_relative_to(lab.dir):
        p.error('evidence must stay outside the lab')
    prepare_private_directory(lab.dir.parent)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    with lab.try_lock_name() as locked:
        if not locked or os.path.lexists(lab.dir):
            p.error('choose a fresh, unreserved lab name')
        try:
            args.out.mkdir(parents=True, exist_ok=False)
        except FileExistsError:
            p.error('choose a fresh, unused evidence directory')
        lab.dir.mkdir(mode=0o700)
        try:
            _server_start(lab, str(args.rex))
            if args.backend == 'gnome':
                Gnome(lab).start('1400x900', private_system_bus=True)
            else:
                x11_start(lab, None, '1400x900')
            Trial(lab, args).run()
        finally:
            for role in reversed(list(lab.children)):
                lab.stop(role)
            clean = _down(lab) == 0 and check(lab) == 0
            if (logs := lab.dir / 'logs').is_dir():
                shutil.copytree(logs, args.out / 'logs')
            if clean:
                shutil.rmtree(lab.dir)
            else:
                raise SystemExit(f'lab teardown failed: {lab.dir}')


if __name__ == '__main__':
    main()
