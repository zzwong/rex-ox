"""Check a lost New Tab reply against an isolated server and two sessions."""

import re
import shutil
import sys

from smoke import Failed, Smoke

CREATE = "session.new_window"
OTHER = "untouched"
STALE = "stalefixture"
FRESH = "freshfixture"


def require(ok, message: str):
    if not ok:
        raise Failed(message)


def tree(view: dict) -> dict:
    return {window["window_id"]: {block["block_id"] for layer in window["layers"] for block in layer["blocks"]}
            for window in view["windows"]}


def one_added(before: dict, after: dict) -> tuple[str, str]:
    added = after.keys() - before.keys()
    require(len(added) == 1 and all(after.get(tab) == panes for tab, panes in before.items()),
            "expected exactly one new tab without replacing existing tabs or panes")
    tab = added.pop()
    require(len(after[tab]) == 1, "expected exactly one pane in the new tab")
    return tab, next(iter(after[tab]))


def exercise(smoke: Smoke, checkpoint=None):
    from lab import arm_drop_reply, relay_settings

    lab = smoke.lab
    smoke.start({"toolbar_layout": "left", "sidebar_width": 320}, relay=True)
    smoke.cli(["new", OTHER, "-c", str(lab.home)])
    sessions = {entry["label"]: entry["session_id"] for entry in smoke.sessions()}
    require(sessions.keys() == {smoke.SESSION, OTHER}, "expected exactly two fixture sessions")
    before = tree(smoke.inspect())
    other = tree(smoke.json(["session", "inspect", OTHER]))
    require(len(before) == len(other) == 1, "each fixture session must start with one tab")
    (other_tab,) = other
    original_block = smoke.focused_block()

    def capture(session: str, pane: str) -> str:
        return smoke.cli(["capture", "-s", session, "-b", pane, "--trim"])

    smoke.focus_pane()
    smoke.keys("text:beforefixture")
    smoke.wait_for("baseline input in the original pane", lambda: "beforefixture" in capture(smoke.SESSION, original_block))
    smoke.keys("ctrl+u")
    smoke.wait_for("baseline input to clear", lambda: "beforefixture" not in capture(smoke.SESSION, original_block))
    print("PASS  setup: two sessions, one tab each, terminal input works")
    if checkpoint is not None:
        checkpoint("before-cut")

    log = lab.dir / "logs" / "relay.log"
    offset = len(log.read_text())

    def traffic():
        return log.read_text()[offset:]

    # Leave room to submit input behind the pending create. The palette is a
    # UI fence after those keys; the fault itself waits for the matching reply.
    relay_settings(lab, delay_ms=3000, only="control")
    arm_drop_reply(lab, CREATE)
    smoke.wait_for("the drop-reply gate to arm", lambda: "drop-reply armed" in traffic())
    smoke.keys("ctrl+shift+t", f"text:{STALE}", "ctrl+shift+p")
    smoke.bounds.wait_for("palette")
    require("drop-reply forwarded" not in traffic(), "the create reached the server before the stale input was staged")
    smoke.keys("esc")
    smoke.bounds.wait_gone("palette")
    smoke.wait_for("the create reply to be dropped", lambda: "drop-reply cut" in traffic(), timeout=20)
    relay_settings(lab, delay_ms=0)

    trace = traffic()
    cut = re.search(r"conn (\d+) control down drop-reply cut", trace)
    require(cut and trace.count("drop-reply forwarded") == 1 and f"conn {cut[1]} control up drop-reply forwarded" in trace,
            "the relay did not forward a create and drop its reply on the same connection")

    def reconnected():
        return next(((conn, rev) for conn, rev in re.findall(r"conn (\d+) control down welcome r(\d+)", traffic())
                     if int(conn) > int(cut[1])), None)

    _, revision = smoke.wait_for("a new control connection welcome", reconnected)
    if smoke.api_revision is not None:
        require(int(revision) == smoke.api_revision, "reconnect did not negotiate the requested revision")
    print(f"PASS  lost-reply: forwarded once, dropped the matching reply, and reconnected at r{revision}")

    after = tree(smoke.inspect())
    tab, block = one_added(before, after)
    smoke.bounds.find(suffix="w:" + tab)
    smoke.bounds.wait_for("pane-split-right:" + block)
    print("PASS  reconciliation: the GUI shows the server-assigned tab and pane IDs")
    if checkpoint is not None:
        checkpoint("after-recovery")

    # Verify a round trip through the second session before looking for replay.
    if not any(key.endswith("w:" + other_tab) for key in smoke.bounds.read()):
        smoke.click(suffix="s:" + sessions[OTHER])
    smoke.click(suffix="w:" + other_tab)
    smoke.wait_attached(sessions[OTHER])
    smoke.click(suffix="w:" + tab)
    smoke.wait_attached(sessions[smoke.SESSION])
    smoke.bounds.wait_for("pane-split-right:" + block)
    for session, tabs in ((smoke.SESSION, after), (OTHER, other)):
        for panes in tabs.values():
            for pane in panes:
                require(STALE not in capture(session, pane), "stale input reached a fixture pane")
    replay = traffic()
    require(replay.count(f" up request {CREATE} ") == 1, "the client sent more than one create")
    require(not re.search(r" up request (client\.key|block\.method/write) ", replay),
            "the client sent terminal input from the lost connection")
    require(tree(smoke.inspect()) == after and tree(smoke.json(["session", "inspect", OTHER])) == other,
            "the session trees changed after recovery")
    require({entry["session_id"] for entry in smoke.sessions()} == set(sessions.values()), "the session IDs changed")
    print("PASS  no-replay: one create, zero stale writes or keys, both session trees intact")
    if checkpoint is not None:
        checkpoint("after-no-replay")

    smoke.keys(f"text:{FRESH}")
    smoke.wait_for("fresh input in the recovered pane", lambda: FRESH in capture(smoke.SESSION, block))
    smoke.keys("ctrl+shift+t")
    smoke.wait_tabs(3)
    new_tab, new_block = one_added(after, tree(smoke.inspect()))
    smoke.bounds.find(suffix="w:" + new_tab)
    smoke.bounds.wait_for("pane-split-right:" + new_block)
    require(traffic().count(f" up request {CREATE} ") == 2 and traffic().count("drop-reply cut") == 1,
            "a fresh create did not pass through the consumed gate exactly once")
    print("PASS  recovery: fresh input reached the recovered pane and a new action made one more tab")


def run(lab, binary: str, rex: str, *, backend: str, api_revision: int | None) -> int:
    with lab.try_lock_name() as locked:
        if not locked:
            print(f"lab {lab.name} is reserved; choose a fresh lab name for lost-reply", file=sys.stderr)
            return 1
        try:
            lab.dir.mkdir(mode=0o700)
        except FileExistsError:
            print(f"{lab.dir} already exists; choose a fresh lab name for lost-reply", file=sys.stderr)
            return 1
        smoke = Smoke(lab, binary, rex, backend=backend, api_revision=api_revision)
        failed = False
        try:
            exercise(smoke)
        except (Failed, SystemExit) as error:
            print(f"FAIL  lost-reply: {error}", file=sys.stderr)
            failed = True
        finally:
            cleanup = smoke.finish()
        if failed or cleanup:
            print(f"See {lab.dir} for diagnostics", file=sys.stderr)
            return 1
        shutil.rmtree(lab.dir)
        return 0
