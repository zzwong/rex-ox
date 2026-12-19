"""Private relay control and bounded local Rex control WebSockets."""

import base64
import contextlib
import hashlib
import io
import json
import os
import secrets
import socket
import struct
import sys
import time

from http.client import parse_headers

from lab import relay_settings, relay_start


class BenchRelay:
    def __init__(self, lab, *, audit=False, tcp_port=None, audit_perf=False, tls_dir=None):
        self.lab = lab
        self.audit = audit
        self.tcp_port = tcp_port
        self.perf_options = {"audit_perf": True, "tls_dir": tls_dir} if audit_perf else {}
        self.delay_ms = None

    def start(self):
        with contextlib.redirect_stdout(sys.stderr):
            relay_start(self.lab, audit_resume=self.audit, tcp_port=self.tcp_port, **self.perf_options)
        self.delay_ms = 0

    def stop(self):
        self.lab.reap("relay")
        self.lab.relay_sock.unlink(missing_ok=True)
        self.delay_ms = None

    def delay(self, rtt_ms):
        if self.delay_ms is None:
            self.start()
        delay_ms = rtt_ms // 2
        if delay_ms != self.delay_ms:
            log = self.lab.dir / "logs/relay.log"
            with log.open() as stream, contextlib.redirect_stdout(sys.stderr):
                stream.seek(0, 2)
                relay_settings(self.lab, delay_ms=delay_ms, only="all")
                self.lab.wait(lambda: any(" settings " in line and f"'delay_ms': {delay_ms}," in line
                                          for line in stream.readlines()),
                              5, "relay to apply delay", self.lab.children["relay"])
            self.delay_ms = delay_ms


PROTOCOL = "rex.control.v1"
FRAME_LIMIT = 1024 * 1024
TIMEOUT = 5


class ControlSocket:
    """One Unix WebSocket, without reconnects or a background reader."""

    def __init__(self, path, revision, name, *, expected_pid=None):
        self.path = path
        self.revision = revision
        self.name = name
        self.expected_pid = expected_pid

    def __enter__(self):
        deadline = time.monotonic() + TIMEOUT
        with contextlib.ExitStack() as stack:
            self.sock = stack.enter_context(socket.socket(socket.AF_UNIX))
            self.set_deadline(deadline)
            self.sock.connect(str(self.path))
            if self.expected_pid is not None:
                pid, uid, _ = struct.unpack('3i', self.sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
                if (pid, uid) != (self.expected_pid, os.getuid()):
                    raise ValueError("control socket is not the lab's server")
            self.stream = stack.enter_context(self.sock.makefile("rb"))
            self.upgrade(deadline)
            self.send_json({"type": "hello", "api_min_revision": 20, "api_revision": self.revision,
                            "client": {"kind": "other", "platform": "linux", "name": self.name, "version": "1"}},
                           deadline)
            self.accept_welcome(self.message(deadline))
            self.connections = stack.pop_all()
        return self

    def __exit__(self, *exc):
        self.connections.close()

    def set_deadline(self, deadline):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("Rex control deadline expired")
        self.sock.settimeout(remaining)

    def upgrade(self, deadline, *, path="/api/control", protocol=PROTOCOL):
        nonce = base64.b64encode(secrets.token_bytes(16))
        self.set_deadline(deadline)
        self.sock.sendall(f"GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\n"
                          f"Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
                          f"Sec-WebSocket-Protocol: {protocol}\r\nSec-WebSocket-Key: ".encode() + nonce + b"\r\n\r\n")
        head = bytearray()
        while len(head) < 8192 and not head.endswith(b"\r\n\r\n"):
            head.extend(self.read(1, deadline))
        if not head.endswith(b"\r\n\r\n"):
            raise ValueError("oversized Rex upgrade header")
        stream = io.BytesIO(head)
        status = stream.readline().split()
        headers = parse_headers(stream)
        connection = {token.strip().lower() for value in headers.get_all("Connection", [])
                      for token in value.split(",")}
        accept = base64.b64encode(hashlib.sha1(nonce + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest()).decode()
        if (status[:2] != [b"HTTP/1.1", b"101"] or headers.get("Upgrade", "").strip().lower() != "websocket"
                or "upgrade" not in connection or headers.get("Sec-WebSocket-Accept") != accept
                or headers.get("Sec-WebSocket-Protocol") != protocol or "Sec-WebSocket-Extensions" in headers):
            raise ValueError("Rex did not upgrade the probe WebSocket")

    def send(self, opcode, data, deadline):
        length = len(data)
        if length > FRAME_LIMIT or (opcode >= 8 and length > 125):
            raise ValueError("oversized outgoing Rex WebSocket frame")
        mask = secrets.token_bytes(4)
        if length < 126:
            size = bytes([128 + length])
        elif length <= 65535:
            size = b"\xfe" + struct.pack("!H", length)
        else:
            size = b"\xff" + struct.pack("!Q", length)
        frame = bytes([128 + opcode]) + size + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        self.set_deadline(deadline)
        self.sock.sendall(frame)

    def read(self, size, deadline):
        result = bytearray()
        while len(result) < size:
            self.set_deadline(deadline)
            chunk = self.stream.read1(size - len(result))
            if not chunk:
                raise ValueError("Rex closed the control probe")
            result.extend(chunk)
        return bytes(result)

    def receive(self, deadline):
        flags, length = self.read(2, deadline)
        opcode = flags & 15
        final = bool(flags & 128)
        if flags & 0x70 or length & 128 or (opcode >= 8 and (not final or length > 125)):
            raise ValueError("unsupported Rex WebSocket framing")
        if length == 126:
            length = int.from_bytes(self.read(2, deadline), "big")
        elif length == 127:
            length = int.from_bytes(self.read(8, deadline), "big")
        if length > FRAME_LIMIT:
            raise ValueError("oversized Rex WebSocket frame")
        return final, opcode, self.read(length, deadline)

    def send_json(self, payload, deadline):
        self.send(1, json.dumps(payload).encode(), deadline)

    def message(self, deadline):
        data = bytearray()
        expected_opcode = 1  # Text, followed by continuation frames if fragmented.
        while True:
            final, opcode, payload = self.receive(deadline)
            if opcode == 9:
                self.send(10, payload, deadline)
            elif opcode == 8:
                raise ValueError("Rex closed the control probe")
            elif opcode == expected_opcode:
                if len(data) + len(payload) > FRAME_LIMIT:
                    raise ValueError("oversized Rex WebSocket message")
                data.extend(payload)
                if final:
                    break
                expected_opcode = 0
            elif opcode != 10:
                raise ValueError("unexpected Rex WebSocket opcode")
        try:
            message = json.loads(data.decode("utf-8"))
        except (ValueError, RecursionError):
            raise ValueError("invalid Rex control JSON") from None
        if not isinstance(message, dict):
            raise ValueError("unexpected Rex control message")
        return message


class ControlPing(ControlSocket):
    """One local control WebSocket, so the samples omit CLI/upgrade cost."""

    def __init__(self, path, revision):
        super().__init__(path, revision, "terminal-bench-rtt")

    def accept_welcome(self, message):
        if message.get("type") != "welcome":
            raise ValueError("Rex did not welcome the relay RTT probe")

    def sample(self):
        token = secrets.token_bytes(8)
        start = time.monotonic_ns()
        deadline = time.monotonic() + TIMEOUT
        self.send(9, token, deadline)
        while time.monotonic_ns() - start < 5_000_000_000:
            _, opcode, payload = self.receive(deadline)
            if opcode == 10 and payload == token:
                return (time.monotonic_ns() - start) / 1e6
            if opcode == 9:
                self.send(10, payload, deadline)
            if opcode == 8:
                break
        raise ValueError("no matching Rex WebSocket pong for relay RTT probe")
