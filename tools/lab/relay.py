"""A relay in front of a Rex server's Unix socket for testing transport faults.
Usage: relay.py LISTEN_SOCKET SERVER_SOCKET CONTROL_JSON

The control file, which `lab.py NAME relay …` writes, holds:

  stall     a count; raising it stalls every connection open at that
            moment: it stays open and carries nothing either way, as a
            socket does across a laptop's sleep or a network change.
            Connections opened later are forwarded.
  delay_ms  how long each chunk waits before it is passed on, in order.
  rate_kib  0, or how many KiB a second each direction of a connection
            carries. The relay reads no faster than that, so the sender
            is held back as a slow link holds it, and a transfer lasts
            long enough to watch or to cancel part-way.
  only      which connections the two apply to: all, control or data.
  hold      null, or {"method": M, "nth": N, "ms": T}: the reply to the
            Nth request for method M on a control connection, counted
            from when the hold was set, waits T ms while later messages
            pass it. The server may answer a method that isn't ordered
            this late; this makes it happen on demand.
  drop_reply  null, or {"method": M, "arm": A}: forward the next control
            request for M, then drop its reply and close that connection.
            Change A to rearm for the same method.
  hold_bytes_close  true to withhold normal server closes on new
            rex.data.bytes.v1 connections until the relay is stopped.
  reply_gate  null, or {"epoch": E, "conn": C, "selector": M, "action": A}:
            capture the next matching response on control connection C
            and hold it until "release": true is set for E, or cut the
            connection if A is "cut". For session.float_block only,
            "refuse-float" sends invalid bounds and forwards Rex's reply.
            An optional "nth" skips earlier
            matches on C. Use increasing positive integers for E.
            Clearing or expiring a captured hold closes that connection.
            The close-tab/inventory and close-tab/final-view selectors
            follow the close preflight for a hashed "session" tag on C.
  pause_view  null, or {"conn": N, "session": TAG, "after": R}: with
            --audit-ownership, stop downstream delivery on connection N
            at the first view for TAG newer than R. Clear to release it.

The relay reads the file again every 100 ms. Each connection's kind comes
from the path in its WebSocket upgrade request. Control connections are cut
into whole WebSocket frames, so a held reply moves as one frame.
"""

import asyncio
import json
import os
import re
import signal
import struct
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.path.insert(0, os.path.dirname(os.path.realpath(__file__)))
from close_gate import ClosePreflight, SELECTORS as CLOSE_SELECTORS  # noqa: E402
from ownership_audit import OwnershipAudit, RequestAudit, SizeRequestAudit  # noqa: E402
from resume_audit import summary as audit_resume  # noqa: E402

settings = {"stall": 0, "delay_ms": 0, "rate_kib": 0, "only": "all", "hold": None, "drop_reply": None}
hold_seen = 0
drop_reply_armed = False
opened = 0
traffic = {"up": 0, "down": 0}
GATE_TIMEOUT = 12
GATE_SELECTORS = frozenset(("session.attach", "session.view", "session.resize_pane", "block.method/write",
                            "session.move_block", "session.float_block")) | CLOSE_SELECTORS


@dataclass
class ReplyGate:
    conn: int
    selector: str
    action: str
    remaining: int
    close: ClosePreflight | None = None
    deadline: float = field(default_factory=lambda: time.monotonic() + GATE_TIMEOUT)
    wake: asyncio.Event = field(default_factory=asyncio.Event)
    request_id: str | None = None
    phase: str = "armed"

    def mark(self, phase):
        self.phase = phase
        log(f"conn {self.conn} reply-gate {phase}")
        if phase in ("release", "cancelled", "expired"):
            self.wake.set()

    def cancel(self, phase="cancelled"):
        if self.phase in ("armed", "matched", "captured", "release"):
            self.mark(phase)

    def request(self, msg):
        if (not msg or msg.get("type") != "request" or not isinstance(request_id := msg.get("id"), str)):
            return
        method = msg.get("method")
        if self.close:
            # A view sent while the inventory is buffered cannot be the next preflight read.
            if self.phase not in ("armed", "matched", "release", "released"):
                return
            matches = self.close.request(method, request_id, msg.get("payload"))
            if self.close.invalid:
                self.cancel()
                return
        elif self.selector == "block.method/write":
            payload = msg.get("payload")
            matches = method == "block.method" and isinstance(payload, dict) and payload.get("method") == "write"
        else:
            matches = method == self.selector
        if matches and self.phase == "armed":
            self.remaining -= 1
            if self.remaining == 0:
                self.request_id = request_id
                self.mark("matched")

    def capture(self, msg):
        request_id = response_id(msg)
        if self.close and request_id is not None and self.phase in ("armed", "matched", "release", "released"):
            self.close.response(request_id, msg)
            if self.close.invalid:
                self.cancel()
                return False
        if self.phase == "matched" and request_id == self.request_id:
            self.mark("captured")
            return True
        return False

    async def deliver(self, unit, writer):
        await self.wake.wait()
        if self.phase != "release":
            writer.close()
            return
        try:
            writer.write(unit)
            await writer.drain()
        except (ConnectionError, OSError):
            self.cancel()
        else:
            if self.phase == "release":
                self.mark("released")


class ReplyGates:
    def __init__(self):
        self.epoch = 0
        self.current = None

    def update(self, config):
        if config is None:
            if self.current:
                self.current.cancel()
                self.current = None
            return
        if not isinstance(config, dict):
            return
        epoch, conn, selector, action = (config.get(key) for key in ("epoch", "conn", "selector", "action"))
        nth = config.get("nth", 1)
        release = config.get("release", False)
        if (any(type(n) is not int or n < 1 for n in (epoch, conn, nth))
                or not isinstance(selector, str) or selector not in GATE_SELECTORS
                or action not in ("hold", "cut", "refuse-float") or type(release) is not bool
                or (action == "refuse-float" and selector != "session.float_block")):
            return
        session = None
        if selector in CLOSE_SELECTORS:
            session = config.get("session")
            if action != "hold" or nth != 1 or not isinstance(session, str) or not re.fullmatch("[a-f0-9]{24}", session):
                return
        if epoch == self.epoch and release and self.current:
            gate = self.current
            if (conn, selector, action, gate.phase) == (gate.conn, gate.selector, gate.action, "captured") and (
                    session == (gate.close.session if gate.close else None)):
                gate.mark("release")
        elif epoch > self.epoch and not release:
            if self.current:
                self.current.cancel()
            self.epoch = epoch
            close = ClosePreflight(selector, session, lambda line: log(f"conn {conn} close-preflight {line}")) if session else None
            self.current = ReplyGate(conn, selector, action, nth, close=close)
            self.current.mark("armed")

    def on(self, conn):
        return self.current if self.current and self.current.conn == conn else None

    def expire(self):
        if self.current and time.monotonic() >= self.current.deadline:
            self.current.cancel("expired")


def log(msg: str):
    print(f"{time.strftime('%H:%M:%S')} {msg}", flush=True)


async def watch(control, ready=None, gates=None):
    global settings, hold_seen, drop_reply_armed
    mtime = None
    while True:
        try:
            m = os.stat(control).st_mtime_ns
            if m != mtime:
                with open(control) as config:
                    change = json.load(config)
                if not isinstance(change, dict):
                    raise ValueError("expected a relay configuration object")
                if gates is not None and "reply_gate" in change:
                    gates.expire()
                    gates.update(change.pop("reply_gate"))
                change.pop("reply_gate", None)
                new = {**settings, **change}
                mtime = m
                if new.get("hold") != settings.get("hold"):
                    hold_seen = 0
                if new.get("drop_reply") != settings.get("drop_reply"):
                    drop_reply_armed = new.get("drop_reply") is not None
                    log("drop-reply armed" if drop_reply_armed else "drop-reply cleared")
                if new.get("hold_bytes_close") and not settings.get("hold_bytes_close"):
                    log("hold bytes close armed")
                settings = new
                public = {k: v for k, v in settings.items() if k != "drop_reply"}
                log(f"settings {public}")
        except (OSError, ValueError):
            pass
        if gates is not None:
            gates.expire()
        if ready is not None and mtime is not None:
            ready.set()
            ready = None
        await asyncio.sleep(0.1)


def applies(kind: str) -> bool:
    return settings["only"] in ("all", kind)


def paced(size: int, kind: str) -> float:
    """How long reading waits after `size` bytes to keep to the rate."""
    rate = settings.get("rate_kib") or 0
    return size / (rate * 1024) if rate > 0 and applies(kind) else 0.0


class Frames:
    """Cuts a WebSocket byte stream into whole frames, after the HTTP head
    the server sends first."""

    def __init__(self, http_head: bool):
        self.buf = b""
        self.in_head = http_head

    def feed(self, data: bytes) -> list[bytes]:
        self.buf += data
        out = []
        if self.in_head:
            end = self.buf.find(b"\r\n\r\n")
            if end < 0:
                return out
            out.append(self.buf[: end + 4])
            self.buf = self.buf[end + 4:]
            self.in_head = False
        while len(self.buf) >= 2:
            n = self.buf[1] & 0x7F
            at = 2
            if n == 126:
                if len(self.buf) < 4:
                    break
                n, at = struct.unpack(">H", self.buf[2:4])[0], 4
            elif n == 127:
                if len(self.buf) < 10:
                    break
                n, at = struct.unpack(">Q", self.buf[2:10])[0], 10
            if self.buf[1] & 0x80:
                at += 4
            if len(self.buf) < at + n:
                break
            out.append(self.buf[: at + n])
            self.buf = self.buf[at + n:]
        return out


def message(frame: bytes) -> dict | None:
    """The JSON in a whole, unfragmented text frame, or None."""
    if not frame or frame[0] != 0x81:
        return None
    n, at = frame[1] & 0x7F, 2
    if n == 126:
        at = 4
    elif n == 127:
        at = 10
    payload = frame[at:]
    if frame[1] & 0x80:
        mask, payload = payload[:4], payload[4:]
        payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
    try:
        decoded = json.loads(payload)
        return decoded if isinstance(decoded, dict) else None
    except ValueError:
        return None


def invalid_float_frame(msg: dict) -> bytes:
    """Send the same masked request with bounds Rex must refuse."""
    payload = json.dumps({**msg, "payload": {**msg["payload"], "bounds": [0.8, 0.8, 0.5, 0.5]}}).encode()
    n = len(payload)
    if n < 126:
        length = bytes([0x80 | n])
    elif n <= 65535:
        length = b"\xfe" + struct.pack(">H", n)
    else:
        length = b"\xff" + struct.pack(">Q", n)
    mask = os.urandom(4)
    return b"\x81" + length + mask + bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))


def note_request(name: str, msg: dict | None, held: dict[str, int]):
    global hold_seen
    hold = settings.get("hold")
    if not hold or not msg or msg.get("type") != "request" or msg.get("method") != hold["method"]:
        return
    request_id = msg.get("id")
    if not isinstance(request_id, str):
        return
    hold_seen += 1
    if hold_seen == hold.get("nth", 1):
        # IDs can repeat across sockets, and settings can change before the reply arrives.
        held[request_id] = hold["ms"]
        log(f"{name} holding the reply to {hold['method']} for {hold['ms']} ms")


def response_id(msg: dict | None) -> str | None:
    if msg and msg.get("type") == "response" and isinstance(request_id := msg.get("id"), str):
        return request_id
    return None


def held_delay(msg: dict | None, held: dict[str, int]) -> int | None:
    request_id = response_id(msg)
    return held.pop(request_id, None) if request_id is not None else None


class DropReply(Exception):
    """End both directions of this relay connection."""


def match_drop_reply(msg: dict | None) -> str | None:
    global drop_reply_armed
    if not drop_reply_armed or not msg:
        return None
    if (msg.get("type") == "request" and msg.get("method") == settings["drop_reply"]["method"]
            and isinstance(request_id := msg.get("id"), str)):
        drop_reply_armed = False
        return request_id
    return None


def view_to_pause(name, line, pause):
    if not pause or name != f"conn {pause['conn']} control down":
        return None
    prefix = f"view session={pause['session']} revision="
    if line.startswith(prefix):
        revision = int(line[len(prefix):])
        if revision > pause["after"]:
            return revision
    return None


async def pause_view(name, line):
    pause = settings.get("pause_view")
    revision = view_to_pause(name, line, pause)
    if revision is None:
        return
    log(f"{name} paused view revision={revision}")
    deadline = time.monotonic() + 10
    while settings.get("pause_view") == pause:
        if time.monotonic() >= deadline:
            log(f"{name} pause-view timed out")
            raise DropReply
        await asyncio.sleep(0.02)
    log(f"{name} released paused view revision={revision}")


async def gather_or_cancel(*coroutines):
    tasks = [asyncio.create_task(coro) for coro in coroutines]
    try:
        await asyncio.gather(*tasks)
    finally:
        # In particular, a cut must also stop reads and stalled writers in the other direction.
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)


async def pump(name: str, reader, writer, kind: str, born: int, upward: bool, held: dict[str, int], audit,
               lost: set[str], gate_on=lambda: None, *, wire=None, receipt_client_closed=None):
    queue: asyncio.Queue = asyncio.Queue()
    frames = Frames(http_head=not upward) if kind == "control" else None
    data_frames = Frames(http_head=True) if wire and kind == "data" and not upward else None
    close_frames = Frames(http_head=True) if receipt_client_closed is not None and not upward else None
    reader_frames = frames or close_frames
    ended = False
    deliveries = set()

    async def read():
        while chunk := await reader.read(65536):
            if wire:
                traffic["up" if upward else "down"] += len(chunk)
            for unit in reader_frames.feed(chunk) if reader_frames else [chunk]:
                await queue.put((time.monotonic(), unit))
            if (pause := paced(len(chunk), kind)) > 0:
                await asyncio.sleep(pause)
        if gate := gate_on():
            gate.cancel()
        if receipt_client_closed is not None and upward:
            receipt_client_closed.set()
        await queue.put((time.monotonic(), None))

    async def late(unit: bytes, ms: int):
        held_at = time.monotonic_ns()
        await asyncio.sleep(ms / 1000)
        # A Unix stream can have a closed write side without being closing.
        if ended or writer.is_closing():
            log(f"{name} dropped the held reply after disconnect")
            return
        try:
            released_at = time.monotonic_ns()
            writer.write(unit)
            await writer.drain()
        except (ConnectionError, OSError):
            log(f"{name} dropped the held reply after disconnect")
        else:
            log(f"{name} released the held reply at {released_at} ns after {released_at - held_at} ns")

    async def write():
        nonlocal ended
        while True:
            at, unit = await queue.get()
            if applies(kind) and settings["stall"] > born:
                log(f"{name} stalled")
                await asyncio.Event().wait()
            delay = settings["delay_ms"] / 1000 if applies(kind) else 0
            wait = at + delay - time.monotonic()
            if wait > 0:
                await asyncio.sleep(wait)
            if unit is None:
                ended = True
                if writer.can_write_eof():
                    writer.write_eof()
                else:
                    writer.close()
                return
            if close_frames and unit[:1] == b"\x88" and unit[2:4] == b"\x03\xe8":
                # Holding the close must also hold anything after it, including EOF.
                log(f"{name} held bytes close")
                await receipt_client_closed.wait()
                return
            drop_id = None
            if data_frames:
                for frame in data_frames.feed(unit):
                    for line in wire.data(frame):
                        log(f"{name} {line}")
            if frames:
                msg = message(unit)
                if audit and (line := audit(msg, upward)):
                    log(f"{name} {line}")
                    await pause_view(name, line)
                if upward:
                    note_request(name, msg, held)
                    drop_id = match_drop_reply(msg)
                    if gate := gate_on():
                        armed = gate.phase == "armed"
                        gate.request(msg)
                        if (armed and gate.phase == "matched" and gate.action == "refuse-float"
                                and isinstance(msg.get("payload"), dict)):
                            unit = invalid_float_frame(msg)
                elif lost and response_id(msg) in lost:
                    ended = True
                    log(f"{name} drop-reply cut")
                    raise DropReply
                elif (gate := gate_on()) and gate.capture(msg):
                    if gate.action == "cut":
                        gate.mark("cut")
                        raise DropReply
                    if gate.action == "refuse-float":
                        code = (msg.get("error") or {}).get("code")
                        gate.mark("refused" if code == "bad_request" else "not-refused")
                    else:
                        delivery = asyncio.create_task(gate.deliver(unit, writer))
                        deliveries.add(delivery)
                        delivery.add_done_callback(deliveries.discard)
                        continue
                elif held and (ms := held_delay(msg, held)) is not None:
                    log(f"{name} captured the held reply")
                    asyncio.create_task(late(unit, ms))
                    continue
            writer.write(unit)
            if drop_id is not None:
                # Wire IDs can repeat on other sockets and the gate may be cleared or rearmed before the reply.
                lost.add(drop_id)
                log(f"{name} drop-reply forwarded")
            await writer.drain()

    try:
        await gather_or_cancel(read(), write())
    finally:
        ended = True
        for delivery in deliveries:
            delivery.cancel()
        await asyncio.gather(*deliveries, return_exceptions=True)


async def handle(client_r, client_w, server, audit, gates=None, *, wire=None):
    global opened
    opened += 1
    n = opened
    accepted_at = time.monotonic_ns() if audit else None
    born = settings["stall"]
    try:
        server_r, server_w = await asyncio.open_unix_connection(server)
    except (FileNotFoundError, ConnectionRefusedError):
        # The relay stays up across a lab server restart.
        log(f"conn {n} server unavailable")
        client_w.close()
        return
    if accepted_at is not None:
        log(f"conn {n} awaiting upgrade at {accepted_at} ns")
    kind = None

    def gate_on():
        return gates.on(n) if gates is not None and kind == "control" else None

    try:
        # A socket read can split the upgrade or include the first frame.
        head = await client_r.readuntil(b"\r\n\r\n")
        if wire:
            traffic["up"] += len(head)
        if head.startswith(b"GET /api/data"):
            kind = "data"
        elif head.startswith(b"GET /api/control"):
            kind = "control"
        else:
            kind = "other"
        log(f"conn {n} {kind} opened")
        server_w.write(head)
        await server_w.drain()
        held: dict[str, int] = {}
        lost: set[str] = set()
        hold_bytes_close = (kind == "data" and settings.get("hold_bytes_close") is True
                            and re.search(rb"^sec-websocket-protocol:[ \t]*rex\.data\.bytes\.v1[ \t]*\r$",
                                          head, re.I | re.M) is not None)
        receipt_client_closed = asyncio.Event() if hold_bytes_close else None
        await gather_or_cancel(pump(f"conn {n} {kind} up", client_r, server_w, kind, born, True, held, audit, lost,
                                    gate_on, wire=wire, receipt_client_closed=receipt_client_closed),
                               pump(f"conn {n} {kind} down", server_r, client_w, kind, born, False, held, audit, lost,
                                    gate_on, wire=wire, receipt_client_closed=receipt_client_closed))
    except (DropReply, ConnectionError, OSError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
        pass
    finally:
        if gate := gate_on():
            gate.cancel()
        if kind is None:
            kind = "other"
            log(f"conn {n} {kind} opened")
        log(f"conn {n} {kind} closed")
        for w in (client_w, server_w):
            w.close()


async def main(listen, server, control, audit_factory, tcp_port=None, *, perf=False, tls_dir=None):
    # The first connection can arrive as soon as the socket is published.
    ready = asyncio.Event()
    gates = ReplyGates()
    asyncio.create_task(watch(control, ready, gates))
    await ready.wait()

    if perf:
        from perf_wire import WireAudit, peer_name
        # Sample on demand. Logging every chunk would perturb the measured traffic.
        asyncio.get_running_loop().add_signal_handler(
            signal.SIGUSR1, lambda: log(f"traffic {time.monotonic_ns()} {traffic['up']} {traffic['down']}"))
    tls = None
    if tls_dir is not None:
        import ssl

        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(tls_dir / "leaf.pem", tls_dir / "leaf.key")

    async def accept(reader, writer):
        wire = WireAudit(peer_name(writer)) if perf else None
        if tls:
            # Observe alerts even when the handshake fails before Rex sees a byte.
            try:
                await writer.start_tls(tls, ssl_handshake_timeout=5)
            except (OSError, TimeoutError) as error:
                if isinstance(error, ssl.SSLError) and error.reason == "TLSV1_ALERT_UNKNOWN_CA":
                    log("tls rejected unknown CA")
                writer.close()
                return
            log("tls accepted")
        audit = wire.control if wire else audit_factory(writer.get_extra_info("socket")) if audit_factory else None
        await handle(reader, writer, server, audit, gates, wire=wire)

    if tcp_port is None:
        relay = await asyncio.start_unix_server(accept, path=listen)
    else:
        relay = await asyncio.start_server(accept, host="127.0.0.1", port=tcp_port)
    if audit_factory:
        log(f"listening at {time.monotonic_ns()} ns")
    if tcp_port is not None:
        Path(listen).touch(exist_ok=False)
    log(f"relaying {listen} to {server}")
    async with relay:
        await relay.serve_forever()


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser()
    parser.add_argument("listen")
    parser.add_argument("server")
    parser.add_argument("control")
    audits = parser.add_mutually_exclusive_group()
    audits.add_argument("--audit-resume", dest="audit_factory", action="store_const", const=lambda _: audit_resume)
    audits.add_argument("--audit-ownership", dest="audit_factory", action="store_const", const=OwnershipAudit.from_socket)
    audits.add_argument("--audit-requests", dest="audit_factory", action="store_const", const=RequestAudit.from_socket)
    audits.add_argument("--audit-size-requests", dest="audit_factory", action="store_const",
                        const=SizeRequestAudit.from_socket)
    parser.add_argument("--tcp-port", type=int)
    audits.add_argument("--audit-perf", action="store_true")
    parser.add_argument("--tls-dir", type=Path)
    args = parser.parse_args()
    asyncio.run(main(args.listen, args.server, args.control, args.audit_factory, args.tcp_port,
                     perf=args.audit_perf, tls_dir=args.tls_dir))
