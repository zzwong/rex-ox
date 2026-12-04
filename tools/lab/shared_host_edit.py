#!/usr/bin/env -S python3 -I -B
"""Hold a Settings save's list reply while a second client edits the same host."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import re
import shutil
import socket
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from core import Lab
from smoke import Failed, Smoke

ORIGINAL = "Share-Origin"
DRAFT = "Desk-Edit"


def require(condition, message):
    if not condition:
        raise Failed(message)


class SharedHostEdit(Smoke):
    SESSION = "Workspace"

    def focus_settings(self):
        window = self.wait_for("Settings window", lambda: next(
            (wid for wid, title in self.display.windows() if title == "Settings"), None))
        self.display.activate(window)
        if self.backend == "gnome":
            x, y, w, h = self.display.window_buffer_rect(window)
            self.place = (x, y)
            # The first virtual pointer move into a Wayland window can drop one axis.
            park = f"move:{x + 3 * w // 4},{y + h // 2}"
            self.keys(park, park)
        else:
            self.place = self.display.window_place(window)

    def edit(self, host_id):
        self.click(f"rh-more-{host_id}")
        self.keys("Home", "enter")
        self.bounds.wait_for("host-save")
        self.click("host-name-box")
        self.keys("ctrl+a", f"text:{DRAFT}")

    def run_case(self, home, args, endpoints):
        before, = home.json(["hosts", "list"])["hosts"]
        host_id = before["host"]["id"]
        trace = home.lab.dir / "logs" / "relay.log"

        def stored():
            rows = home.json(["hosts", "list"])["hosts"]
            require(len(rows) == 1 and rows[0]["host"]["id"] == host_id, "shared host identity changed")
            return rows[0]["host"]

        self.focus_main_window()
        self.keys("ctrl+shift+comma")
        self.focus_settings()
        self.click("settings-nav-remote-hosts")
        self.edit(host_id)

        offset = trace.stat().st_size

        def audit():
            with trace.open() as stream:
                stream.seek(offset)
                return stream.read()

        kit.relay_settings(home.lab, hold={"method": "hosts.list", "nth": 1, "ms": 5500})
        self.click("host-save")
        conn = self.wait_for("relay to capture the save's list reply", lambda: re.search(
            r"(conn \d+) control down captured the held reply", audit()))[1]
        require(f"{conn} control down welcome r{args.api_revision}\n" in audit(),
                "save's list read did not negotiate the requested revision")
        home.cli(["hosts", "edit", ORIGINAL, "--endpoint", endpoints[0], "--endpoint", endpoints[1]])
        require(stored()["endpoints"] == endpoints, "second client did not add the endpoint")
        self.wait_for("held reply to arrive", lambda: f"{conn} control down released the held reply" in audit())
        self.bounds.wait_for("host-edit-conflict")
        after = stored()
        require(after["endpoints"] == endpoints and after["label"] == ORIGINAL,
                "the stale save overwrote the second client")
        require("request hosts.put " not in audit(), "the stale save sent hosts.put")
        if args.evidence:
            shutil.copyfile(kit.shot(self.lab, "edit-conflict"), args.evidence)
        self.keys("esc")
        self.bounds.wait_gone("host-save")

        self.edit(host_id)
        self.click("host-save")
        self.bounds.wait_gone("host-save")
        final = stored()
        require(final["label"] == DRAFT and final["endpoints"] == endpoints,
                "a fresh rename did not preserve both endpoints")
        require(audit().count("request hosts.put ") == 1, "expected one put after reopening the form")
        print(f"PASS r{args.api_revision} {self.backend}: stale edit blocked; fresh rename preserved both endpoints")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="prefix for two unused lab names")
    parser.add_argument("--bin", required=True)
    parser.add_argument("--rex", required=True)
    parser.add_argument("--api-revision", required=True, type=int)
    parser.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    parser.add_argument("--x11-display")
    parser.add_argument("--evidence", type=Path, help="path for the conflict screenshot")
    args = parser.parse_args()
    if args.backend == "x11" and not args.x11_display:
        parser.error("X11 requires an explicit --x11-display")
    client = SharedHostEdit(Lab(args.name + "-a"), args.bin, args.rex,
                            backend=args.backend, api_revision=args.api_revision)
    home = Smoke(Lab(args.name + "-b"), args.bin, args.rex)
    with ExitStack() as locks:
        endpoints = []
        for _ in range(2):
            # Reserve an unused port without listening so probes cannot contact another service.
            sock = locks.enter_context(socket.socket())
            sock.bind(("127.0.0.1", 0))
            endpoints.append(f"https://127.0.0.1:{sock.getsockname()[1]}")
        for lab in (client.lab, home.lab):
            require(locks.enter_context(lab.try_lock_name()) and not lab.dir.exists(),
                    f"lab {lab.name} already exists or is in use")
        try:
            kit._server_start(home.lab, args.rex)
            kit.relay_start(home.lab, audit_resume=True)
            config = client.lab.dir / "state" / "rex" / "home.json"
            config.parent.mkdir(parents=True)
            config.write_text(json.dumps({"endpoint": kit.endpoint(home.lab, True), "label": "Lab Home"}))
            # Seed before starting A so its baseline is the one-endpoint entry.
            seed = {"host": {"label": ORIGINAL, "endpoints": endpoints[:1], "added_from": "fixture"}}
            home.cli(["api", "call", "hosts.put", json.dumps(seed)])
            client.start({}, x11_display=args.x11_display)
            client.run_case(home, args, endpoints)
        finally:
            left = []
            for smoke in (client, home):
                if smoke.finish() != 0:
                    left.append(smoke.lab.name)
                elif smoke.lab.dir.exists():
                    shutil.rmtree(smoke.lab.dir)
            require(not left, f"leftover processes in {', '.join(left)}")


if __name__ == "__main__":
    try:
        main()
    except Failed as error:
        raise SystemExit(f"FAIL {error}") from error
