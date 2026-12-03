"""Run reviewed TUI interactions against private servers and a mirrored outer PTY."""

from collections import Counter
import json
import os
from pathlib import Path
import re
import shutil
import sys
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from resume_audit import block_tag
from test_tui import GRID, SERVERS, TUI, TuiLab

PANE = Path(__file__).with_name("tui_review_pane.py").resolve()
SNAPSHOT = os.environ.get("REX_LAB_TUI_REVIEW_SNAPSHOT")


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiReview(TuiLab):
    def pane(self, mode, mailbox):
        return (sys.executable, "-I", "-B", PANE, mode, self.root / mailbox)

    def session(self, label, window, mode, mailbox):
        self.lab("rex", "new", label, "--window", window, "-c", self.lab_dir / "home",
                 "--shell", "none", "--", *self.pane(mode, mailbox))

    def window(self, session, window, mode, mailbox):
        self.lab("rex", "window", "new", "-s", session, window, "--focus=false",
                 "-c", self.lab_dir / "home", "--shell", "none", "--", *self.pane(mode, mailbox))

    def scenario(self, rev, name, session, stream_targets, *tokens):
        log = self.lab_dir / "logs/relay.log"
        before = log.stat().st_size
        try:
            self.lab("tui", "--bin", TUI, "--grid-bin", GRID, "--host", "legacy", "--session", session,
                     "--api-revision", rev, "--relay", "--size", "100x20", "--timeout", "8",
                     "--out", name, "--synthetic", *tokens, "detach", "restored", timeout=55)
        except AssertionError as error:
            tail = self.lab_dir / f"{name}.txt"
            if tail.exists():
                error.add_note(tail.read_text(errors="replace")[-2000:].strip())
            raise
        with log.open() as stream:
            stream.seek(before)
            wire = stream.read()
        self.assertEqual(set(re.findall(r"down welcome r(\d+)$", wire, re.M)), {str(rev)}, wire)
        self.assertEqual(len(re.findall(r" data opened$", wire, re.M)), len(stream_targets), wire)
        self.assertEqual(Counter(re.findall(r"up request data\.connect block=(\S+)$", wire, re.M)),
                         Counter(block_tag(target.rsplit(",", 1)[1]) for target in stream_targets), wire)
        return wire

    def tab_activity(self, rev):
        self.session("tabs", "Editor", "editor", "advance")
        self.window("tabs", "Build", "build", "advance")
        editor = self.target("tabs")
        build = self.target("tabs", "Build")
        self.scenario(
            rev, "tabs", "tabs", (editor,),
            f"wait-capture:{build}=BUILD-READY",
            "wait-grid:EDITOR-READY", "wait-grid:Build [35%]", f"wait-target:{editor}",
            "text:j", "wait-grid:EDITOR-INPUT", "wait-grid:Build [wait 60%] !", f"wait-target:{editor}",
            "text:k", "wait-grid:Build [done] !", "resize:16x10", "wait-cell:0,9: tabs  1:Editor",
            "resize:100x20", "wait-grid:Build [done] !", "text:x",
            "wait-grid-absent:Build", f"wait-target:{editor}",
        )

    def listener_picker(self, rev):
        self.session("ports", "Services", "listener", "port.json")
        receipt = self.root / "port.json"
        deadline = time.monotonic() + 8
        while not receipt.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        self.assertTrue(receipt.exists(), "the dual-stack loopback listener did not start")
        port = json.loads(receipt.read_text())
        target = self.target("ports")
        self.scenario(
            rev, "listener", "ports", (target,),
            "wait-grid:LISTENER-READY", "bytes:1d66", "wait-grid:listeners",
            f"wait-grid:127.0.0.1:{port}  {PANE.name}", f"wait-grid:[::1]:{port}  {PANE.name}",
            "key:esc", "wait-grid-absent:esc close", "text:j", "wait-grid:LISTENER-INPUT", f"wait-target:{target}",
        )
        if rev == 27:
            self.scenario(
                rev, "listener-reconnect", "ports", (target,),
                "wait-grid:LISTENER-READY", "wait-grid:Services [run]",
                "relay-drop:com.superlogical.terminal.ports", "bytes:1d66",
                "wait-relay:cut", "wait-relay:open", "wait-grid:Pane or connection changed; reopen listeners.",
                "wait-grid-absent:esc close", "wait-grid:Services [run]",
                "bytes:1d66", f"wait-grid:127.0.0.1:{port}  {PANE.name}", f"wait-grid:[::1]:{port}  {PANE.name}",
                "key:esc", "wait-grid-absent:esc close", f"wait-target:{target}",
            )

    def activity_picker(self, rev):
        self.session("atlas", "Notes", "atlas", "unused")
        self.session("beacon", "Lobby", "idle", "unused")
        self.window("beacon", "Compile", "idle", "unused")
        atlas = self.target("atlas")
        lobby = self.target("beacon")
        sibling = self.target("beacon", "Compile")
        session_id, window_id, _ = sibling.split(",")
        split = json.loads(self.lab("rex", "split", "-s", session_id, "-w", window_id, "--focus=false",
                                    "--json", "-c", self.lab_dir / "home", "--shell", "none", "--",
                                    *self.pane("picker", "unused")))
        block_id, = split["block_ids"]
        compile_pane = f"{session_id},{window_id},{block_id}"
        self.assertNotEqual(compile_pane, sibling)
        self.assertEqual(self.target("beacon", "Compile"), sibling)
        suffix = compile_pane[-8:]
        self.scenario(
            rev, "picker", "atlas", (atlas, sibling, compile_pane),
            f"wait-capture:{compile_pane}=PICKER-READY",
            "wait-grid:ATLAS-READY", "bytes:1d73", "wait-grid:tab activity", "key:tab", "wait-grid:Filter:",
            "wait-grid:atlas / Notes", "wait-grid:beacon / Compile", f"wait-grid:[{suffix}]",
            "text:no-such-activity", "wait-grid:No matching activity",
            "bytes:" + "7f" * len("no-such-activity"), "text:compile",
            "wait-grid:Filter: compile", "wait-grid:beacon / Compile", f"wait-grid:[{suffix}]",
            "wait-grid-absent:atlas / Notes", "wait-grid-absent:beacon / Lobby",
            f"wait-target:{atlas}", f"wait-target:{lobby}", "key:enter",
            f"wait-target:{compile_pane}", "wait-grid:PICKER-READY", "text:j",
            f"wait-capture:{compile_pane}=PICKER-INPUT", "wait-grid:PICKER-INPUT",
        )

    def target_picker(self, rev):
        self.session("workbench", "Notes", "atlas", "unused")
        self.session("projects", "Lobby", "idle", "unused")
        for i in range(2, 12):
            self.window("projects", "Draft Archive" if i == 3 else f"Window {i:02}", "idle", "unused")
        self.window("projects", "Révision", "idle", "unused")
        source = self.target("workbench")
        lobby = self.target("projects")
        sibling = self.target("projects", "Révision")
        revisit = self.target("projects", "Draft Archive")
        session_id, window_id, _ = sibling.split(",")
        view = json.loads(self.lab("rex", "window", "list", "-s", session_id, "--json"))
        self.assertEqual(view["windows"][11]["window_id"], window_id)
        fixture = self.root / "picker_worker.py"
        shutil.copyfile(PANE, fixture)
        split = json.loads(self.lab("rex", "split", "-s", session_id, "-w", window_id, "--focus=false",
                                    "--json", "-c", self.lab_dir / "home", "--shell", "none", "--",
                                    sys.executable, "-I", "-B", fixture, "picker", self.root / "unused"))
        block_id, = split["block_ids"]
        chosen = f"{session_id},{window_id},{block_id}"
        suffix = block_id[-8:]
        wire = self.scenario(
            rev, "targets", "workbench", (source, sibling, chosen, revisit),
            f"wait-capture:{chosen}=PICKER-READY",
            "wait-grid:ATLAS-READY", "grid:before", "bytes:1d73", "wait-grid:/ search", "grid:sessions",
            "text:/", "wait-grid:Find target", "text:no-such-target", "wait-grid:No matching targets", "grid:empty",
            "bytes:" + "7f" * len("no-such-target"), "text:RÉVISION",
            "wait-grid:Filter: RÉVISION", "wait-grid:Window Révision · projects", f"wait-grid:[{suffix}]",
            "grid:matches", "text: picker_worker", "wait-grid:Filter: RÉVISION picker_worker",
            "wait-grid-absent:Window Révision · projects", f"wait-grid:[{suffix}]", "grid:program",
            "resize:38x4", "wait-cell:1,1: Filter: RÉVISION picker_worker",
            "wait-cell:1,2:>  Pane", f"wait-cell:27,2:[{suffix}]", "grid:compact",
            "resize:100x20", f"wait-grid:[{suffix}]", f"wait-target:{source}", f"wait-target:{lobby}",
            "key:enter", f"wait-target:{chosen}", "wait-grid:PICKER-READY", "grid:opened",
            "text:j", f"wait-capture:{chosen}=PICKER-INPUT", "wait-grid:PICKER-INPUT", "grid:input",
            "bytes:1d73", "wait-grid:/ search", "text:/", "wait-grid:Find target",
            "text:Draft Archive", "wait-grid:Filter: Draft Archive", "wait-grid:Window Draft Archive · projects",
            "key:enter", f"wait-target:{revisit}", "wait-grid:IDLE-READY",
        )
        navigation = re.findall(r"up request (data\.connect|session\.focus_block|session\.focus_window) block=(\S+)$",
                                wire, re.M)
        self.assertEqual(navigation[:2], [("data.connect", block_tag(source.rsplit(",", 1)[1])),
                                          ("session.focus_block", block_tag(block_id))], wire)
        self.assertCountEqual(navigation[2:4], [("data.connect", block_tag(sibling.rsplit(",", 1)[1])),
                                                ("data.connect", block_tag(block_id))], wire)
        self.assertEqual(navigation[4:], [("session.focus_window", "-"),
                                          ("data.connect", block_tag(revisit.rsplit(",", 1)[1]))], wire)
        self.assertEqual(len(re.findall(r"up request session\.attach block=", wire, re.M)), 2, wire)

    def review(self, build, rev):
        if SNAPSHOT and build.startswith("snapshot."):
            self.lab("server", "start", "--rex", Path(SNAPSHOT).resolve())
        else:
            self.start(build)
        self.lab("relay", "start", "--audit-resume")
        for scenario in (self.tab_activity, self.listener_picker, self.activity_picker, self.target_picker):
            with self.subTest(scenario=scenario.__name__):
                scenario(rev)

    def test_r20(self):
        self.review("snapshot.2683", 20)

    def test_r24(self):
        self.review("preview.25", 24)

    def test_r25(self):
        self.review("snapshot.2683", 25)

    def test_r27(self):
        self.review("snapshot.2742", 27)
