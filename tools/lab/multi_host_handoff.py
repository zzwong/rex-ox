"""Check input, script questions and an unanswered create across a host handoff."""

import hashlib
import json
import os
import re
import shlex
import sys
import tempfile
import time
from pathlib import Path

import lab as kit
from lost_reply import CREATE, one_added, tree
from multi_host import REMOTE, Fixture, Target, fixture_layout, read_receipt, require, row_id
from resume_audit import RECORDS, block_tag
from retention_soak import process_start
from smoke import parse_line
from terminal_bench import child_exit

CREATE_EVENT = re.compile(r"conn (\d+) control up request session\.new_window block=\S+ key=(present|absent)")
CUT = re.compile(r"conn (\d+) control down drop-reply cut")
REQUEST = re.compile(r"conn (\d+) control up request (\S+) block=(\S+)(?: key=(?:present|absent))?")
SIDEBAR = re.compile(r"conn (\d+) control up hello sidebar")
PASTE = "fixturepaste"
HELD_PASTE = "heldfixturepaste"
ATTACH = "session.attach"
QUESTION = "lab_handoff_question"
RESUME_READS = {RECORDS, "block.method/program_resume_records", f"block.method/{RECORDS}"}


def events(log):
    return [line.rstrip("\n").partition(" ")[2] for line in log.splitlines(keepends=True) if line.endswith("\n")]


def requests(trace, methods):
    found = []
    for line in trace:
        if match := REQUEST.fullmatch(line):
            conn, method, block = match.groups()
            if method in methods:
                found.append((conn, block))
    return found


def creates(trace, count, revision):
    observed = [m.groups() for line in trace if (m := CREATE_EVENT.fullmatch(line))]
    key = "present" if revision >= 26 else "absent"
    require(len(observed) == count and all(found == key for _, found in observed), "create-count")
    return key


def cut_once(trace, method=CREATE):
    cuts = [m[1] for line in trace if (m := CUT.fullmatch(line))]
    require(trace.count("drop-reply armed") == 1 and len(cuts) == 1, "create-gate")
    (conn,) = cuts
    forwarded = f"conn {conn} control up drop-reply forwarded"
    cut = f"conn {conn} control down drop-reply cut"
    arms = trace.index("drop-reply armed")
    require(sum(line.endswith(" drop-reply forwarded") for line in trace) == 1
            and forwarded in trace and arms < trace.index(forwarded) < trace.index(cut), "create-gate")
    wire = [seen for seen, _ in requests(trace, {method})]
    require(wire == [conn], "create-count" if method == CREATE else "create-gate")
    return conn


def input_receipt(actual, before, target, data):
    expected = dict(before)
    expected[target] += len(data)
    require(actual == expected, "input-receipt")


def ordered_digest(receipt, data):
    require(receipt["received"] == len(data) and receipt["digest"] == hashlib.sha256(data).hexdigest(),
            "input-receipt")


def question_on_attachment(trace, active):
    return f"conn {active} control down client_prompt_requested" in trace


def no_app_replies(trace, incarnation):
    observers = {m[1] for line in incarnation if (m := SIDEBAR.fullmatch(line))}
    require(all(conn in observers for conn, _ in requests(trace, {"client.reply"})), "question")


def question_config(role):
    title = "Local fixture question" if role == "A" else "Remote fixture question"
    return f"""
rex.action{{
  name = "{QUESTION}",
  title = "{title}",
  run = function()
    local answer = rex.ui.input{{title = "{title}"}}
    assert(answer == "fixtureanswer")
    return true
  end,
}}
"""


def settings_control(trace, control):
    # A workspace frame retracts Settings bounds from the shared probe even
    # while the focused Settings window still shows those controls.
    for line in reversed(trace.splitlines()):
        parsed = parse_line(line)
        if parsed and parsed[:2] == ("rect", control):
            return parsed[2]
    return None


class Handoff:
    def __init__(self, pair):
        self.p = pair
        self.a, self.b = pair.a, pair.b
        self.a1, self.a2 = self.a.targets
        self.b1 = self.b.targets[0]
        self.revision_a, self.revision_b = pair.args.expect_revisions
        self.wait = pair.watchdog.wait
        self.smoke = pair.smoke
        self.new_ptys = self.b.lab.dir / "new-ptys"

    def trace(self, offset):
        with self.p.audit.open() as stream:
            stream.seek(offset)
            return events(stream.read())

    def set_clipboard(self, value):
        if self.smoke.backend == "gnome":
            self.smoke.display.set_clipboard_text(value)
            self.wait(lambda: self.read_clipboard(["wl-paste", "--no-newline"]) == value)
            return

        lab = self.a.lab

        def copy_exited_or_ready(helper):
            if child_exit(helper) is not None:
                return "exited"
            if self.read_clipboard(["xsel", "--clipboard", "--output"]) == value:
                return "ready" if child_exit(helper) is None else "exited"
            return None

        # A selection source can be cancelled while the display settles the
        # previous owner. Only retry a confirmed exit before submitting paste.
        for _ in range(2):
            lab.stop("clipboard")
            with tempfile.TemporaryFile(dir=lab.dir) as source:
                source.write(value.encode())
                source.seek(0)
                helper = lab.spawn("clipboard", ["xsel", "--clipboard", "--input", "--nodetach"],
                                   self.p.clipboard_env, stdin=source)
            if self.wait(lambda: copy_exited_or_ready(helper)) == "ready":
                return
        require(False, "clipboard-owner")

    def read_clipboard(self, argv):
        return self.p.watchdog.command(argv, self.p.clipboard_env, allow_empty=True)

    def revision(self, host, target, facts):
        # Release the synthetic selection owned by the shell before the GUI
        # claims the clipboard for Copy Version Info.
        if self.smoke.backend == "gnome":
            self.smoke.display.set_clipboard_text("")
        self.p.revision(host, target, facts)

    def grant(self):
        endpoint = kit.endpoint(self.b.lab, True)
        path = self.a.lab.dir / "config" / "rex-gui" / "settings.json"

        def granted():
            (row,) = json.loads(path.read_text())["remote_hosts"]
            require(row["address"] == endpoint and row["name"] == REMOTE, "question")
            return row.get("script_questions_endpoint") == endpoint

        require(not granted(), "question")
        bounds = self.smoke.bounds.path
        offset = bounds.stat().st_size

        def click_setting(control):
            def observation():
                with bounds.open() as stream:
                    stream.seek(offset)
                    return settings_control(stream.read(), control)

            self.smoke.click_rect(self.wait(observation))

        self.smoke.focus_main_window()
        self.smoke.keys("ctrl+shift+comma")
        settings = self.wait(lambda: next((wid for wid, title in self.smoke.display.windows()
                                           if title == "Settings"), None))
        display = self.smoke.display
        place = self.smoke.place
        try:
            display.activate(settings)
            self.smoke.place = (tuple(display.window_buffer_rect(settings)[:2]) if self.smoke.backend == "gnome"
                                else display.window_place(settings))
            click_setting("settings-nav-remote-hosts")
            click_setting("rh-script-questions-0")
            self.wait(granted)
        finally:
            self.smoke.place = place
        self.smoke.focus_main_window()

    def track_default_children(self):
        fixture = Path(__file__).with_name("multi_host_pty.py").resolve()
        self.new_ptys.mkdir(mode=0o700)
        argv = shlex.join([sys.executable, "-I", "-B", str(fixture), "--new", str(self.new_ptys)])
        # Only B's private interactive shells change. Existing anchor PTYs were
        # started with explicit argv and keep running.
        script = f"exec {argv}\n"
        for rc in (".zshrc", ".bashrc", ".bash_profile", ".profile"):
            (self.b.lab.home / rc).write_text(script)

    def new_target(self, before, directories):
        def inventory():
            after = self.b.inventory()
            return after if after != before else None

        after = self.wait(inventory)
        window, block = one_added(before, after)
        target = Target(self.b.identity, window, block)

        def fixture():
            new = set(self.new_ptys.iterdir()) - directories
            require(len(new) <= 1, "create-count")
            if new:
                (directory,) = new
                if receipt := read_receipt(directory):
                    return Fixture(directory, receipt["nonce"])
            return None

        self.p.fixtures[target] = self.wait(fixture)
        return target, after

    def start_question(self, host, target):
        clients = json.loads(host.cli("client", "list", "--json"))["clients"]
        (client,) = [c["client_id"] for c in clients if c["connection_state"] == "connected"
                     and c["info"]["name"] == "rex-gui" and target.identity.session in c.get("session_ids", [])]
        argv = host.argv("-C", client, "--timeout", "25s", "do", QUESTION, "-s", target.identity.session, "--json")
        return host.lab.spawn("question", argv, host.lab.env())

    def question_handoff(self):
        offset = self.p.audit.stat().st_size
        self.p.select(self.b, self.b1)
        self.smoke.keys("ctrl+shift+p")
        self.p.wait_bound("palette")
        remote = self.start_question(self.b, self.b1)

        def remote_waiting():
            require(child_exit(remote) is None, "question")
            return "script-question-chip" in self.smoke.bounds.read()

        self.wait(remote_waiting)
        trace = self.trace(offset)
        attachments = requests(trace, {ATTACH})
        require(attachments and question_on_attachment(trace, attachments[-1][0])
                and child_exit(remote) is None, "question")
        no_app_replies(trace, self.trace(self.p.audit_offset))
        self.p.report.emit(self.p.phase, "observed", role="B", result="unknown", replies=0)
        before = self.p.receipts()
        self.smoke.keys("esc")
        self.wait(lambda: "palette" not in self.smoke.bounds.read())
        require("script-question-chip" in self.smoke.bounds.read(), "question")
        self.p.select(self.a, self.a2)
        self.wait(lambda: not {"palette", "script-question-chip"} & self.smoke.bounds.read().keys())
        self.smoke.keys("enter")
        self.wait(lambda: self.p.receipts()[self.a2] > before[self.a2])
        input_receipt(self.p.receipts(), before, self.a2, b"\r")

        local = self.start_question(self.a, self.a2)

        def question():
            require(child_exit(local) is None, "question")
            bounds = self.smoke.bounds.read()
            return {"palette", "script-question-chip"} & bounds.keys()

        bounds = self.wait(question)
        if "palette" not in bounds:
            self.p.click("script-question-chip")
        self.p.wait_bound("palette")
        # Enter is guarded just after a question opens.
        self.smoke.keys("text:fixtureanswer", "sleep:0.35", "enter")
        status = self.wait(lambda: child_exit(local))
        # The fixture action exits successfully only for the exact answer.
        require(status.si_code == os.CLD_EXITED and status.si_status == 0, "question")
        no_app_replies(self.trace(offset), self.trace(self.p.audit_offset))
        status = child_exit(remote)
        require(status is None or status.si_code != os.CLD_EXITED or status.si_status != 0, "question")
        self.a.lab.stop("question")
        self.b.lab.stop("question")

    def resume_capability(self, host, target, revision, facts):
        offset = self.p.audit.stat().st_size
        self.p.select(host, target)
        self.revision(host, target, facts)
        require(not requests(self.trace(offset), RESUME_READS), "handoff-capability")
        self.smoke.keys("ctrl+shift+p")
        self.p.wait_bound("palette")
        self.smoke.keys("text:Show Program Resume", "enter")
        self.p.wait_bound("program-resume-card")
        supported = revision >= 24
        require(("program-resume-unsupported" in self.smoke.bounds.read()) != supported, "handoff-capability")
        facts["result"] = "confirmed" if supported else "refused"
        if host is self.b:
            seen = lambda: requests(self.trace(offset), RESUME_READS)
            if supported:
                self.wait(seen)
            self.smoke.keys("esc")
            self.wait(lambda: "program-resume-card" not in self.smoke.bounds.read())
            reads = seen()
            require([tag for _, tag in reads] == ([block_tag(target.block)] if supported else []),
                    "handoff-capability")
            facts["reads"] = len(reads)
        else:
            self.smoke.keys("esc")
            self.wait(lambda: "program-resume-card" not in self.smoke.bounds.read())

    def stage_create(self, offset):
        # The delay gives both jobs time to enter the workspace queue while
        # the old connection still exists. The reply gate decides when to cut.
        kit.relay_settings(self.b.lab, delay_ms=4000, only="control")
        kit.arm_drop_reply(self.b.lab, CREATE)
        self.wait(lambda: "drop-reply armed" in self.trace(offset))
        self.set_clipboard(HELD_PASTE)

        def gate_pending():
            require(not any(line.endswith(" drop-reply forwarded") for line in self.trace(offset)), "create-gate")

        self.staged_input("ordered", "ctrl+shift+t", check=gate_pending)
        trace = self.cut_relay(offset, CREATE)
        require(not requests(trace, {"client.key", "block.method/write"}), "input-receipt")
        return trace

    def staged_input(self, queue, *leading_keys, check=lambda: None):
        offset = self.p.events.path.stat().st_size
        self.smoke.keys(*leading_keys, "y", "ctrl+shift+v")

        def staged():
            check()
            with self.p.events.path.open() as stream:
                stream.seek(offset)
                kinds = re.findall(rf"^\d+ handoff-input {queue} (key|paste)$", stream.read(), re.M)
            require(kinds in ([], ["key"], ["key", "paste"]), "input-receipt")
            return kinds == ["key", "paste"]

        self.wait(staged)

    def cut_relay(self, offset, method):
        self.wait(lambda: any(CUT.fullmatch(line) for line in self.trace(offset)))
        self.b.lab.stop("relay")
        self.b.lab.relay_sock.unlink()
        trace = self.trace(offset)
        cut_once(trace, method)
        return trace

    def switch_input(self, expected_a, expected_b):
        directory = self.b.lab.dir / "switch-pty"
        directory.mkdir(mode=0o700)
        made = self.b.api("session.create", {"label": "crossing", "initial_windows": [
            {"window_label": "atlas", "layout": fixture_layout(directory, self.b.lab.home)},
        ]})
        session = made["session_id"]
        (window,) = made["initial_windows"]
        (block,) = window["block_ids"]
        other = Target(self.b.identity_now(session), window["window_id"], block)
        receipt = self.wait(lambda: read_receipt(directory))
        self.p.fixtures[other] = Fixture(directory, receipt["nonce"])

        self.p.select(self.b, self.b1)
        if self.p.tab_row(self.b, other) is None:
            self.p.click(row_id(self.b.lab, True, "s", session))
            self.p.wait_tab(self.b, other)
        self.set_clipboard(HELD_PASTE)
        before = self.p.receipts()
        offset = self.p.audit.stat().st_size
        kit.arm_drop_reply(self.b.lab, ATTACH)
        self.wait(lambda: "drop-reply armed" in self.trace(offset))
        self.smoke.click_rect(self.p.wait_tab(self.b, other))
        lost = self.cut_relay(offset, ATTACH)
        require(not requests(lost, {"client.key", "block.method/write"}), "input-receipt")
        self.staged_input("reconnect")
        require(self.p.receipts() == before, "input-receipt")
        self.p.select(self.a, self.a2)
        self.p.relay_start()
        self.p.select(self.b, self.b1)
        self.p.paint(self.b, self.b1)
        time.sleep(1)
        require(self.p.receipts() == before
                and not requests(self.trace(self.p.audit_offset), {"client.key", "block.method/write"}), "input-receipt")
        require(self.a.inventory() == expected_a and tree(self.b.view()) == expected_b, "create-count")
        actual = json.loads(self.b.cli("session", "inspect", session, "--json"))
        require(tree(actual) == {other.window: {other.block}} and self.b.identity_now(session) == other.identity,
                "create-count")
        # The second session exists only to put a switch in flight on B.
        self.b.api("session.destroy", {"session_id": session})
        del self.p.fixtures[other]

    def fresh_input(self, target, before, *, data):
        self.smoke.keys("x", "ctrl+shift+v")
        self.wait(lambda: self.p.receipts()[target] >= before[target] + len(data))
        input_receipt(self.p.receipts(), before, target, data)

    def run(self):
        a, b = self.a, self.b
        before_a, before_b = a.inventory(), b.inventory()
        with self.p.step("handoff-grant", role="B", seconds=25):
            self.grant()
            self.track_default_children()
        with self.p.step("handoff-input", role="A", target="A2") as facts:
            self.p.select(a, self.a2)
            before = self.p.receipts()
            self.set_clipboard(PASTE)
            data = ("x" + PASTE).encode()
            self.fresh_input(self.a2, before, data=data)
            ordered_digest(self.p.fixtures[self.a2].receipt(), data)
            facts["bytes"] = len(data)
        with self.p.step("handoff-question", role="A", seconds=35) as facts:
            self.question_handoff()
            facts.update(result="confirmed", replies=1)
        for host, target, revision, phase in (
            (a, self.a2, self.revision_a, "handoff-local-api"),
            (b, self.b1, self.revision_b, "handoff-remote-api"),
        ):
            with self.p.step(phase, role=host.role, expected_revision=revision) as facts:
                self.resume_capability(host, target, revision, facts)

        before_handoff = self.p.receipts()
        directories = set(self.new_ptys.iterdir())
        create_offset = self.p.audit.stat().st_size
        with self.p.step("handoff-create-unknown", role="B", seconds=25) as facts:
            lost = self.stage_create(create_offset)
            recovered, after_b = self.new_target(before_b, directories)
            recovered_empty = before_handoff | {recovered: 0}
            self.p.select(a, self.a2)
            require(a.inventory() == before_a, "create-count")
            require(self.p.receipts() == recovered_empty, "input-receipt")
            facts.update(result="unknown", creates=1, create_key=creates(lost, 1, self.revision_b))
        with self.p.step("handoff-return", role="B", target="B3", seconds=30,
                         expected_revision=self.revision_b) as facts:
            self.p.relay_start()
            self.p.select(b, self.b1)
            self.p.select(b, recovered)
            facts["paint_ms"] = self.p.paint(b, recovered)
            self.p.select(a, self.a2)
            self.p.select(b, recovered)
            # Keep the recovered workspace active through the ordered queue's
            # quiet tail before using this pane as the fresh-input control.
            time.sleep(1)
            require(self.p.receipts() == recovered_empty, "input-receipt")
            replay = self.trace(self.p.audit_offset)
            creates(replay, 0, self.revision_b)
            require(not requests(replay, {"client.key", "block.method/write"}), "input-receipt")
            require(b.inventory() == after_b and a.inventory() == before_a, "create-count")
            self.set_clipboard(PASTE)
            self.fresh_input(recovered, recovered_empty, data=data)
            ordered_digest(self.p.fixtures[recovered].receipt(), data)
            self.revision(b, recovered, facts)
        with self.p.step("handoff-create-confirmed", role="B", target="B4", seconds=25) as facts:
            directories = set(self.new_ptys.iterdir())
            offset = self.p.audit.stat().st_size
            self.smoke.keys("ctrl+shift+t")
            second, final_b = self.new_target(after_b, directories)
            self.p.shown(b, second)
            facts["paint_ms"] = self.p.paint(b, second)
            expected_input = before_handoff | {recovered: len(data), second: 0}
            require(self.p.receipts() == expected_input, "input-receipt")
            facts.update(result="confirmed", creates=1, create_key=creates(self.trace(offset), 1, self.revision_b))
        with self.p.step("handoff-switch-input", role="B", target="B1", seconds=30):
            self.switch_input(before_a, final_b)
        with self.p.step("handoff-continuity"):
            # A same-key replay can succeed without changing the inventory.
            creates(self.trace(create_offset), 2, self.revision_b)
            require(self.p.receipts() == expected_input, "input-receipt")
            for host, inventory in ((a, before_a), (b, final_b)):
                require(host.inventory() == inventory and host.identity_now(host.identity.session) == host.identity,
                        "create-count")
            require(process_start(self.p.gui.pid) == self.p.gui_start)
