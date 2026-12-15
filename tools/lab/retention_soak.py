#!/usr/bin/env -S python3 -I -B
"""Sample one release rex-gui across repeated lifecycle cycles in a fresh lab."""

import argparse
import base64
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from collections import Counter
from datetime import UTC, datetime
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from kitty_image import apc, png
from lab import Lab, _server_start, api_revision, shot
from smoke import Failed, Smoke

PAYLOAD = "soak-payload.bin"
RELAY_EVENT = re.compile(r"\bconn (\d+) (control|data|other) (opened|closed)$")
RELAY_WELCOME = re.compile(r"\bconn (\d+) control down welcome r(\d+)$")
TRANSFER_STAGING_PREFIX = ".rex-download-"


class RelayConnections:
    """Track transport lifetimes, not the total number of streams ever opened."""

    def __init__(self, path):
        self.path = path
        self.offset = 0
        self.live = {}
        self.revisions = {}
        self.opened = Counter()
        self.closed = Counter()

    def read(self):
        with self.path.open() as log:
            log.seek(self.offset)
            while line := log.readline():
                if not line.endswith("\n"):
                    break
                self.offset = log.tell()
                line = line.rstrip("\n")
                if welcome := RELAY_WELCOME.search(line):
                    conn, revision = welcome.groups()
                    if self.live.get(conn) == "control":
                        self.revisions[conn] = int(revision)
                elif event := RELAY_EVENT.search(line):
                    conn, kind, action = event.groups()
                    if action == "opened":
                        self.live[conn] = kind
                        self.opened[kind] += 1
                    else:
                        self.live.pop(conn, None)
                        self.revisions.pop(conn, None)
                        self.closed[kind] += 1
        return dict(self.live)


def process_start(pid):
    # The name in parentheses can contain both spaces and right parentheses.
    tail = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(tail[19])  # starttime, field 22, in ticks since boot


def proc_sample(pid):
    proc = Path(f"/proc/{pid}")
    fds = {}
    for fd in (proc / "fd").iterdir():
        try:
            fds[fd.name] = os.readlink(fd)
        except FileNotFoundError:
            # A short-lived FD can close between enumerating and reading it.
            continue
    threads = Counter()
    for task in (proc / "task").iterdir():
        try:
            threads[(task / "comm").read_text().rstrip("\n")] += 1
        except FileNotFoundError:
            continue
    wanted = {"Rss", "Pss", "Pss_Anon", "Pss_File", "Pss_Shmem", "Private_Dirty", "Anonymous", "SwapPss"}
    memory = {}
    for line in (proc / "smaps_rollup").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in wanted:
            memory[key] = int(value.split()[0])
    return {
        "fds": fds,
        "fd_count": len(fds),
        "socket_fd_count": sum(target.startswith("socket:[") for target in fds.values()),
        "threads": dict(threads),
        "thread_count": sum(threads.values()),
        "memory_kib": memory,
    }


def write_fixture(home):
    payload = bytes(range(256)) * 1024
    (home / PAYLOAD).write_bytes(payload)
    with (home / ".retention-lines").open("wb") as out:
        for n in range(480):
            line = (f"\033[1;38;5;{16 + n % 216}m{n:03}:\033[0m "
                    "\033[3;38;2;103;180;230m整理 café 👩‍💻\033[0m "
                    "\033]8;;https://example.invalid/check\033\\check\033]8;;\033\\ "
                    "\033[4;48;5;236mcompleted\033[0m\n")
            out.write(line.encode())
    for turn in range(4):
        image = apc("f=100,a=T,i=7,q=2,C=1,c=12,r=6", base64.b64encode(png(256, turn)))
        (home / f".retention-image-{turn}").write_bytes(b"\x1b[17;4H" + image + b"\x1b[24;1H")
    (home / ".retention-delete").write_bytes(apc("a=d,d=I,i=7,q=2"))
    (home / ".retention").write_text("""cat ~/.retention-lines
for i in 0 1 2 3; do
    printf '\\033[14;1H\\033[2K\\033[1;38;5;46mProgress: %s/4\\033[0m' "$((i+1))"
    cat ~/.retention-image-$i
    sleep 0.12
done
printf '\\nSOAK-%s\\n' "$1"
""")
    return payload


def session_rows(state, header, session):
    # Current rows omit the session ID. Only consider rows under this header.
    if header not in state:
        return {}
    prefix = header.removesuffix(f"s:{session}")
    top = state[header].y
    end = min((r.y for key, r in state.items() if key.startswith(prefix + "s:") and r.y > top),
              default=float("inf"))
    return {key: r for key, r in state.items()
            if key.startswith((prefix + "w:", prefix + "cached:")) and top < r.y < end}


def tab_rect(state, header, session, tab):
    rows = session_rows(state, header, session)
    prefix = header.removesuffix(f"s:{session}")
    return rows.get(f"{prefix}w:{tab}") or rows.get(f"{prefix}cached:{len(session.encode())}:{session}:{tab}")


class Soak(Smoke):
    SESSION = "anchor"

    def __init__(self, lab, args):
        super().__init__(lab, args.bin, args.rex, backend=args.backend, api_revision=args.api_revision)
        self.args = args
        self.relay = RelayConnections(lab.dir / "logs" / "relay.log")
        self.step = "startup"
        self.number = 0

    def setup(self):
        self.lab.make()
        self.payload = write_fixture(self.lab.home)
        self.start({"toolbar_layout": "left", "sidebar_width": 320}, relay=True, restore=not self.args.no_reconnect,
                   x11_display=self.args.x11_display)
        self.pid = self.lab.load()["procs"]["gui"]["pid"]
        self.start_ticks = process_start(self.pid)
        self.anchor = self.session_id()
        self.tab = self.active_tab()
        self.pane = self.focused_block()
        self.ready(self.anchor, self.pane)

    def ready(self, session, pane):
        # Undo Close intentionally holds a background attachment. The first
        # entry in client.list need not be the window's visible session.
        self.wait_for("the GUI attachment to the expected session", lambda: any(
            session in client.get("session_ids", []) and client.get("connection_state") == "connected"
            for client in self.gui_clients()))
        self.bounds.wait_for("pane-split-right:" + pane)

    def gui_clients(self):
        return [c for c in self.clients() if c["info"]["name"] == "rex-gui"]

    def switch(self, session, tab, pane):
        # A moved tab can linger in the old session's cached view.
        view = self.json(["session", "inspect", session])
        if not any(w["window_id"] == tab for w in view["windows"]):
            raise Failed(f"tab {tab} no longer belongs to session {session}")

        header, _ = self.bounds.find(suffix=f"s:{session}")
        if not session_rows(self.bounds.read(), header, session):
            self.click(header)

        self.click_rect(self.bounds.wait(f"tab {tab} under session {session}",
                                         lambda state: tab_rect(state, header, session, tab)))
        self.ready(session, pane)

    def palette_action(self, query):
        self.keys("ctrl+shift+p")
        self.bounds.wait_for("palette")
        self.keys("text:" + query, "sleep:0.25", "enter")

    def download(self):
        self.palette_action("download from pane")
        # The pane's cwd is the lab HOME. The browser filters its listing by
        # the filename after the trailing slash and pins Download above it.
        self.keys("sleep:0.5", "end", "text:" + PAYLOAD)
        self.bounds.wait_for("palette-row-0")
        self.keys("sleep:0.25", "enter")
        self.bounds.wait_for("palette-row-1")
        self.click("palette-row-0")
        self.bounds.wait_for("palette-row-2")
        self.click("palette-row-1")  # Cancel, Download, Choose Another Folder…
        downloaded = self.lab.home / "Downloads" / PAYLOAD
        self.wait_for("the downloaded payload and its bytes", lambda: downloaded.is_file()
                      and downloaded.read_bytes() == self.payload, timeout=20)
        downloaded.unlink()
        self.bounds.wait_gone("palette")

    def reconnect(self):
        current = self.relay.read()
        if not {"control", "data"} <= set(current.values()):
            raise Failed(f"no live relay control and data connections before disconnect: {current}")
        self.lab.stop("server")
        self.wait_for("the server's old relay connections to close", lambda: self.relay.read().keys().isdisjoint(current))
        _server_start(self.lab, self.rex, restore=True)

        def reconnected():
            live = self.relay.read()
            return self.relay.revisions and "data" in live.values()

        # The socket can appear before the server has finished restoring
        # sessions. Wait for the GUI to reconnect before querying the server.
        self.wait_for("a new control welcome and pane data connection", reconnected, timeout=60)
        self.ready(self.anchor, self.pane)
        self.wait_for("live control and pane data after attachment", reconnected)

    def cycle(self, number):
        self.number = number
        self.step = "new tab and terminal workload"
        self.click("toolbar-new-tab")
        self.wait_tabs(2)
        tab = self.wait_for("the new tab in front", lambda: (active := self.active_tab()) != self.tab and active)
        pane = self.focused_block()
        self.ready(self.anchor, pane)
        self.keys(f"text:sh ~/.retention {number:06d}", "enter")

        def capture():
            return self.cli(["capture", "-s", self.SESSION, "-b", pane, "--trim"])

        self.wait_for("the terminal workload marker", lambda: f"SOAK-{number:06d}" in capture())
        if number == 1:
            self.screenshot_into_output("image")
        self.keys(f"text:cat ~/.retention-delete; printf 'CLEARED-%s\\n' {number:06d}", "enter")
        self.wait_for("the marker after image deletion", lambda: f"CLEARED-{number:06d}" in capture())
        if number == 1:
            self.screenshot_into_output("image-cleared")

        if not self.args.skip_transfer:
            self.step = "download from pane"
            self.download()

        self.step = "split, close and undo close"
        self.focus_pane()
        self.keys("ctrl+shift+d")
        panes = self.wait_panes(2)
        split = next(p for p in panes if p != pane)
        self.bounds.wait_for("pane-split-right:" + split)
        self.wait_for("the split pane to focus", lambda: self.focused_block() == split)
        self.keys("ctrl+shift+w")
        self.wait_panes(1)
        self.bounds.wait_gone("pane-split-right:" + split)
        self.keys("ctrl+alt+shift+t")
        restored = self.wait_panes(2)
        self.bounds.wait_for("pane-split-right:" + next(p for p in restored if p != pane))

        self.step = "switch tabs and close the extra tab"
        self.click(suffix="w:" + self.tab)
        self.wait_active(self.tab)
        self.bounds.wait_for("pane-split-right:" + self.pane)
        self.hover(self.bounds.find(suffix="w:" + tab)[1])
        self.click_close(f"close:{self.anchor}:{tab}")
        self.wait_tabs(1)

        self.step = "create, attach, switch twice and close a session"
        self.click("sidebar-new-session")
        other = next(s for s in self.wait_sessions(2) if s["session_id"] != self.anchor)
        sid = other["session_id"]
        view = self.json(["session", "inspect", sid])
        other_tab = view["windows"][0]["window_id"]
        other_pane = view["windows"][0]["focused_block_id"]
        self.ready(sid, other_pane)
        self.switch(self.anchor, self.tab, self.pane)
        self.switch(sid, other_tab, other_pane)
        self.palette_action("close session")
        self.wait_sessions(1)
        self.ready(self.anchor, self.pane)

        if not self.args.no_reconnect:
            self.step = "server-side disconnect and reconnect"
            self.reconnect()

    def screenshot_into_output(self, name):
        shutil.copyfile(shot(self.lab, name), self.args.out / f"{name}.png")

    def checkpoint(self, number, phase, started):
        self.step = f"{phase} checkpoint"
        if process_start(self.pid) != self.start_ticks:
            raise Failed("rex-gui no longer has its original process start time")
        # Take server readings over the direct lab socket, never via the relay.
        clients = self.gui_clients()
        attached = [s for c in clients if c.get("connection_state") == "connected" for s in c.get("session_ids", [])]
        if (self.anchor not in attached or self.tab_ids() != [self.tab] or self.pane_ids() != [self.pane]
                or {s["session_id"] for s in self.sessions()} != {self.anchor}):
            raise Failed(f"checkpoint {number} did not return to the anchor's one session, tab and pane")
        live = self.relay.read()
        cap = self.args.api_revision
        if cap is not None and any(rev > cap for rev in self.relay.revisions.values()):
            raise Failed(f"relay saw a revision above the requested r{cap}: {self.relay.revisions}")
        blocks = self.json(["block", "list", "-s", self.SESSION]).get("blocks") or []
        return {
            "checkpoint": phase, "cycle": number, "elapsed_s": round(time.monotonic() - started, 3),
            "pid": self.pid, "start_ticks": self.start_ticks, **proc_sample(self.pid),
            "clients": clients, "attached_session_count": len(attached),
            "live_relay": live, "relay_counts": dict(Counter(live.values())),
            "relay_revisions": self.relay.revisions,
            "relay_opened": dict(self.relay.opened), "relay_closed": dict(self.relay.closed),
            "visible_blocks": [b["block_id"] for b in blocks],
            "temporary_files": sorted(str(path.relative_to(self.lab.dir))
                                      for path in self.lab.dir.rglob(TRANSFER_STAGING_PREFIX + "*")),
        }


def run(lab, args, *, receipt_checkpoints=False):
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            raise SystemExit(f"{lab.dir} is reserved or already exists; choose a fresh lab name")
        if args.out.resolve().is_relative_to(lab.dir.resolve()):
            raise SystemExit("the evidence directory must be outside the lab")
        try:
            args.out.mkdir(parents=True)
        except FileExistsError:
            raise SystemExit(f"{args.out} already exists; choose a new evidence directory") from None
        lab.dir.mkdir(mode=0o700)
        soak = Soak(lab, args)
        status = 1
        try:
            run_info = {**vars(args), "out": str(args.out), "started_utc": datetime.now(UTC).isoformat()}
            (args.out / "run.json").write_text(json.dumps(run_info, indent=2) + "\n")
            soak.setup()
            if receipt_checkpoints:
                from diagnostic_receipt import SoakReceipts

                receipts = SoakReceipts(soak)
            else:
                receipts = None
            with (args.out / "checkpoints.jsonl").open("x", buffering=1) as out:
                started = time.monotonic()
                number = 0
                while True:
                    time.sleep(args.settle)
                    phase = "settled" if number else "baseline"
                    row = soak.checkpoint(number, phase, started)
                    print(json.dumps(row), file=out)
                    print(f"{phase} {number} at {row['elapsed_s']:.1f}s: {row['fd_count']} FDs, "
                          f"{row['thread_count']} threads, {row['relay_counts']}, "
                          f"PSS {row['memory_kib']['Pss']} KiB", flush=True)
                    if number and (args.cycles == number or (args.cycles is None and time.monotonic() - started >= args.seconds)):
                        break
                    number += 1
                    if receipts:
                        receipts.before_cycle()
                    soak.cycle(number)
                    if receipts:
                        receipts.after_cycle()
                if receipts:
                    receipts.finish()
                if args.idle:
                    time.sleep(args.idle)
                    print(json.dumps(soak.checkpoint(number, "idle-tail", started)), file=out)
            status = 0
        except (Failed, SystemExit, OSError, subprocess.SubprocessError) as error:
            print(f"FAIL cycle {soak.number}, {soak.step}: {error}", file=sys.stderr)
            try:
                soak.screenshot_into_output("failure")
            except (Exception, SystemExit) as shot_error:
                print(f"failure screenshot unavailable: {shot_error}", file=sys.stderr)
        finally:
            try:
                cleanup = soak.finish()
            finally:
                paths = [lab.dir / "logs" / name for name in ("gui.log", "server.log", "relay.log")]
                if status:
                    paths += [lab.dir / "logs" / name for name in ("xvfb.log", "gnome-shell.log", "dbus.log")]
                    paths.append(soak.bounds.path)
                for path in paths:
                    if path.is_file():
                        shutil.copyfile(path, args.out / path.name)
            if not cleanup:
                shutil.rmtree(lab.dir)
            else:
                print(f"cleanup incomplete; inspect {lab.dir}", file=sys.stderr)
        return status or cleanup


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="fresh lab name")
    parser.add_argument("--bin", required=True, type=lambda v: str(Path(v).resolve()))
    parser.add_argument("--rex", required=True, type=lambda v: str(Path(v).resolve()))
    parser.add_argument("--out", required=True, type=Path, help="new evidence directory")
    parser.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    parser.add_argument("--x11-display", help="explicit private Xvfb display for parallel lab runs")
    parser.add_argument("--api-revision", type=api_revision)
    length = parser.add_mutually_exclusive_group()
    length.add_argument("--seconds", type=int, default=1800)
    length.add_argument("--cycles", type=int, help="fixed cycle count for short probes")
    parser.add_argument("--settle", type=float, default=3)
    parser.add_argument("--idle", type=float, default=30, help="extra idle seconds before the last sample")
    parser.add_argument("--skip-transfer", action="store_true", help="for API revisions before r23")
    parser.add_argument("--no-reconnect", action="store_true", help="isolate retention without a server restart")
    parser.add_argument("--receipt-checkpoints", action="store_true",
                        help="exercise the local connection receipt across cycles")
    args = parser.parse_args()
    if args.seconds <= 0 or (args.cycles is not None and args.cycles <= 0) or not (0 <= args.settle <= 60 and 0 <= args.idle <= 3600):
        parser.error("use a positive run length, --settle from 0 to 60, and --idle from 0 to 3600")
    if args.api_revision is not None and args.api_revision < 23 and not args.skip_transfer:
        parser.error("--skip-transfer is required before API r23")

    def stop(signum, _frame):
        raise SystemExit(f"interrupted by signal {signum}")

    signal.signal(signal.SIGTERM, stop)
    return run(Lab(args.name), args, receipt_checkpoints=args.receipt_checkpoints)


if __name__ == "__main__":
    sys.exit(main())
