"""Exercise TUI transfers against isolated servers through the outer PTY."""

import json
import os
from pathlib import Path
import re
import shlex
import sys
import unittest
import time
from contextlib import ExitStack, contextmanager, suppress
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from test_tui import GRID, SERVERS, TUI, TuiLab
from core import Lab
from lab import TuiServerChecks, api_revision_env, endpoint
from ownership_probe import ControlPeer
from transfer_fixture import (
    BYTE_CAP, DOWNLOAD, ENTRY_CAP, MIB, TRANSFER_TIMEOUT, UPLOAD,
    TransferAudit, contents, entry_tree, names, sparse_file, wait_until,
)
from tui import Mirror, Pty, Script, TuiError, grid_text, host_modes

SNAPSHOT = os.environ.get("REX_LAB_TUI_REVIEW_SNAPSHOT")


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiTransfer(TuiLab):
    name = "transfer"

    def run_steps(self, revision, *steps):
        log = self.lab_dir / "logs/relay.log"
        offset = log.stat().st_size
        name = f"transfer-{offset}"
        try:
            self.lab("tui", "--bin", TUI, "--grid-bin", GRID, "--host", "legacy", "--session", "transfer",
                     "--api-revision", revision, "--relay", "--size", "120x28", "--timeout", "12",
                     "--out", name, "--synthetic", "wait-grid:lab$", *steps, "detach", "restored",
                     timeout=120)
        except AssertionError as error:
            result = self.lab_dir / f"{name}.result.json"
            if result.exists():
                error.add_note(result.read_text())
            grid = self.lab_dir / f"{name}.last-grid.json"
            if grid.exists():
                error.add_note("\n".join(grid_text(json.loads(grid.read_text()))))
            raise
        with log.open() as stream:
            stream.seek(offset)
            wire = stream.read()
        self.assertEqual(set(re.findall(r"down welcome r(\d+)$", wire, re.M)), {str(revision)}, wire)

    @staticmethod
    def offer(key, local, remote):
        upload = key == "u"
        return [f"bytes:1d{ord(key):02x}",
                "wait-grid:Local source" if upload else "wait-grid:Local destination",
                f"text:{local}", "key:enter",
                "wait-grid:Rex server destination" if upload else "wait-grid:Rex server source",
                f"text:{remote}", "key:enter",
                "wait-grid:Confirm upload" if upload else "wait-grid:Confirm download", "wait-grid:y confirm"]

    @staticmethod
    def report(state, detail):
        return [f"wait-grid:{state} · ^] t", "bytes:1d74", f"wait-grid:{detail}", "key:esc",
                f"wait-grid:{state} · ^] t"]

    def start_transfer_server(self, build, *, restore=False):
        if SNAPSHOT and build.startswith("snapshot."):
            binary = Path(SNAPSHOT).resolve()
        else:
            binary = Path(SERVERS) / f"0.1.0-{build}/rex"
        self.lab("server", "start", "--rex", binary, *(["--restore"] if restore else []))
        self.lab("session", "transfer")
        self.lab("relay", "start", "--audit-resume")
        return binary

    @contextmanager
    def client(self, revision):
        with patch.dict(os.environ, TMPDIR=str(self.root)):
            private = Lab(self.name)
        env = private.env(TERM="xterm-256color", **api_revision_env(revision))
        with ExitStack() as cleanup:
            mirror = Mirror(GRID, env, "legacy", 120, 28)
            cleanup.callback(mirror.close)
            initial = host_modes(mirror.call(b"grid", time.monotonic() + 8))
            pty = Pty([str(TUI), "-S", endpoint(private, True), "transfer"], env, 120, 28, mirror)
            cleanup.callback(pty.close)
            script = Script(pty, legacy=False, server=TuiServerChecks(private, env, True), capture=True)
            script.initial_modes = initial
            yield private, script

    @staticmethod
    def steps(script, *tokens, timeout=12):
        for token in tokens:
            kind, _, arg = token.partition(":")
            try:
                script.execute(kind, arg, time.monotonic() + timeout)
            except TuiError as error:
                error.add_note(f"while checking {token!r}")
                with suppress(TuiError):
                    error.add_note("\n".join(grid_text(script.pty.grid(time.monotonic() + 1))))
                raise

    def transfer(self, build, revision):
        self.start_transfer_server(build)
        if revision < 23:
            gate = "wait-grid:File transfers need Rex API r23 or newer."
            self.run_steps(revision, "bytes:1d75", gate)
            self.run_steps(revision, "bytes:1d44", gate)
            return

        sid, _, initial_block = self.target("transfer").split(",")
        remote = self.lab_dir / "home" / "left"
        remote.mkdir()
        src, dst = self.root / "source", self.root / "saved"
        src.mkdir()
        dst.mkdir()
        (src / "new file.txt").write_text("fixture upload\n")
        directory = src / "fixture folder"
        (directory / "empty").mkdir(parents=True)
        (directory / "payload").write_text("directory data\n")
        (directory / "link").symlink_to("payload")
        (dst / "[literal]*?.txt").write_text("keep me\n")
        (remote / "[literal]*?.txt").write_text("literal data\n")
        (remote / "l.txt").write_text("other data\n")
        (remote / "down folder" / "empty").mkdir(parents=True)
        (remote / "down folder" / "payload").write_text("remote directory\n")
        (remote / "down folder" / "link").symlink_to("payload")
        (remote / "original").write_text("remote target\n")
        (remote / "link.txt").symlink_to("original")
        (remote / " link space.txt ").write_text("old data\n")
        for filename in ("link.txt", " link space.txt "):
            (src / filename).write_text("new data\n")
        steps = [f"text:cd {remote}", "key:enter", r"text:printf 'CWD-%s\n' READY", "key:enter",
                 "wait-grid:CWD-READY"]
        steps += [*self.offer("u", src / "new file.txt", ""), "text:y", *self.report("Upload complete", "Saved to")]
        steps += [*self.offer("u", directory, ""), "text:y", *self.report("Upload complete", "Skipped 1")]
        steps += [*self.offer("u", src / "new file.txt", ""), "text:y", *self.report("Upload failed", "already exists")]
        for filename in ("link.txt", " link space.txt "):
            steps += [*self.offer("u", src / filename, ""), "text:y", *self.report("Upload failed", "already exists")]
        steps += [*self.offer("D", dst, "[literal]*?.txt"), "text:y",
                  *self.report("Download complete", "[literal]*? (2).txt")]
        steps += [*self.offer("D", dst, "down folder"), "text:y", *self.report("Download complete", "Skipped 1 links")]
        self.run_steps(revision, *steps)
        self.assertEqual((remote / "new file.txt").read_text(), "fixture upload\n")
        self.assertEqual((remote / "fixture folder" / "payload").read_text(), "directory data\n")
        self.assertTrue((remote / "fixture folder" / "empty").is_dir())
        self.assertFalse((remote / "fixture folder" / "link").exists())
        self.assertTrue((remote / "link.txt").is_symlink())
        self.assertEqual((remote / "original").read_text(), "remote target\n")
        self.assertEqual((remote / " link space.txt ").read_text(), "old data\n")
        self.assertEqual((dst / "[literal]*?.txt").read_text(), "keep me\n")
        self.assertEqual((dst / "[literal]*? (2).txt").read_text(), "literal data\n")
        self.assertEqual((dst / "down folder" / "payload").read_text(), "remote directory\n")
        self.assertTrue((dst / "down folder" / "empty").is_dir())
        self.assertFalse((dst / "down folder" / "link").exists())
        self.assertFalse(list(dst.glob(".rex-download-*")))
        blocks = json.loads(self.lab("rex", "block", "list", "-s", sid, "--json"))["blocks"]
        self.assertEqual([block["block_id"] for block in blocks], [initial_block], blocks)
        if revision == 27:
            self.interruptions(src, dst, remote)

    def interruptions(self, src, dst, left):
        right = self.lab_dir / "home" / "right"
        right.mkdir()
        left_target = self.target("transfer")
        sid, wid, left_id = left_target.split(",")
        split = json.loads(self.lab("rex", "split", "-s", sid, "-w", wid, "--json", "-c", right))
        right_id, = split["block_ids"]
        right_target = f"{sid},{wid},{right_id}"
        with patch.dict(os.environ, TMPDIR=str(self.root)):
            private = Lab(self.name)

        def call(method, **payload):
            with ControlPeer(private.sock, 27, "transfer", expected_pid=private.load()["procs"]["server"]["pid"]) as peer:
                peer.call("session.attach", session_id=sid)
                return peer.call(method, **payload)

        def focus(block):
            call("session.focus_block", session_id=sid, block_id=block)

        def clean():
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                blocks = call("session.list_blocks", session_id=sid)["blocks"]
                if {block["block_id"] for block in blocks} == {left_id, right_id} and not list(dst.glob(".rex-download-*")):
                    return
                time.sleep(0.05)
            self.fail("transfer block or download staging remained")

        (src / "anchored.txt").write_text("original pane fixture")
        (src / "cancel upload.bin").write_bytes(b"u" * (8 * 1024 * 1024))
        (src / "disconnect.bin").write_bytes(b"u" * (8 * 1024 * 1024))
        (left / "cancel download.bin").write_bytes(b"d" * (8 * 1024 * 1024))
        focus(right_id)
        steps = self.steps
        with self.client(27) as (_, script):
            # The tab title follows the focused pane even while confirmation covers its cursor.
            steps(script, "wait-grid:lab$", f"wait-target:{right_target}",
                  r"text:printf '\033]2;%s\007' other-pane", "key:enter", "wait-grid:1:other-pane")
            focus(left_id)
            steps(script, f"wait-target:{left_target}", "wait-grid-absent:1:other-pane",
                  *self.offer("u", src / "anchored.txt", ""), "wait-grid:left/anchored.txt")
            focus(right_id)
            steps(script, f"wait-target:{right_target}", "wait-grid:1:other-pane", "wait-grid:left/anchored.txt", "text:y",
                  *self.report("Upload complete", "left/anchored.txt"))
            clean()
            self.assertEqual((left / "anchored.txt").read_text(), "original pane fixture")
            self.assertFalse((right / "anchored.txt").exists())
            focus(left_id)
            self.lab("relay", "rate", "256", "--only", "data")
            steps(script, f"wait-target:{left_target}", *self.offer("u", src / "cancel upload.bin", ""),
                  "text:y", "wait-grid:Upload copying", r"text:printf 'LIVE-%s\n' INPUT", "key:enter",
                  f"wait-capture:{left_target}=LIVE-INPUT", "bytes:1d74", "wait-grid:x cancel", "text:x",
                  "wait-grid:Stopped before the final write", "key:esc", "wait-grid:Upload cancelled · ^] t")
            clean()
            steps(script, *self.offer("D", dst, "cancel download.bin"), "text:y", "wait-grid:Download copying",
                  "bytes:1d74", "wait-grid:x cancel", "text:x", "wait-grid:Stopped before the final write",
                  "key:esc", "wait-grid:Download cancelled · ^] t")
            clean()
            self.assertFalse((left / "cancel upload.bin").exists())
            self.assertFalse((dst / "cancel download.bin").exists())
            steps(script, *self.offer("u", src / "disconnect.bin", ""), "text:y", "wait-grid:Upload copying",
                  "relay-drop:session.focus_next_pane", "bytes:1d6f", "wait-relay:cut", "wait-relay:open",
                  "bytes:1d74", "wait-grid:stopped: disconnected", "wait-grid:dropped before the final write",
                  "key:esc", "wait-grid:Upload stopped: disconnected · ^] t", "detach", "restored")
            self.assertFalse((left / "disconnect.bin").exists())

    def unknown_receipt(self, script):
        status = "wait-grid:Upload outcome unknown · ^] t"
        self.steps(script, status, "bytes:1d74", timeout=25)

        def receipt_visible(deadline):
            grid = script.pty.grid(deadline, visible_only=True)
            rows = grid_text(grid)
            if not any("╭ File transfer " in row for row in rows):
                return False
            # Omit the box borders so the same sentence can span two rows.
            body = " ".join(re.findall(r"│ (.*?) │", "\n".join(rows)))
            return "Check the server before trying again." in " ".join(body.split())

        try:
            script.pty.wait(receipt_visible, time.monotonic() + 25)
        except TuiError as error:
            error.add_note("while checking the advice on the unknown upload receipt")
            raise
        self.steps(script, "key:esc", status, timeout=25)

    def limits_and_receipt(self, build, revision):
        binary = self.start_transfer_server(build, restore=True)
        src, dst, remote = self.root / "source", self.root / "saved", self.lab_dir / "home" / "remote"
        for directory in (src, dst, remote):
            directory.mkdir()
        target = self.target("transfer")
        audit = TransferAudit(self.lab_dir)
        with self.client(revision) as (private, script):
            self.steps(script, "wait-grid:lab$", f"text:cd {shlex.quote(str(remote))}", "key:enter",
                       r"text:printf 'TRANSFER-%s\\n' READY", "key:enter", f"wait-capture:{target}=TRANSFER-READY")
            at_size = sparse_file(src / "at-size", BYTE_CAP)
            at_count = entry_tree(src / "at-count", ENTRY_CAP)
            for source, count in ((at_size, 1), (at_count, ENTRY_CAP)):
                self.round_trip(script, source, count, dst, remote)

            over_size = sparse_file(src / "over-size", 1024 * MIB)
            over_count = entry_tree(src / "over-count", ENTRY_CAP + 1)
            for source, limit in ((over_size, BYTE_CAP), (over_count, ENTRY_CAP)):
                self.refuse_over_limit(script, source, limit, dst, remote)
            self.assertEqual(audit.requests(), {UPLOAD: 2, DOWNLOAD: 4})
            self.assertEqual(audit.revisions(), {revision})

            source = src / "receipt"
            source.write_bytes(b"synthetic commit receipt\n")
            before = names(remote)
            receipt = TransferAudit(self.lab_dir)
            receipt.arm_receipt_hold(private)
            self.steps(script, *self.offer("u", source, ""), "text:y")
            receipt.wait_held_receipt(remote / source.name)
            private.stop("relay")
            reconnected = TransferAudit(self.lab_dir)
            self.lab("relay", "start", "--audit-resume")
            self.unknown_receipt(script)
            wait_until(lambda: " data opened\n" in reconnected.read(), 20, "a reconnected pane data stream")
            self.steps(script, r"text:printf 'TRANSFER-%s\\n' RECONNECTED", "key:enter",
                       f"wait-capture:{target}=TRANSFER-RECONNECTED", timeout=25)
            self.assertEqual(reconnected.revisions(), {revision})
            self.assertEqual(receipt.requests(), {UPLOAD: 1})
            self.assertEqual(contents(remote / source.name), contents(source))
            self.assertEqual(names(remote), before | {source.name})

            self.restart_during_download(script, private, binary, revision, dst, remote, target)
            self.steps(script, "detach", "restored")

    def round_trip(self, script, source, count, dst, remote):
        expected = contents(source)
        self.assertEqual(len(expected), count)
        remote_before, local_before = names(remote), names(dst)
        self.steps(script, *self.offer("u", source, ""), "text:y",
                   *self.report("Upload complete", "Saved to"), timeout=TRANSFER_TIMEOUT)
        self.assertEqual(names(remote), remote_before | {source.name})
        self.assertEqual(contents(remote / source.name), expected)
        self.steps(script, *self.offer("D", dst, source.name), "text:y",
                   *self.report("Download complete", source.name), timeout=TRANSFER_TIMEOUT)
        self.assertEqual(names(dst), local_before | {source.name})
        self.assertEqual(contents(dst / source.name), expected)

    def refuse_over_limit(self, script, source, limit, dst, remote):
        local_before, remote_before = names(dst), names(remote)
        self.steps(script, *self.offer("u", source, ""), "text:y", *self.report("Upload failed", str(limit)))
        self.assertEqual(names(remote), remote_before)
        staged_source = source.rename(remote / source.name)
        self.steps(script, *self.offer("D", dst, source.name), "text:y",
                   *self.report("Download failed", str(limit)))
        self.assertEqual(names(dst), local_before)
        self.assertEqual(names(remote), remote_before | {source.name})
        staged_source.rename(source)

    def restart_during_download(self, script, private, binary, revision, dst, remote, target):
        source = sparse_file(remote / "interrupted-download", 8 * MIB)
        expected = contents(source)
        local_before, remote_before = names(dst), names(remote)
        audit = TransferAudit(self.lab_dir)
        self.lab("relay", "rate", 256, "--only", "data")
        self.steps(script, *self.offer("D", dst, source.name), "text:y", "wait-grid:Download copying")

        def partial():
            for path in dst.glob(f".rex-download-*/content/{source.name}"):
                if 0 < path.stat().st_size < source.stat().st_size:
                    return True

        wait_until(partial, 10, "a partially written file in the client's staging directory")
        private.stop("server")
        self.steps(script, "wait-grid:reconnecting:")
        self.assertFalse((dst / source.name).exists())
        wait_until(lambda: names(dst) == local_before, 20, "the local staging directory removed")
        reconnected = TransferAudit(self.lab_dir)
        self.lab("relay", "clear")
        self.lab("server", "start", "--rex", binary, "--restore")
        wait_until(lambda: " data opened\n" in reconnected.read(), 20, "the restored pane data stream")
        self.steps(script, "wait-grid-absent:reconnecting:", "wait-grid:lab$",
                   r"text:printf 'TRANSFER-%s\\n' RESTARTED", "key:enter",
                   f"wait-capture:{target}=TRANSFER-RESTARTED", timeout=25)
        self.assertEqual(reconnected.revisions(), {revision})
        self.assertEqual(audit.requests(), {DOWNLOAD: 1})
        self.assertEqual(names(dst), local_before)
        self.assertEqual(names(remote), remote_before)
        self.assertEqual(contents(source), expected)
        sid, _, pane = target.split(",")
        blocks = json.loads(self.lab("rex", "block", "list", "-s", sid, "--json"))["blocks"]
        self.assertEqual([block["block_id"] for block in blocks], [pane])

    def test_r20(self):
        self.transfer("snapshot.2683", 20)

    def test_short_status(self):
        self.lab("server", "start", "--rex", Path(SNAPSHOT or Path(SERVERS) / "0.1.0-snapshot.2742/rex").resolve())
        self.lab("session", "transfer")
        self.lab("relay", "start", "--audit-resume")
        self.lab("relay", "rate", "256", "--only", "data")
        source = self.lab_dir / "home" / "download.bin"
        source.write_bytes(b"d" * (8 * 1024 * 1024))
        destination = self.root / "saved"
        destination.mkdir()
        self.run_steps(27, *self.offer("D", destination, source), "text:y", "wait-grid:Download copying",
                       "bytes:1d74", "wait-grid:x cancel  ·  Esc return", "key:esc", "wait-grid:Download copying",
                       "resize:32x10", "bytes:1d74", "wait-grid:↓ more", "wait-grid:x cancel  ·  Esc return",
                       "key:esc", "wait-grid-absent:File transfer", "bytes:1d74", "wait-grid:x cancel", "text:x",
                       "key:esc", "resize:120x28", "wait-grid:Download cancelled", "bytes:1d74",
                       "wait-grid:Stopped before the final write", "key:esc", "wait-grid-absent:File transfer",
                       "wait-grid:Download cancelled")
        self.assertFalse((destination / source.name).exists())

    def test_r24(self):
        self.transfer("preview.25", 24)

    def test_r25(self):
        self.transfer("snapshot.2683", 25)

    def test_r27(self):
        self.transfer("snapshot.2742", 27)

    def test_limits_r24(self):
        self.limits_and_receipt("preview.25", 24)

    def test_limits_r25(self):
        self.limits_and_receipt("snapshot.2683", 25)

    def test_limits_r27(self):
        self.limits_and_receipt("snapshot.2742", 27)


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiTransferShutdown(TuiLab):
    name = "transfer-sigterm"

    def shutdown(self, build, revision):
        if SNAPSHOT and build.startswith("snapshot."):
            self.lab("server", "start", "--rex", Path(SNAPSHOT).resolve())
        else:
            self.start(build)
        self.lab("session", "transfer")
        self.lab("relay", "start", "--audit-resume")
        self.lab("relay", "rate", "256", "--only", "data")
        sid, _, initial_block = self.target("transfer").split(",")
        remote = self.lab_dir / "home" / "remote"
        local = self.root / "local"
        remote.mkdir()
        local.mkdir()
        upload = local / "upload.bin"
        download = remote / "download.bin"
        for source in (upload, download):
            with source.open("wb") as file:
                file.truncate(8 << 20)

        def block_ids():
            blocks = json.loads(self.lab("rex", "block", "list", "-s", sid, "--json"))["blocks"]
            return {block["block_id"] for block in blocks}

        with patch.dict(os.environ, TMPDIR=str(self.root)):
            private = Lab(self.name)
        env = private.env(TERM="xterm-256color", **api_revision_env(revision))
        log = self.lab_dir / "logs" / "relay.log"
        for direction, offer in [
            ("Upload", TuiTransfer.offer("u", upload, remote)),
            ("Download", TuiTransfer.offer("D", local, download)),
        ]:
            # The longest hold leaves the original connection open but withholds the reply past exit.
            for reply_ms, min_exit, max_exit in [(0, 0, 5), (800, 0.7, 1.8), (10000, 1.8, 5)]:
                with self.subTest(direction=direction, reply_ms=reply_ms):
                    if reply_ms:
                        self.lab("relay", "hold", "block.close", reply_ms)
                    offset = log.stat().st_size
                    with ExitStack() as cleanup:
                        mirror = Mirror(GRID, env, "legacy", 120, 28)
                        cleanup.callback(mirror.close)
                        initial = host_modes(mirror.call(b"grid", time.monotonic() + 8))
                        pty = Pty([str(TUI), "-S", endpoint(private, True), "transfer"], env, 120, 28, mirror)
                        cleanup.callback(pty.close)
                        script = Script(pty, legacy=False, server=None, capture=True)
                        script.initial_modes = initial
                        for token in ("wait-grid:lab$", *offer, "text:y", f"wait-grid:{direction} copying"):
                            kind, _, arg = token.partition(":")
                            script.execute(kind, arg, time.monotonic() + 8)
                        self.assertEqual(len(block_ids() - {initial_block}), 1)
                        if direction == "Download":
                            self.assertTrue(list(local.glob(".rex-download-*")))

                        signalled = time.monotonic()
                        script.execute("signal", "TERM", signalled + max_exit)
                        script.execute("wait-exit", "-15", signalled + max_exit)
                        self.assertGreaterEqual(time.monotonic() - signalled, min_exit)
                        script.execute("restored", "", time.monotonic() + 5)
                        script.execute("wait", f"{direction} cancelled", time.monotonic() + 5)

                    self.assertEqual(block_ids(), {initial_block})
                    self.assertEqual(list(local.iterdir()), [upload])
                    self.assertEqual(list(remote.iterdir()), [download])
                    with log.open() as stream:
                        stream.seek(offset)
                        wire = stream.read()
                    self.assertEqual(set(re.findall(r"down welcome r(\d+)$", wire, re.M)), {str(revision)}, wire)
                    self.assertEqual(wire.count("up request block.close "), 1, wire)
                    if reply_ms:
                        self.assertIn(f"holding the reply to block.close for {reply_ms} ms", wire)
                    if reply_ms == 800:
                        self.assertIn("released the held reply", wire)

    def test_r24(self):
        self.shutdown("preview.25", 24)

    def test_r25(self):
        self.shutdown("snapshot.2683", 25)

    def test_r27(self):
        self.shutdown("snapshot.2742", 27)
