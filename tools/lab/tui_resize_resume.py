#!/usr/bin/env -S python3 -I
"""Check Rex PTY sizes and WINCH delivery across a continuous rex-tui resume."""

import argparse
from contextlib import ExitStack
from pathlib import Path
import signal
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from lab import API_MAX_REVISION
from ownership_gui import TIMEOUT, emit, fresh_lab
from ownership_probe import ControlPeer, ProbeFailure, dedicated_server, require, single_block
from ownership_tui import GuiLab, TerminalActor, executable
from terminal_bench import BenchError
from tui import TuiError, grid_text

SHELL = r"""
stty -echo
wins=0
trap 'wins=$((wins + 1))' WINCH
printf 'Resize lab ready\n'
while read -r op label; do
    case "$op" in
        size) printf '%s: ' "$label"; stty size ;;
        reset) wins=0; printf '%s: counter reset\n' "$label" ;;
        count) printf '%s: %d\n' "$label" "$wins" ;;
    esac
done
"""


def create_probe(lab, peer):
    layout = {"block": {"flavor": "com.superlogical.terminal.shell", "options": {
        "cwd": str(lab.home), "command": ["/bin/bash", "--noprofile", "--norc", "-c", SHELL],
    }}}
    created = peer.call("session.create", label="Resize lab", initial_windows=[{"layout": layout}])
    tab, = created["initial_windows"]
    return created["session_id"], single_block(tab)


def run(lab, args, peer):
    session, block = create_probe(lab, peer)
    # The observer needs a direct attachment to inspect the list of attached clients.
    peer.call("session.attach", session_id=session)
    actor = TerminalActor(lab, args)
    with ExitStack() as stack:
        # Uncapped, a newer server would select a revision above the one asked for.
        actor.start(stack, peer, session, size=(100, 20), cap_revision=args.revision != API_MAX_REVISION)

        def line(prefix):
            return actor.wait(lambda end: next((row for row in grid_text(actor.pty.grid(end))
                                               if row.startswith(prefix)), None), prefix)

        def command(text, prefix):
            actor.send((text + "\r").encode())
            return line(prefix)

        def size(label, columns, rows):
            result = command(f"size {label}", label + ": ")
            require(result == f"{label}: {rows} {columns}", f"expected {rows} {columns}, got {result}")

        def expect_resize(grid):
            actor.wait(lambda _: actor.requested(block) == grid, "pane size request")

        def settle():
            actor.pty.settle(0.4, time.monotonic() + TIMEOUT)

        cols, rows = actor.size
        line("Resize lab ready")
        expect_resize((cols, rows - 1))
        settle()
        size("Before outage", cols, rows - 1)
        starting = actor.resize_requests(block)
        resized = (96, 21)
        with actor.offline():
            actor.resize((resized[0], resized[1] + 1))
            actor.wait(lambda end: len(grid_text(actor.pty.grid(end))) == resized[1] + 1 and actor.reconnecting(end),
                       "resized offline frame")
            require(actor.resize_requests(block) == starting, "resize was sent while offline")
        actor.resumed()
        expect_resize(resized)
        settle()
        size("After offline resize", *resized)
        require(actor.resize_requests(block) == [resized], "offline resize was not sent exactly once on resume")
        emit("offline-resize", revision=args.revision, before=[cols, rows - 1], after=resized, requests=1)

        command("reset Unchanged", "Unchanged: counter reset")
        with actor.offline():
            pass
        actor.resumed()
        expect_resize(resized)
        settle()
        size("After unchanged resume", *resized)
        result = command("count Unchanged WINCH", "Unchanged WINCH: ")
        require(result == "Unchanged WINCH: 0", f"unchanged size signaled the program: {result}")
        require(actor.resize_requests(block) == [resized], "unchanged resume did not send exactly one size")
        emit("unchanged-resume", revision=args.revision, grid=resized, requests=1, winch=0)

        connected = (94, 23)
        actor.resize((connected[0], connected[1] + 1))
        expect_resize(connected)
        settle()
        size("After connected resize", *connected)
        result = command("count Connected WINCH", "Connected WINCH: ")
        winch = int(result.removeprefix("Connected WINCH: "))
        require(winch > 0, "the shell did not observe a signal after resizing to a different grid")
        require(actor.resize_requests(block) == [resized, connected], "connected resize was not sent exactly once")
        emit("connected-resize", revision=args.revision, grid=connected, requests=1, winch=winch)
        actor.detach()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    for name in ("tui", "grid-bin", "rex"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--revision", type=int, choices=(20, 24, 27, 30, *range(31, API_MAX_REVISION + 1)), required=True)
    args = parser.parse_args()
    args.tui, args.grid_bin = executable(args.tui), executable(args.grid_bin)
    lab = GuiLab(args.name)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    with fresh_lab(lab, dedicated_server(args.rex)):
        with ControlPeer(lab.sock, args.revision, "observer", expected_pid=lab.children["server"].pid,
                         check_interrupt=lab.check_interrupt) as peer:
            run(lab, args, peer)
    emit("teardown", revision=args.revision)


if __name__ == "__main__":
    try:
        main()
    except (BenchError, ProbeFailure, TuiError) as error:
        sys.exit(str(error))
