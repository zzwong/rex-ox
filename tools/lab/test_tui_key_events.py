"""Check rex-tui's Kitty key routing across a focus change and reconnect."""

import json
import os
from pathlib import Path
import re
import shutil
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from test_tui import GRID, SERVERS, TUI, TuiLab


PANE = Path(__file__).with_name("tui_key_events_pane.py")
SNAPSHOT = os.environ.get("REX_LAB_TUI_REVIEW_SNAPSHOT")
EVIDENCE = os.environ.get("REX_LAB_TUI_KEY_EVIDENCE")


def wire(data):
    return "bytes:" + data.hex()


def csi(data):
    return wire(b"\x1b[" + data)


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiKeyEvents(TuiLab):
    name = "key-events"

    def pane(self, label, mode="events"):
        return sys.executable, "-I", "-B", PANE, label, self.root / f"{label}.wire", mode

    def session(self, label, pane, mode="events"):
        self.lab("rex", "new", label, "--window", label, "-c", self.lab_dir / "home",
                 "--shell", "none", "--", *self.pane(pane, mode))
        return self.target(label)

    def run_keys(self, rev, session, host, *tokens, out=None, relay=False):
        out = out or host
        try:
            self.lab("tui", "--bin", TUI, "--grid-bin", GRID, "--host", host, "--session", session,
                     "--api-revision", rev, "--size", "100x15", "--timeout", "8", "--out", out,
                     "--synthetic", *(["--relay"] if relay else []), *tokens, "detach", "restored", timeout=55)
        except AssertionError as error:
            tail = self.lab_dir / f"{out}.txt"
            if tail.exists():
                error.add_note(tail.read_text(errors="replace")[-2000:].strip())
            raise

    def scenario(self, build, rev):
        if SNAPSHOT and build.startswith("snapshot."):
            self.lab("server", "start", "--rex", Path(SNAPSHOT).resolve())
        else:
            self.start(build)

        left = self.session("Key events", "Left")
        session_id, window_id, _ = left.split(",")
        split = json.loads(self.lab("rex", "split", "-s", session_id, "-w", window_id, "--focus=false",
                                    "--json", "-c", self.lab_dir / "home", "--shell", "none", "--",
                                    *self.pane("Right")))
        right_block, = split["block_ids"]
        right = f"{session_id},{window_id},{right_block}"
        self.lab("relay", "start", "--audit-resume")
        self.run_keys(
            rev, "Key events", "kitty",
            "wait-grid:Left pane ready", "wait-grid:Right pane ready", f"wait-target:{left}",
            "wait-bytes:1b5b3e333175", "grid:ready",
            csi(b"97;;97u"), "wait-cell:0,1:CSI 97u", "grid:press",
            csi(b"93;5u\x1b[93;5:2u\x1b[93;1:3u"), "wait-grid:^] …", "grid:prefix",
            csi(b"111u\x1b[111;1:3u"), f"wait-target:{right}", "wait-cursor:51,1", "grid:focus",
            csi(b"97;1:2;97u"), "wait-cell:0,2:CSI 97;1:2u", "grid:repeat",
            csi(b"97;1:3u\x1b[97;1:3u"), "wait-cell:0,3:CSI 97;1:3u", "grid:release",
            csi(b"15~\x1b[15;1:3~"), "wait-cell:51,2:CSI 15;1:3~",
            csi(b"9u\x1b[9;1:3u"), "wait-cell:51,4:CSI 9;1:3u",
            csi(b"93;5u\x1b[93;5:3u\x1b[91u\x1b[91;1:3u"), "wait-cell:0,14: COPY",
            csi(b"106u\x1b[106;1:2u\x1b[106;1:3u\x1b[27u\x1b[27;1:3u"), "wait-grid:^] ? help",
            "relay-drop:client.key", csi(b"120;;120u"), "wait-relay:cut", "wait-relay:open",
            "wait-cell:51,5:CSI 120u", "wait-grid:Couldn't confirm the key was received.", "sleep:0.2",
            "grid:reconnected",
            csi(b"120;1:2;120u\x1b[120;1:3u\x1b[121;;121u\x1b[121;1:3u"),
            "wait-cell:51,7:CSI 121;1:3u", "grid:recovered", relay=True,
        )
        self.assertEqual((self.root / "Left.wire").read_bytes(), b"\x1b[97u\x1b[97;1:2u\x1b[97;1:3u")
        right_wire = (self.root / "Right.wire").read_bytes()
        self.assertEqual(right_wire, b"\x1b[15~\x1b[15;1:3~\x1b[9u\x1b[9;1:3u\x1b[120u\x1b[121u\x1b[121;1:3u")
        # The unanswered press reached the addressed pane, but its queued
        # repeat and release did not, so the pane saw it exactly once.
        self.assertEqual(right_wire.count(b"\x1b[120u"), 1)
        relay = (self.lab_dir / "logs" / "relay.log").read_text()
        self.assertEqual(set(re.findall(r"down welcome r(\d+)$", relay, re.M)), {str(rev)})

        self.session("Legacy", "Legacy", "legacy")
        self.run_keys(rev, "Legacy", "legacy", "wait-grid:Legacy pane ready", "text:z",
                      "wait-cell:0,1:Byte 7a", "grid:legacy")
        self.assertEqual((self.root / "Legacy.wire").read_bytes(), b"z")
        self.run_keys(rev, "Legacy", "kitty", "wait-cell:0,1:Byte 7a",
                      csi(b"120;;120u\x1b[120;1:2;120u\x1b[120;1:3u\x1b[121;;121u\x1b[121;1:3u"),
                      "wait-cell:0,4:Byte 79", out="kitty-to-legacy")
        self.assertEqual((self.root / "Legacy.wire").read_bytes(), b"zxxy")
        self.assertEqual(json.loads((self.lab_dir / "legacy.grid-legacy.json").read_text())["kitty"], 0)
        self.assertEqual(json.loads((self.lab_dir / "kitty.grid-ready.json").read_text())["kitty"], 31)

        if EVIDENCE and rev == 27:
            dest = Path(EVIDENCE)
            dest.mkdir(parents=True, exist_ok=True)
            for artifact in sorted(self.lab_dir.glob("*.grid-*.json")):
                shutil.copyfile(artifact, dest / artifact.name)

    def test_r20(self):
        self.scenario("snapshot.2683", 20)

    def test_r24(self):
        self.scenario("preview.25", 24)

    def test_r25(self):
        self.scenario("snapshot.2683", 25)

    def test_r27(self):
        self.scenario("snapshot.2742", 27)
