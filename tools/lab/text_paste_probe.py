#!/usr/bin/env -S python3 -I -B
"""Qualify the content, commit point and limits of a terminal text drop."""

import argparse
from pathlib import Path
import signal
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

from pane_host_probe import FixtureLab, Peer, start_lab, verified_fixture
from terminal_drop_probe import DROP, Interrupt, Pane, archive, emit, error, finish, require, send, transfers, wait

LIMIT = 2 << 20
READER = r"""import os, sys, time, tty
from pathlib import Path
log = Path(sys.argv[1])
tty.setraw(0)
with log.open('wb', buffering=0) as out:
    out.write(b'ready\n')
    if sys.argv[2] == 'bracketed':
        os.write(1, b'\x1b[?2004h')
    if sys.argv[2] == 'switch':
        os.write(1, b'\x1b[?2004h')
        out.write(os.read(0, 1))
        while not log.with_suffix('.switch').exists():
            time.sleep(.01)
        os.write(1, b'\x1b[?2004l')
        log.with_suffix('.changed').touch()
    while data := os.read(0, 65536):
        out.write(data)
"""


class TextPane(Pane):
    def layout(self, log):
        layout = super().layout(log)
        layout['block']['options']['command'] = [sys.executable, '-I', '-B', '-c', READER, str(log), self.cwd.name]
        return layout

    def offer(self, size):
        return self.rpc(DROP, args={'items': [{'kind': 'data', 'mime': 'text/plain', 'size': size}]})

    def key(self):
        self.peer.must('client.key', session_id=self.session, block_id=self.block,
                       key={'key': 'key_j', 'text': 'j', 'unshifted_codepoint': 106, 'action': 'press',
                            'mods': '', 'consumed_mods': '', 'composing': False})

    def verify(self, expected):
        wait(self.peer, lambda: len(self.io()) >= len(expected), 'missing input')
        time.sleep(.1)
        require(self.io() == expected, 'wrong bytes or order')
        self.check_focus()


def measure(peer, lab):
    pane = TextPane(peer, lab, 'capability')
    blocks = peer.must('session.list_blocks', session_id=pane.session)['blocks']
    row = next(b for b in blocks if b['block_id'] == pane.block)
    catalog = peer.must('help.all')
    methods = {m['invoke']['method'] for t in catalog['block_types'] for m in t['methods']}
    offered = 'text/plain' in row.get('drop', [])
    require((DROP in methods) == offered == (peer.revision >= 69), 'unexpected catalog or terminal row')
    refusal = error(pane.offer(LIMIT + 1))
    require(refusal == ('refused' if offered else 'method_not_found'), 'unexpected response to oversized item')
    pane.verify(b'')
    emit('capability', advertised=offered, over_limit=refusal)
    if not offered:
        return
    source = lab.dir / 'text'
    for mode in ('plain', 'bracketed', 'switch', 'interrupt'):
        pane = TextPane(peer, lab, mode)
        prefix = 'α\n日\r\n\t\x1b\0'.encode()
        content = prefix + b'x' * (LIMIT - len(prefix))
        source.write_bytes(content)
        pane.key()
        pane.verify(b'j')
        reference = transfers(pane.offer(len(content)), 1)[0][1]
        with pane.stream(reference) as wire:
            send(wire, archive(source))
            if mode == 'switch':
                pane.input.with_suffix('.switch').touch()
                wait(peer, pane.input.with_suffix('.changed').exists, 'no mode change')
            pane.verify(b'j')
            if mode != 'interrupt':
                require(finish(wire) == 1000, 'no successful close')
        pane.key()
        body = content.replace(b'\x1b\0', b'  ')
        if mode == 'interrupt':
            body = b''
        elif mode == 'bracketed':
            body = b'\x1b[200~' + body + b'\x1b[201~'
        else:
            body = body.replace(b'\n', b'\r')
        pane.verify(b'j' + body + b'j')
        emit(mode, bytes=len(content), delivered=len(body), order=True, focus_unchanged=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('name')
    parser.add_argument('--rex', required=True, type=Path)
    parser.add_argument('--revision', required=True, type=int, choices=(31, *range(69, 76)))
    args = parser.parse_args()
    interrupt = Interrupt()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    rex, build, _ = verified_fixture(args.rex, args.revision)
    lab = FixtureLab(args.name)
    with start_lab(lab, rex, interrupt), Peer(lab, args.revision, 'paste', interrupt) as peer:
        emit('welcome', build=build, revision=peer.selected_revision)
        measure(peer, lab)
    emit('teardown', status='PASS')


if __name__ == '__main__':
    main()
