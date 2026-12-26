#!/usr/bin/env -S python3 -IB
"""Count OSC 52 reads and writes in private Rex labs without a clipboard or transcript."""

import argparse
import base64
import hashlib
import io
import json
import os
import re
import secrets
import select
import signal
import socket
import struct
import sys
import time
import tty
from contextlib import ExitStack, contextmanager, redirect_stdout
from pathlib import Path

HERE = Path(__file__).resolve()
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent))

from core import Lab, reap_owned_group  # noqa: E402
from lab import API_MAX_REVISION, endpoint, relay_start  # noqa: E402
from ownership_probe import (  # noqa: E402
    Cancelled, ControlPeer, Interrupt, ProbeFailure, ProbeLab, View, block_method,
    dedicated_server, direct_attachments, private_server, require, single_block,
    welcome_identity,
)
from perf_wire import marker_tag  # noqa: E402
from terminal_link import ControlSocket, TIMEOUT  # noqa: E402
from terminal_workload import marker  # noqa: E402
from tui import Pty  # noqa: E402

FIXTURES = {
    "0.1.0-snapshot.2683": (20, 20, "76979b6aaf54f495a849fd5c9a8fe6095092720e4e9e7d98c1cbaf25e2fc13f3"),
    "1.0.1": (API_MAX_REVISION, 31, "302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f"),
    "1.0.2-snapshot.3468": (API_MAX_REVISION, 55, "9786dd867fad749de2e70900508a49ff1fdc1235a7f58e95362a4231bf3d8d91"),
    "1.1.0-preview.1": (API_MAX_REVISION, 57, "c3aed652fedbb66a292985b7e36a5cacc9cb2525688687046015ccda0439c70f"),
    "1.1.0-preview.4": (API_MAX_REVISION, 69, "8c3fb008752d76eaac2a841d5f1154bab4f2d7f4b33bfd299ff605c5c21759a9"),
    "1.1.0-snapshot.3811": (API_MAX_REVISION, 73, "c7accc3b4a13ba368c887e48937ad37052b9fae63ef89b9b505119df431d33fa"),
    "1.1.0-snapshot.3842": (API_MAX_REVISION, 74, "3ab5f73853bee5d1d8c5005abfe9a950a56aacdb01a6d4d2ba6c20dee40ee9e2"),
    "1.1.0-snapshot.3872": (API_MAX_REVISION, 74, "b81f4cfede77ddd8ce2ef080253af35e0e5b87e2699c51db653bf06e9cb42828"),
}
OSC52 = b"\x1b]52;"
BEL_QUERY = OSC52 + b"c;?\x07"
ST_QUERY = OSC52 + b"c;?\x1b\\"
TEST_WRITE = OSC52 + b"c;" + base64.b64encode(b"Lab Alpha") + b"\x07"
PHASES = (("focused", BEL_QUERY), ("background", ST_QUERY), ("write", TEST_WRITE), ("resumed", BEL_QUERY))
MARKERS = (b"X", b"Y")
WIRE_WINDOW = 0.2
TUI_WINDOW = 0.5
TUI_READY, TUI_PAINT, TUI_DRAINED = (marker(token) for token in (1, 2, 3))
DATA_PROTOCOL = "rex.data.terminal.v1"
STREAM_LIMIT = 4 * 1024 * 1024


def wait_for(path, check_interrupt=lambda: None):
    deadline = time.monotonic() + TIMEOUT
    while not path.exists():
        check_interrupt()
        require(time.monotonic() < deadline, "PTY fixture did not reach its checkpoint")
        time.sleep(0.005)


def count_input(window, *, stop=None, started=None, fd=0):
    total = 0
    counts = [0, 0]
    deadline = time.monotonic() + window
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            require(stop is None, "TUI did not complete the sample within its deadline")
            break
        stopping = stop is not None and stop.exists()
        # A reader that wakes after stop still owes a drain of pending input.
        wait = 0 if stopping else min(0.05, remaining) if stop is not None else remaining
        readable = select.select([fd], [], [], wait)[0]
        if readable:
            chunk = os.read(fd, 4096)
            require(chunk, "fixture lost its PTY input")
            total += len(chunk)
            for i, value in enumerate(MARKERS):
                counts[i] += chunk.count(value)
        if started is not None:
            started.touch()
            started = None
        if stopping and not readable:
            break
    return {"a": counts[0], "b": counts[1], "bytes": total}


def publish(box, name, counts):
    pending = box / "pending"
    pending.write_text(json.dumps(counts))
    pending.replace(box / name)


def end_marker(phase):
    return f"]LAB-END-{phase}".encode()


def reader(box, name):
    wait_for(box / f"collect-{name}")
    (box / f"{name}-ready").touch()
    publish(box, name, count_input(0.5))


def fixture(box, role):
    tty.setraw(0)
    if role == "source":
        (box / "ready").touch()
        wait_for(box / "begin")
        os.write(1, b"LAB-BEGIN")
        for phase, osc in PHASES:
            wait_for(box / f"go-{phase}")
            os.write(1, b"[" + osc)
            counts = count_input(WIRE_WINDOW)
            os.write(1, end_marker(phase))
            publish(box, phase, counts)
            if phase == "focused":
                reader(box, "original")
        wait_for(box / "replace")
        os.execv(sys.executable, fixture_command(box, "replacement"))
    elif role == "replacement":
        reader(box, role)
    elif role == "tui":
        os.write(1, TUI_READY + b"\r\n")
        wait_for(box / "query")
        os.write(1, BEL_QUERY + TUI_PAINT + b"\r\n")
        counts = count_input(2 * TIMEOUT + TUI_WINDOW, stop=box / "stop-tui", started=box / "tui-reader-started")
        publish(box, "tui", counts)
        os.write(1, TUI_DRAINED + b"\r\n")
    while (box / "active").exists():
        time.sleep(0.1)


def fixture_command(box, role):
    return [sys.executable, "-IB", str(HERE), "--fixture", str(box), role]


def stream_counts(raw, phase, osc):
    return {"bel": raw.count(BEL_QUERY), "st": raw.count(ST_QUERY), "write": raw.count(TEST_WRITE),
            "framed": raw == b"[" + osc + end_marker(phase)}


def phase_passes(pty, peers, osc):
    expected = {"bel": int(osc == BEL_QUERY), "st": int(osc == ST_QUERY), "write": int(osc == TEST_WRITE),
                "framed": True, "clipboard_written": int(osc == TEST_WRITE), "other_control": 0}
    return pty == {"a": 0, "b": 0, "bytes": 0} and peers == [expected, expected]


def markers_pass(counts):
    return counts == {"a": 1, "b": 1, "bytes": 2}


class OuterOsc52:
    """Count OSC 52 introductions even if the outer PTY splits a sequence."""

    def __init__(self):
        self.tail = b""
        self.count = 0

    def feed(self, chunk, _now=None):
        raw = self.tail + chunk
        for prefix in (OSC52, b"\x9d52;"):
            self.count += raw.count(prefix) - self.tail.count(prefix)
        self.tail = raw[-(len(OSC52) - 1):]


class Peer(ControlPeer):
    def __init__(self, lab, cap, revision, alias, interrupt):
        super().__init__(lab.sock, cap, "osc52-" + alias, expected_pid=lab.server.pid,
                         check_interrupt=interrupt.check)
        self.expected_revision = revision
        self.target = None

    def accept_welcome(self, message):
        self.client_id = welcome_identity(message, self.expected_revision)

    def watch(self, session, block):
        self.target = (session, block)
        self.counts = {"clipboard_written": 0, "other_control": 0}

    def message(self, deadline):
        message = super().message(deadline)
        if self.target is not None and message.get("type") not in ("event", "response"):
            self.counts["other_control"] += 1
        return message

    def note_event(self, message):
        if self.target is None:
            return
        outer = message["payload"]
        if outer["type"] == "session_event":
            session_event = outer["payload"]
            event = session_event["event"]
            if session_event["session_id"] == self.target[0] and event["type"] == "block_event":
                block_event = event["payload"]
                if block_event["name"] == "process_changed":
                    return
                if block_event["name"] == "clipboard_written" and block_event["block_id"] == self.target[1]:
                    self.counts["clipboard_written"] += 1
                    return
        self.counts["other_control"] += 1


class TerminalData(ControlSocket):
    def __init__(self, peer):
        super().__init__(peer.path, peer.revision, "osc52-data", expected_pid=peer.expected_pid)
        self.check_interrupt = peer.check_interrupt

    def set_deadline(self, deadline):
        self.check_interrupt()
        super().set_deadline(deadline)

    @contextmanager
    def follow(self, first, previous=None):
        deadline = time.monotonic() + TIMEOUT
        with socket.socket(socket.AF_UNIX) as self.sock, self.sock.makefile("rb") as self.stream:
            self.set_deadline(deadline)
            self.sock.connect(str(self.path))
            pid, uid, _ = struct.unpack("3i", self.sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            require((pid, uid) == (self.expected_pid, os.getuid()), "data socket is not the lab server")
            self.upgrade(deadline, path="/api/data", protocol=DATA_PROTOCOL)
            self.send(2, first, deadline)
            hello = self.binary(deadline)
            require(len(hello) == 32 and hello[0] == 0x81, "Rex did not welcome the data stream")
            self.token = hello[1:17]
            self.nonce = hello[24:32]
            self.offset = 0 if previous is None else previous.offset
            require(previous is None or self.nonce == previous.nonce, "resume changed the stream nonce")
            yield self

    def binary(self, deadline):
        expected = 2
        data = bytearray()
        while True:
            final, opcode, payload = self.receive(deadline)
            if opcode == 9:
                self.send(10, payload, deadline)
            elif opcode != 10:
                require(opcode == expected, "unexpected terminal data frame")
                data.extend(payload)
                require(len(data) <= STREAM_LIMIT, "terminal data message exceeded the probe limit")
                if final:
                    return data
                expected = 0

    def through(self, marker):
        deadline = time.monotonic() + TIMEOUT
        data = bytearray()
        while marker not in data:
            chunk = self.binary(deadline)
            self.offset += len(chunk)
            data.extend(chunk)
            require(len(data) <= STREAM_LIMIT, "terminal data exceeded the checkpoint limit")
        return data

    def resume_hello(self):
        return b"\x02" + self.token + self.offset.to_bytes(8, "little")


def open_hello(peer, session, block):
    reply = peer.call("data.connect", session_id=session, block_id=block, data_ref_id="terminal",
                      subprotocol=DATA_PROTOCOL)
    ticket = base64.urlsafe_b64decode(reply["ticket"] + "==")
    require(len(ticket) == 16, "invalid terminal data ticket width")
    return b"\x01" + ticket


def terminal_layout(lab, command):
    return {"block": {"flavor": "com.superlogical.terminal.shell",
                      "options": {"cwd": str(lab.home), "command": command}}}


def create_session(peer, lab, command):
    made = peer.call("session.create", label="Lab Alpha", initial_windows=[{"layout": terminal_layout(lab, command)}])
    windows = made["initial_windows"]
    require(isinstance(windows, list) and len(windows) == 1, "expected exactly one initial window")
    return made["session_id"], single_block(windows[0])


def measure_markers(peers, session, block, box, name, interrupt):
    (box / f"collect-{name}").touch()
    wait_for(box / f"{name}-ready", interrupt.check)
    # Submit both addressed writes before reading either reply; never repeat a send.
    for peer, marker in zip(peers, MARKERS):
        block_method(peer, session, block, "write", data=marker.decode())
    for peer in peers:
        peer.finish_request()
    wait_for(box / name, interrupt.check)
    return json.loads((box / name).read_text())


def check_focus(peers, session, block, focused):
    for peer in peers:
        view = View.read(peer, session)
        require(view.focus[view.active] == focused, "peers did not confirm the expected pane focus")
        require(view.owners[block] == peers[0].client_id, "source pane owner changed")


def wire_trial(lab, box, cap, revision, interrupt):
    with ExitStack() as controls, ExitStack() as a_link, ExitStack() as b_link:
        peers = [controls.enter_context(Peer(lab, cap, revision, alias, interrupt)) for alias in ("A", "B")]
        a, b = peers
        clients = {a.client_id, b.client_id}
        require(len(clients) == 2, "expected independent control peers")
        session, block = create_session(a, lab, fixture_command(box, "source"))
        wait_for(box / "ready", interrupt.check)
        for peer in peers:
            peer.call("session.attach", session_id=session)
        require(direct_attachments(a.call("session.list_clients", session_id=session)["clients"], clients) == clients,
                "both peers must attach directly to the same session")
        a.call("session.own_block", session_id=session, mode="take", block_ids=[block])
        other = single_block(a.call("session.new_split", session_id=session, anchor_id=block,
                                   direction="horizontal", side="after", focus=False,
                                   layout=terminal_layout(lab, ["/usr/bin/sleep", "60"])))
        streams = [link.enter_context(TerminalData(peer).follow(open_hello(peer, session, block)))
                   for peer, link in zip(peers, (a_link, b_link))]
        (box / "begin").touch()
        for stream in streams:
            stream.through(b"LAB-BEGIN")

        results = {}
        passed = True
        for phase, osc in PHASES:
            focused = other if phase == "background" else block
            if phase in ("background", "write"):
                b.call("session.focus_block", session_id=session, block_id=focused)
            if phase == "resumed":
                b_link.close()
            check_focus(peers, session, block, focused)
            for peer in peers:
                peer.watch(session, block)
            (box / f"go-{phase}").touch()
            wait_for(box / phase, interrupt.check)
            live = streams[0].through(end_marker(phase))
            if phase == "resumed":
                previous = streams[1]
                streams[1] = b_link.enter_context(TerminalData(b).follow(previous.resume_hello(), previous))
            raw = [live, streams[1].through(end_marker(phase))]
            check_focus(peers, session, block, focused)
            observed = [stream_counts(data, phase, osc) | peer.counts for data, peer in zip(raw, peers)]
            for peer in peers:
                peer.target = None
            pty = json.loads((box / phase).read_text())
            results[phase] = {"a": observed[0], "b": observed[1], "pty": pty}
            passed &= phase_passes(pty, observed, osc)
            if phase == "focused":
                results["original"] = measure_markers(peers, session, block, box, "original", interrupt)
                passed &= markers_pass(results["original"])
        (box / "replace").touch()
        results["replacement"] = measure_markers(peers, session, block, box, "replacement", interrupt)
        return results, passed and markers_pass(results["replacement"])


@contextmanager
def tui_relay(lab):
    # ProbeLab retains the server process; borrow the same lab by name for the relay.
    with redirect_stdout(io.StringIO()):
        child = relay_start(Lab(lab.name), audit_resume=False, audit_perf=True)
    try:
        yield lab.dir / "logs/relay.log"
    finally:
        reap_owned_group(child)
        lab.forget("relay", child.pid)


def continuous_tui_stream(trace, pid):
    connections = re.findall(r" conn (\d+) data opened$", trace, re.M)
    if len(connections) != 1 or re.search(r" conn \d+ data closed$", trace, re.M):
        return False
    prefix = f" conn {connections[0]} data down perf data "
    peer = f"peer=pid:{pid}"
    events = [line.split(prefix, 1)[1] for line in trace.splitlines() if prefix in line]
    return events == [f"welcome {peer}", *(f"marker={marker_tag(value)} {peer}"
                                            for value in (TUI_READY, TUI_PAINT, TUI_DRAINED))]


def tui_trial(lab, box, binary, cap, revision, interrupt):
    with Peer(lab, cap, revision, "observer", interrupt) as observer, tui_relay(lab) as relay_log:
        session, _ = create_session(observer, lab, fixture_command(box, "tui"))
        outer = OuterOsc52()
        # A silent outer PTY cannot read or answer from a desktop clipboard.
        argv = [str(binary), "-S", endpoint(lab, True), session]
        pty = Pty(argv, lab.env() | {"TERM": "xterm-256color"}, 80, 24, None, on_read=outer.feed,
                  checkpoint=interrupt.check, own_group=True)
        try:
            def pump(deadline):
                pty.pump(0.05, deadline)
                require(not pty.eof and pty.poll() is None, "rex-tui exited during observation")

            deadline = time.monotonic() + TIMEOUT
            while TUI_READY not in pty.tail:
                require(time.monotonic() < deadline, "rex-tui did not paint the fixture readiness marker")
                pump(deadline)
            (box / "query").touch()
            deadline = time.monotonic() + TIMEOUT
            while TUI_PAINT not in pty.tail or not (box / "tui-reader-started").exists():
                require(time.monotonic() < deadline, "post-query paint or PTY reader start was not confirmed")
                pump(deadline)
            deadline = time.monotonic() + TUI_WINDOW
            while time.monotonic() < deadline:
                pump(deadline)
            (box / "stop-tui").touch()
            deadline = time.monotonic() + TIMEOUT
            while TUI_DRAINED not in pty.tail:
                require(time.monotonic() < deadline, "rex-tui did not paint after the reader drained")
                pump(deadline)
            require(continuous_tui_stream(relay_log.read_text(), pty.pid), "TUI data stream continuity was not confirmed")
            counts = {"inner_pty_input_bytes": json.loads((box / "tui").read_text())["bytes"],
                      "outer_osc52": outer.count, "post_query_paint": True, "continuous_data_streams": 1}
            # Open Local commands after the passive sample to verify the negotiated revision.
            deadline = time.monotonic() + TIMEOUT
            pty.send(b"\x1d?", deadline)
            while f"API r{revision}".encode() not in pty.tail:
                require(time.monotonic() < deadline, "rex-tui did not report the expected API revision")
                pump(deadline)
            return counts, counts["inner_pty_input_bytes"] == counts["outer_osc52"] == 0
        finally:
            pty.close()


def verified_fixture(root, build):
    rex = dedicated_server(root / build / "rex")
    with rex.open("rb") as source:
        require(hashlib.file_digest(source, "sha256").hexdigest() == FIXTURES[build][2],
                "server fixture hash did not match the documented executable")
    return rex


class InvalidArguments(ValueError):
    pass


class ProbeParser(argparse.ArgumentParser):
    def error(self, _message):
        raise InvalidArguments


def dispatch(argv):
    row = {}
    interrupt = Interrupt()
    fixture_mode = argv[:1] == ["--fixture"]
    try:
        if fixture_mode:
            if len(argv) != 3 or argv[2] not in ("source", "replacement", "tui"):
                raise InvalidArguments
            fixture(Path(argv[1]), argv[2])
            return 0

        parser = ProbeParser(prog="osc52_probe", description=__doc__)
        parser.add_argument("fixtures", type=Path, help="root of the verified Linux x86-64 server fixtures")
        parser.add_argument("--tui-bin", type=Path, help="run only the stable r31 TUI check with this checkout binary")
        try:
            args = parser.parse_args(argv)
        except SystemExit:
            return 0  # --help
        for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(sig, interrupt.request)
        passed = True
        for build in (("1.0.1",) if args.tui_bin else FIXTURES):
            cap, revision, _ = FIXTURES[build]
            row = {"build": build, "cap": cap, "revision": revision, "trial": "tui" if args.tui_bin else "wire"}
            rex = verified_fixture(args.fixtures, build)
            lab = ProbeLab("osc" + secrets.token_hex(4))
            with private_server(lab, rex, interrupt) as box:
                if args.tui_bin:
                    counts, ok = tui_trial(lab, box, args.tui_bin.resolve(strict=True), cap, revision, interrupt)
                else:
                    counts, ok = wire_trial(lab, box, cap, revision, interrupt)
            interrupt.check()
            print(json.dumps(row | {"status": "PASS" if ok else "FAIL", "counts": counts}), flush=True)
            passed &= ok
        return 0 if passed else 1
    except InvalidArguments:
        print("osc52_probe: invalid arguments; see --help", file=sys.stderr, flush=True)
        return 2
    except BrokenPipeError:
        raise
    except KeyboardInterrupt:
        return 130
    except (Exception, SystemExit) as error:
        # Peer errors, OS errors and tracebacks can contain private paths and identities.
        if not fixture_mode:
            reason = str(error) if type(error) in (ProbeFailure, Cancelled) else "lab, connection or PTY failed"
            print(json.dumps(row | {"status": "ERROR", "reason": reason}), flush=True)
        return 128 + interrupt.signum if interrupt.signum else 1


def main():
    try:
        status = dispatch(sys.argv[1:])
        sys.stdout.flush()
        return status
    except BrokenPipeError:
        # A second write during exception handling or exit would expose a traceback.
        with open(os.devnull, "wb") as sink:
            os.dup2(sink.fileno(), sys.stdout.fileno())
        return 1


if __name__ == "__main__":
    sys.exit(main())
