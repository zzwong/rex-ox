"""Count-only proof that the measured workspace received the fixture's reply."""

import hashlib
import os
import re
import socket
import struct
from pathlib import Path

from ownership_audit import identity_tag
from terminal_workload import marker

MARKER = re.compile(rb"RXBENCH[0-9]{8}")


def marker_tag(value):
    return hashlib.sha256(value).hexdigest()[:24]


def peer_name(writer):
    peer = writer.get_extra_info("peername")
    if isinstance(peer, tuple):
        return f"tcp:{peer[1]}:{writer.get_extra_info('sockname')[1]}"
    sock = writer.get_extra_info("socket")
    pid, uid, _ = struct.unpack("3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
    return f"pid:{pid}" if uid == os.getuid() else "unknown"


def process_peers(pid, *, tcp):
    peers = {f"pid:{pid}"}
    if not tcp:
        return peers
    proc = Path(f"/proc/{pid}")
    inodes = set()
    for fd in (proc / "fd").iterdir():
        try:
            dest = fd.readlink().as_posix()
        except FileNotFoundError:
            continue
        if dest.startswith("socket:["):
            inodes.add(dest[8:-1])
    for line in (proc / "net/tcp").read_text().splitlines()[1:]:
        fields = line.split()
        if fields[3] == "01" and fields[9] in inodes:
            source, dest = fields[1:3]
            peers.add(f"tcp:{int(source.split(':')[1], 16)}:{int(dest.split(':')[1], 16)}")
    return peers


class WireAudit:
    def __init__(self, peer):
        self.peer = peer
        self.upgrade = False
        self.welcomed = False
        self.first_binary = True
        self.tail = b""
        self.markers = set()

    def control(self, msg, upward):
        if upward or not msg or msg.get("type") != "welcome":
            return None
        revision = msg.get("api_revision")
        client = msg.get("client")
        if type(revision) is int and isinstance(client, dict) and (tag := identity_tag(client.get("id"))) != "-":
            return f"perf welcome r{revision} client={tag} peer={self.peer}"
        return None

    def data(self, unit):
        if unit.startswith(b"HTTP/"):
            self.upgrade = unit.split(b" ", 2)[:2] == [b"HTTP/1.1", b"101"]
            return []
        if not self.upgrade or not unit or unit[0] & 0x0f not in (0, 2):
            return []
        size = unit[1] & 0x7f
        payload = unit[{126: 4, 127: 10}.get(size, 2):]
        if self.first_binary:
            self.first_binary = False
            self.welcomed = unit[0] == 0x82 and len(payload) == 32 and payload.startswith(b"\x81")
            return [f"perf data welcome peer={self.peer}"] if self.welcomed else []
        if not self.welcomed:
            return []
        buf = self.tail + payload
        self.tail = buf[-14:]
        tags = {marker_tag(m.group()) for m in MARKER.finditer(buf)} - self.markers
        self.markers.update(tags)
        return [f"perf data marker={tag} peer={self.peer}" for tag in sorted(tags)]


def attachment_proof(trace, rows, peers, revision, token, *, distinct=False):
    closed = set(re.findall(r" conn (\d+) (?:control|data) closed$", trace, re.M))
    attached = {identity_tag(row["client_id"]) for row in rows if row["connection_state"] == "connected"}
    welcomes = re.findall(r" conn (\d+) control down perf welcome r(\d+) client=([a-f0-9]+) peer=(\S+)$", trace, re.M)
    workspace = [(conn, pin) for conn, pin, tag, peer in welcomes if conn not in closed and tag in attached and peer in peers]
    streams = re.findall(r" conn (\d+) data down perf data welcome peer=(\S+)$", trace, re.M)
    replies = re.findall(r" conn (\d+) data down perf data marker=([a-f0-9]+) peer=(\S+)$", trace, re.M)
    proof = {(conn, peer) for conn, tag, peer in replies if tag == marker_tag(marker(token)) and peer in peers
             and conn not in closed}
    live = proof.intersection(streams)
    if len(workspace) == 1 and int(workspace[0][1]) == revision and live:
        result = {"api_revision": revision, "welcomes": 1, "data_streams": len(live)}
        if distinct:
            if len(live) != 1:
                return None
            result.update(control_connection=int(workspace[0][0]), data_connection=int(next(iter(live))[0]))
        return result
    return None


def rejected_certificate(trace, exit_status):
    return (exit_status != 0 and " tls rejected unknown CA\n" in trace and " tls accepted\n" not in trace
            and " perf welcome " not in trace and " perf data welcome " not in trace)