"""Check remote terminal routing, ordered input and painted output in two private X11 labs."""

import argparse
import json
from pathlib import Path
import signal
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab
from diagnostic_receipt import ReceiptUI
from ownership_probe import Interrupt, require
from pane_host_probe import HOST_ID, pane_fixture
from smoke import Smoke
from terminal_bench import Events


def run(args, interrupt):
    with pane_fixture(args.name, args.rex, args.revision, interrupt) as (fixture, build):
        alpha = fixture.alpha
        remote = 'remote' in fixture.blocks
        if args.pairing_blocked:
            status = fixture.setup.must('server.status')
            require(status['device_policy']['pairing']['allowed'] is False, 'pairing policy not active')
        if args.remove_host:
            require(remote, 'this fixture has no remote pane')
            reply = fixture.setup.must('hosts.remove', id=HOST_ID)
            require(reply.get('removed') is True, 'fixture host not removed')
        lab.x11_start(alpha, None, '1280x800')
        smoke = Smoke(alpha, str(args.bin), str(args.rex), api_revision=args.revision)
        smoke.SESSION = fixture.session
        with smoke.display_connection:
            smoke.display = smoke.display_connection.enter_context(lab.backend(alpha))
            smoke.display_connection.callback(smoke.display.release_held)
            smoke.gui_path = None
            path = alpha.dir / 'paint.jsonl'
            path.touch(mode=0o600)
            events = Events(path)
            env = alpha.env
            alpha.env = lambda **kw: env(**kw, REX_OX_DIRECT_PANES=int(args.guest))
            smoke.open_gui({'onboarded': True}, terminal_trace=path)
            smoke.bounds.wait_for('toolbar-new-tab')
            smoke.focus_main_window()
            if remote:
                smoke.display.run(['move:960,380', 'click'])
                smoke.wait_for('remote focus', lambda: smoke.focused_block() == fixture.blocks['remote'])
            after = time.monotonic_ns()
            smoke.keys("text:printf '%s' first > ~/order", 'enter',
                       "text:printf '%s' second >> ~/order; printf 'RXBENCH%s\\n' 00000001", 'enter')
            smoke.wait_for('marker painted by rex-gui', lambda: events.painted_after([1], after), timeout=20)
            target, other = (fixture.beta, alpha) if remote else (alpha, fixture.beta)
            require((target.home / 'order').read_bytes() == b'firstsecond', 'input order changed')
            require(not (other.home / 'order').exists(), 'input reached the wrong host')
            ui = ReceiptUI(smoke)
            ui.start()
            ui.open()
            routes = [p.label for p in ui.copy() if p.kind == 'stream' and p.label.startswith('route:')]
            guest = args.guest and args.revision >= 67 and not args.pairing_blocked
            expected = 'route: pane host (guest)' if guest else 'route: workspace server'
            require(routes == ([expected] if remote else []), 'wrong terminal route')
            print(json.dumps(dict(build=build, revision=args.revision, routes=routes, painted=True, ordered=True)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('name')
    parser.add_argument('--rex', required=True, type=Path)
    parser.add_argument('--bin', required=True, type=Path, help='rex-gui with terminal-bench')
    parser.add_argument('--revision', required=True, type=int)
    parser.add_argument('--guest', action='store_true', help='allow the lab servers to use Rex pairing and its relays')
    parser.add_argument('--remove-host', action='store_true')
    parser.add_argument('--pairing-blocked', action='store_true', help='require a lab policy that disables pairing')
    args = parser.parse_args()
    interrupt = Interrupt()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    run(args, interrupt)


if __name__ == '__main__':
    main()
