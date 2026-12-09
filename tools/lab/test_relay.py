"""The relay's rate limit and the lost-reply gate on real Unix sockets."""

import asyncio
import io
import json
import os
import struct
import tempfile
import time
import unittest
from contextlib import redirect_stdout, suppress
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import relay
from lab import arm_drop_reply, relay_settings
from ownership_audit import identity_tag
from ownership_fixture import publish
from socket_fixture import socket_directory


class RelayRateTests(unittest.TestCase):
    def settings(self, **change):
        return patch.dict(relay.settings, {"rate_kib": 0, "only": "all", **change})

    def test_no_rate_never_waits(self):
        with self.settings():
            self.assertEqual(relay.paced(65536, "data"), 0.0)
        with self.settings(rate_kib=None):
            self.assertEqual(relay.paced(65536, "data"), 0.0)

    def test_a_rate_spaces_reads_by_their_size(self):
        with self.settings(rate_kib=512):
            self.assertEqual(relay.paced(65536, "data"), 0.125)
            self.assertEqual(relay.paced(524288, "control"), 1.0)
            self.assertEqual(relay.paced(0, "data"), 0.0)

    def test_only_limits_the_named_kind(self):
        with self.settings(rate_kib=64, only="data"):
            self.assertEqual(relay.paced(65536, "data"), 1.0)
            self.assertEqual(relay.paced(65536, "control"), 0.0)


METHOD = "private-method-fixture"
ID = "private-id-fixture"
HEAD = b"HTTP/1.1 101 Switching Protocols\r\n\r\n"


def frame(masked=False, **message):
    payload = json.dumps(message, separators=(",", ":")).encode()
    flag = 0x80 if masked else 0
    head = (bytes((0x81, flag | len(payload))) if len(payload) < 126
            else struct.pack(">BBH", 0x81, flag | 126, len(payload)))
    if not masked:
        return head + payload
    mask = b"abcd"
    return head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload))


REQUEST = frame(True, type="request", id=ID, method=METHOD, payload=["private-command-fixture"])
REPLY = frame(type="response", id=ID, payload={"token": "private-token-fixture"})


class DropReplyTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        directory = Path(self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp")))
        self.lab = SimpleNamespace(dir=directory)
        self.incoming = asyncio.Queue()
        self.log_lines = []
        self.public = io.StringIO()
        self.settings_seen = asyncio.Event()
        self.gates = relay.ReplyGates()
        self.handlers = set()
        self.writers = []
        self.audit = relay.audit_resume
        self.enterContext(patch("relay.settings", dict(relay.settings)))
        self.enterContext(patch("relay.opened", 0))
        self.enterContext(patch("relay.drop_reply_armed", False))
        self.enterContext(patch("relay.hold_seen", 0))
        self.enterContext(patch("relay.log", side_effect=self.log))
        self.enterContext(redirect_stdout(self.public))
        sockets = self.enterContext(socket_directory("s.sock", "r.sock", "startup/r.sock"))
        origin = sockets / "s.sock"
        self.listen = sockets / "r.sock"
        self.startup_socket = sockets / "startup/r.sock"
        self.server = await asyncio.start_unix_server(self.accept, path=origin)
        self.addCleanup(self.server.close)

        async def handle(reader, writer):
            task = asyncio.current_task()
            self.handlers.add(task)
            try:
                await relay.handle(reader, writer, origin, self.audit, self.gates)
            finally:
                self.handlers.remove(task)

        self.proxy = await asyncio.start_unix_server(handle, path=self.listen)
        self.addCleanup(self.proxy.close)
        self.watch = asyncio.create_task(relay.watch(directory / "relay.json", gates=self.gates))

    async def asyncTearDown(self):
        self.watch.cancel()
        with suppress(asyncio.CancelledError):
            await self.watch
        for writer in self.writers:
            writer.close()
            await writer.wait_closed()
        for listener in (self.proxy, self.server):
            listener.close()
            await listener.wait_closed()
        if self.handlers:
            await asyncio.wait_for(asyncio.gather(*self.handlers), 2)

    def log(self, line):
        self.log_lines.append(line)
        if line.startswith("settings "):
            self.settings_seen.set()

    def accept(self, reader, writer):
        self.writers.append(writer)
        self.incoming.put_nowait((reader, writer))

    async def configure(self, change):
        self.settings_seen.clear()
        change()
        await asyncio.wait_for(self.settings_seen.wait(), 2)

    async def arm(self):
        await self.configure(lambda: arm_drop_reply(self.lab, METHOD))

    async def pair(self, kind="control", *, listen=None, subprotocol=None):
        client_r, client_w = await asyncio.open_unix_connection(listen or self.listen)
        self.writers.append(client_w)
        header = f"Sec-WebSocket-Protocol: {subprotocol}\r\n" if subprotocol else ""
        upgrade = f"GET /api/{kind} HTTP/1.1\r\n{header}\r\n".encode()
        client_w.write(upgrade)
        server_r, server_w = await asyncio.wait_for(self.incoming.get(), 2)
        self.assertEqual(await asyncio.wait_for(server_r.readuntil(b"\r\n\r\n"), 2), upgrade)
        await self.forward(server_w, client_r, HEAD)
        return client_r, client_w, server_r, server_w

    async def forward(self, writer, reader, wire):
        writer.write(wire)
        await writer.drain()
        self.assertEqual(await asyncio.wait_for(reader.readexactly(len(wire)), 2), wire)

    async def cut(self, client_r, server_r):
        for reader in (client_r, server_r):
            self.assertEqual(await asyncio.wait_for(reader.read(), 2), b"")

    async def test_split_upgrade_preserves_the_control_client_audit(self):
        client_r, client_w = await asyncio.open_unix_connection(self.listen)
        self.writers.append(client_w)
        client_w.write(b"GET /api/co")
        server_r, server_w = await asyncio.wait_for(self.incoming.get(), 2)
        client_w.write(b"ntrol HTTP/1.1\r\n\r\n")
        self.assertEqual(await asyncio.wait_for(server_r.readuntil(b"\r\n\r\n"), 2),
                         b"GET /api/control HTTP/1.1\r\n\r\n")
        await self.forward(server_w, client_r, HEAD)
        await self.forward(client_w, server_r, frame(True, type="hello", client={"kind": "app"}))
        self.assertIn("conn 1 control up hello other", self.log_lines)

    async def test_holds_only_normal_bytes_closes_on_new_connections(self):
        protocol = "rex.data.bytes.v1"
        normal = b"\x88\x02\x03\xe8"
        old_r, _, _, old_w = await self.pair("data", subprotocol=protocol)
        await self.configure(lambda: relay_settings(self.lab, hold_bytes_close=True))
        await self.forward(old_w, old_r, normal)
        term_r, _, _, term_w = await self.pair("data")
        await self.forward(term_w, term_r, normal)
        failed_r, _, _, failed_w = await self.pair("data", subprotocol=protocol)
        await self.forward(failed_w, failed_r, b"\x88\x02\x03\xf3")

        client_r, client_w, server_r, server_w = await self.pair("data", subprotocol=protocol)
        await self.forward(client_w, server_r, b"\x82\x80abcd")  # Empty upload end marker.
        server_w.write(normal[:3])
        await server_w.drain()
        server_w.write(normal[3:])
        server_w.write_eof()
        async with asyncio.timeout(2):
            while "conn 4 data down held bytes close" not in self.log_lines:
                await asyncio.sleep(0.01)
        with self.assertRaises(TimeoutError):
            await asyncio.wait_for(client_r.read(1), 0.05)
        client_w.close()
        await client_w.wait_closed()
        self.assertEqual(await asyncio.wait_for(server_r.read(), 2), b"")

    async def test_view_pause_keeps_downstream_order_and_leaves_other_traffic_open(self):
        self.audit = lambda msg, upward: msg.get("summary") if msg and not upward else None
        client_r, client_w, server_r, server_w = await self.pair()
        peer_r, _, _, peer_w = await self.pair()
        await self.configure(lambda: relay_settings(self.lab, pause_view={"conn": 1, "session": "S", "after": 2}))
        stale = frame(type="event", summary="view session=S revision=2")
        other = frame(type="event", summary="view session=U revision=3")
        held = frame(type="event", summary="view session=S revision=3")
        await self.forward(server_w, client_r, stale)
        await self.forward(server_w, client_r, other)
        await self.forward(peer_w, peer_r, held)
        server_w.write(held + REPLY)
        async with asyncio.timeout(2):
            while "conn 1 control down paused view revision=3" not in self.log_lines:
                await asyncio.sleep(0.01)
        await self.forward(client_w, server_r, REQUEST)
        with self.assertRaises(TimeoutError):
            await asyncio.wait_for(client_r.read(1), 0.05)
        await self.configure(lambda: relay_settings(self.lab, pause_view=None))
        self.assertEqual(await asyncio.wait_for(client_r.readexactly(len(held + REPLY)), 2), held + REPLY)

    async def test_startup_hold_delays_the_first_reply(self):
        directory = self.lab.dir / "startup"
        directory.mkdir()
        relay_settings(SimpleNamespace(dir=directory), hold={"method": METHOD, "nth": 1, "ms": 50})
        listen = self.startup_socket
        listen.parent.mkdir()
        origin = self.server.sockets[0].getsockname()
        task = asyncio.create_task(relay.main(listen, origin, directory / "relay.json", lambda _: relay.audit_resume))
        try:
            async with asyncio.timeout(2):
                while not listen.exists():
                    await asyncio.sleep(0.01)
            client_r, client_w, server_r, server_w = await self.pair(listen=listen)
            await self.forward(client_w, server_r, REQUEST)
            event = frame(type="event")
            before = time.monotonic_ns()
            server_w.write(REPLY + event)
            self.assertEqual(await asyncio.wait_for(client_r.readexactly(len(event)), 2), event)
            self.assertEqual(await asyncio.wait_for(client_r.readexactly(len(REPLY)), 2), REPLY)
            prefix = "conn 1 control down released the held reply at "
            (release,) = [line.removeprefix(prefix) for line in self.log_lines if line.startswith(prefix)]
            released, duration = map(int, release.removesuffix(" ns").split(" ns after "))
            self.assertGreaterEqual(duration, 50_000_000)
            self.assertGreaterEqual(released, before + 50_000_000)
            self.assertLessEqual(released, time.monotonic_ns())
            client_w.close()
            server_w.close()
            async with asyncio.timeout(2):
                while "conn 1 control closed" not in self.log_lines:
                    await asyncio.sleep(0.01)
        finally:
            task.cancel()
            with suppress(asyncio.CancelledError):
                await task

    async def test_only_the_matching_reply_cuts_both_sockets_and_nothing_sensitive_is_logged(self):
        await self.arm()
        client_r, client_w, server_r, server_w = await self.pair()
        await self.forward(client_w, server_r, frame(True, type="request", id="other", method="server.version"))
        await self.forward(client_w, server_r, REQUEST)
        await self.forward(server_w, client_r, frame(type="event", id=ID, payload="private-input-fixture"))
        await self.forward(server_w, client_r, frame(type="response", id="other"))
        server_w.write(REPLY + frame(type="event"))
        await self.cut(client_r, server_r)
        self.assertIn("conn 1 control up drop-reply forwarded", self.log_lines)
        self.assertIn("conn 1 control down drop-reply cut", self.log_lines)
        self.assertNotIn("private-", "\n".join(self.log_lines) + self.public.getvalue())

    async def test_data_does_not_consume_the_gate_and_repeated_ids_are_connection_local(self):
        await self.arm()
        data_r, data_w, peer_r, peer_w = await self.pair(kind="data")
        await self.forward(data_w, peer_r, REQUEST)
        await self.forward(peer_w, data_r, REPLY)
        client_r, client_w, server_r, server_w = await self.pair()
        await self.forward(client_w, server_r, REQUEST)
        next_r, next_w, next_peer_r, next_peer_w = await self.pair()
        await self.forward(next_w, next_peer_r, REQUEST)
        await self.forward(next_peer_w, next_r, REPLY)
        server_w.write(REPLY)
        await self.cut(client_r, server_r)
        await self.forward(next_w, next_peer_r, REQUEST)
        await self.forward(next_peer_w, next_r, REPLY)
        self.assertEqual(sum(line.endswith("drop-reply cut") for line in self.log_lines), 1)

    async def test_a_reply_matched_by_both_gates_is_dropped_not_held(self):
        await self.configure(lambda: relay_settings(self.lab, hold={"method": METHOD, "nth": 1, "ms": 60000}))
        await self.arm()
        client_r, client_w, server_r, server_w = await self.pair()
        await self.forward(client_w, server_r, REQUEST)
        server_w.write(frame(type="response", id=ID, error={"code": "fixture-error"}))
        await self.cut(client_r, server_r)
        self.assertIn("conn 1 control down drop-reply cut", self.log_lines)

    async def test_clearing_preserves_the_in_flight_reply_match_and_the_same_method_can_be_rearmed(self):
        await self.arm()
        client_r, client_w, server_r, server_w = await self.pair()
        await self.forward(client_w, server_r, REQUEST)
        await self.configure(lambda: relay_settings(self.lab, drop_reply=None))
        server_w.write(REPLY)
        await self.cut(client_r, server_r)
        for conn in (2, 3):
            await self.arm()
            client_r, client_w, server_r, server_w = await self.pair()
            await self.forward(client_w, server_r, REQUEST)
            server_w.write(REPLY)
            await self.cut(client_r, server_r)
            self.assertIn(f"conn {conn} control down drop-reply cut", self.log_lines)

    async def gate(self, config):
        await self.configure(lambda: publish(self.lab.dir / "relay.json", {"reply_gate": config}))

    async def phase(self, conn, phase):
        expected = f"conn {conn} reply-gate {phase}"
        async with asyncio.timeout(2):
            while expected not in self.log_lines:
                await asyncio.sleep(0.01)

    async def test_workspace_gate_buffers_only_the_matching_nested_reply(self):
        origin = await self.pair()
        other = await self.pair()
        conf = {"epoch": 1, "conn": 1, "selector": "block.method/write", "action": "hold"}
        await self.gate(conf)
        request = frame(True, type="request", method="block.method", id=ID, payload={"method": "write", "args": "secret"})
        ignored = frame(True, type="request", method="block.method", id=ID, payload={"method": "resize"})
        client_r, client_w, server_r, server_w = origin
        await self.forward(client_w, server_r, ignored)
        await self.forward(server_w, client_r, REPLY)
        await self.forward(client_w, server_r, frame(True, type="request", method="block.method/write", id=ID))
        await self.forward(server_w, client_r, REPLY)
        await self.forward(client_w, server_r, request)
        self.assertIn("conn 1 reply-gate matched", self.log_lines)
        self.assertNotIn("conn 1 reply-gate captured", self.log_lines)
        await self.forward(other[1], other[2], request)
        await self.forward(other[3], other[0], REPLY)
        event = frame(type="event")
        server_w.write(REPLY + event)
        self.assertEqual(await asyncio.wait_for(client_r.readexactly(len(event)), 2), event)
        await self.phase(1, "captured")
        await self.gate({**conf, "epoch": 2, "release": True})
        self.assertNotIn("conn 1 reply-gate release", self.log_lines)
        await self.gate({**conf, "release": True})
        self.assertEqual(await asyncio.wait_for(client_r.readexactly(len(REPLY)), 2), REPLY)
        await self.phase(1, "released")
        await self.forward(client_w, server_r, request)
        await self.forward(server_w, client_r, REPLY)
        public = "\n".join(self.log_lines)
        self.assertNotIn("private-", public)
        self.assertNotIn("secret", public)

    async def test_float_refusal_only_rewrites_one_request_and_forwards_rexs_reply(self):
        client_r, client_w, server_r, server_w = await self.pair()
        other_r, other_w, other_peer_r, other_peer_w = await self.pair()
        method = "session.float_block"
        await self.gate({"epoch": 1, "conn": 1, "selector": method, "action": "refuse-float"})
        request = {"type": "request", "method": method, "id": ID,
                   "payload": {"block_id": "pane", "session_id": "session", "bounds": [0.15, 0.12, 0.7, 0.72]}}
        unit = frame(True, **request)
        refusal = frame(type="response", id=ID, error={"code": "bad_request"})
        await self.forward(other_w, other_peer_r, unit)
        await self.forward(other_peer_w, other_r, REPLY)
        client_w.write(unit)
        await client_w.drain()
        reader = relay.Frames(False)
        async with asyncio.timeout(2):
            while not (frames := reader.feed(await server_r.read(65536))):
                pass
        (rewritten,) = frames
        self.assertTrue(rewritten[1] & 0x80)
        self.assertEqual(relay.message(rewritten), {
            **request, "payload": {**request["payload"], "bounds": [0.8, 0.8, 0.5, 0.5]}})
        await self.forward(server_w, client_r, refusal)
        await self.phase(1, "refused")
        await self.forward(client_w, server_r, unit)
        await self.forward(server_w, client_r, REPLY)

    async def test_clear_cancels_and_only_a_fresh_epoch_rearms(self):
        c1 = await self.pair()
        c2 = await self.pair()
        conf = {"epoch": 1, "conn": 1, "selector": "session.view", "action": "hold", "nth": 2}
        await self.gate(conf)
        request = frame(True, type="request", id=ID, method="session.view")
        await self.forward(c1[1], c1[2], request)
        await self.forward(c1[3], c1[0], REPLY)
        await self.forward(c1[1], c1[2], request)
        c1[3].write(REPLY)
        await self.phase(1, "captured")
        await self.gate(None)
        await self.phase(1, "cancelled")
        self.assertEqual(await asyncio.wait_for(c1[0].read(), 2), b"")
        await self.gate(conf)
        self.assertEqual(self.log_lines.count("conn 1 reply-gate armed"), 1)
        await self.gate({**conf, "epoch": 2, "conn": 2, "action": "cut", "nth": 1})
        await self.forward(c2[1], c2[2], request)
        c2[3].write(REPLY)
        await self.cut(c2[0], c2[2])
        await self.phase(2, "captured")
        await self.phase(2, "cut")

    async def test_disconnect_cancels_capture_and_late_release_cannot_revive_it(self):
        client_r, client_w, server_r, server_w = await self.pair()
        conf = {"epoch": 1, "conn": 1, "selector": "session.attach", "action": "hold"}
        await self.gate(conf)
        await self.forward(client_w, server_r, frame(True, type="request", id=ID, method="session.attach"))
        server_w.write(REPLY)
        await self.phase(1, "captured")
        client_w.close()
        await client_w.wait_closed()
        await self.phase(1, "cancelled")
        await self.gate({**conf, "release": True})
        self.assertNotIn("conn 1 reply-gate released", self.log_lines)
        self.assertEqual(await asyncio.wait_for(server_r.read(), 2), b"")

    async def test_expired_gate_discards_a_captured_reply(self):
        client_r, client_w, server_r, server_w = await self.pair()
        with patch("relay.GATE_TIMEOUT", 0.35):
            await self.gate({"epoch": 1, "conn": 1, "selector": "session.view", "action": "hold"})
        await self.forward(client_w, server_r, frame(True, type="request", id=ID, method="session.view"))
        server_w.write(REPLY)
        await self.phase(1, "captured")
        await self.phase(1, "expired")
        self.assertEqual(await asyncio.wait_for(client_r.read(), 2), b"")

    async def close_preflight(self, held_method, selector):
        client_r, client_w, server_r, server_w = await self.pair()
        other_r, other_w, other_server_r, other_server_w = await self.pair()
        session = {"session_id": "private-target"}
        config = {"epoch": 1, "conn": 1, "selector": selector, "action": "hold",
                  "session": identity_tag(session["session_id"])}
        await self.gate(config)

        def request(method, payload=session, request_id=ID):
            return frame(True, type="request", id=request_id, method=method, payload=payload)

        async def pass_through(method, payload=session, request_id=ID):
            await self.forward(client_w, server_r, request(method, payload, request_id))
            await self.forward(server_w, client_r, frame(type="response", id=request_id, payload={}))

        await pass_through("session.view")
        await pass_through("session.list_blocks")
        await pass_through("session.attach", {"session_id": "private-unrelated"})
        await pass_through("session.attach", {**session, "extra": True})
        view = {**session, "revision": 3, "secret": "sentinel", "windows": [{
            "window_id": "private-tab", "layers": [{"blocks": [{"block_id": "private-block"}]}],
        }]}
        target_only = selector == "close-tab/attach"
        reads = [("session.attach", session, {"view": view})]
        if not target_only:
            reads.extend((
                ("session.list", {}, {"sessions": [session, {"session_id": "private-standby"}]}),
                ("session.list_blocks", session, {"blocks": [{"block_id": "private-block", "window_id": "private-tab"}]}),
                ("session.view", session, view)))
        for method, args, result in reads:
            await self.forward(client_w, server_r, request(method, args))
            reply = frame(type="response", id=ID, payload=result)
            if method != held_method:
                await self.forward(server_w, client_r, reply)
                continue
            await self.forward(other_w, other_server_r, request(method, args))
            await self.forward(other_server_w, other_r, reply)
            await self.forward(server_w, client_r, frame(type="response", id="private-unrelated", payload=result))
            server_w.write(reply)
            await self.phase(1, "captured")
            await pass_through("session.view", request_id="private-background")
            if held_method == "session.list_blocks":
                self.assertFalse(any("close-preflight reply session.view" in line for line in self.log_lines))
            await self.gate({**config, "session": identity_tag("private-other"), "release": True})
            self.assertNotIn("conn 1 reply-gate release", self.log_lines)
            await self.gate({**config, "release": True})
            self.assertEqual(await asyncio.wait_for(client_r.readexactly(len(reply)), 2), reply)
            await self.phase(1, "released")
        method = "session.close_window" if target_only else "session.destroy"
        close = {**session, "undoable": True}
        if target_only:
            close["window_id"] = "private-tab"
        await self.forward(client_w, server_r, request(method, close))
        await self.forward(server_w, client_r, frame(type="response", id="private-unrelated", payload={}))
        await self.forward(server_w, client_r, frame(type="response", id=ID, payload={}))
        await pass_through("session.attach")
        self.assertEqual(self.log_lines.count("conn 1 reply-gate captured"), 1)
        notes = [line.split("close-preflight ", 1)[1] for line in self.log_lines if "close-preflight " in line]
        self.assertEqual([line.split()[:2] for line in notes],
                         [["reply", read] for read, _, _ in reads] + [["request", method], ["reply", method]])
        tab, block = map(identity_tag, ("private-tab", "private-block"))
        self.assertTrue(notes[0].endswith(f"revision=3 tabs={tab}:{block}"))
        if not target_only:
            self.assertTrue(notes[2].endswith(f"blocks={block}:{tab}"))
            self.assertTrue(notes[3].endswith(f"revision=3 tabs={tab}:{block}"))
        self.assertEqual(notes[-2], f"request {method} undoable=True tab={tab if target_only else '-'}")
        self.assertEqual(notes[-1], f"reply {method} accepted")
        public = "\n".join(self.log_lines)
        self.assertNotIn("private-", public)
        self.assertNotIn("sentinel", public)

    async def test_close_attach_gate_holds_only_the_target_snapshot_and_tracks_the_close(self):
        await self.close_preflight("session.attach", "close-tab/attach")

    async def test_close_inventory_gate_follows_the_preflight_and_the_later_view(self):
        await self.close_preflight("session.list_blocks", "close-tab/inventory")

    async def test_close_final_view_gate_ignores_unrelated_reads_and_sockets(self):
        await self.close_preflight("session.view", "close-tab/final-view")


if __name__ == "__main__":
    unittest.main()
