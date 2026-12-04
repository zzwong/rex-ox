#!/usr/bin/env -S python3 -I -B
"""Check that rex-gui exits cleanly when neither Vulkan nor EGL has a driver."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from core import Lab, is_installed_rex, prepare_private_directory, reap_owned_group  # noqa: E402
from gnome import Gnome  # noqa: E402
from lab import (API_MAX_REVISION, API_MIN_REVISION, _down, _server_start, backend, check, display_env,  # noqa: E402
                 relay_start, rex_command, x11_start)
from ownership_probe import ControlPeer, Interrupt, require  # noqa: E402


class RendererLab(Lab):
    def __init__(self, name):
        super().__init__(name)
        self.children = {}

    def env(self, **extra):
        env = super().env(FLATPAK_USER_DIR=self.dir / "data/flatpak", **extra)
        for key in ("VK_DRIVER_FILES", "VK_ADD_DRIVER_FILES", "LD_PRELOAD"):
            if key not in extra:
                env.pop(key, None)
        return env

    def spawn(self, role, *args, **kwargs):
        child = super().spawn(role, *args, **kwargs)
        self.children[role] = child
        return child

    def stop(self, role):
        child = self.children.get(role)
        if child is not None:
            if child.returncode is None:
                reap_owned_group(child)
            del self.children[role]
            self.forget(role, child.pid)


def no_drivers(directory):
    drivers = {}
    for variable, filename, icd in (
        ("VK_ICD_FILENAMES", "no-vulkan.json", {"api_version": "1.0.0"}),
        ("__EGL_VENDOR_LIBRARY_FILENAMES", "no-egl.json", {}),
    ):
        path = directory / filename
        icd["library_path"] = str(directory / "absent-driver.so")
        path.write_text(json.dumps({"file_format_version": "1.0.0", "ICD": icd}))
        drivers[variable] = str(path)
    return drivers


def run_gui(lab, argv, env, interrupt):
    start = time.monotonic()
    child = lab.spawn("gui", argv, env, log="gui.stderr.log", stdout=subprocess.DEVNULL)
    # Keep the leader waitable so its PID cannot be reused before group teardown.
    wait_flags = os.WEXITED | os.WNOHANG | os.WNOWAIT
    while (status := os.waitid(os.P_PID, child.pid, wait_flags)) is None and time.monotonic() - start < 5:
        interrupt.check()
        time.sleep(0.05)
    elapsed = time.monotonic() - start
    stderr = (lab.dir / "logs/gui.stderr.log").read_text(errors="replace")
    exit_code = None
    if status is not None:
        exit_code = status.si_status if status.si_code == os.CLD_EXITED else -status.si_status
    return child.pid, exit_code, elapsed, stderr


def require_renderer_diagnostic(stderr):
    require("No GPU adapter found that can configure the display surface" in stderr,
            "stderr did not include the no-adapter error")
    require("Check your graphics driver or try software rendering" in stderr,
            "stderr did not explain what to check")


def assert_launch(lab, args, peer, session, interrupt):
    def identities():
        return {row["client_id"] for row in peer.call("client.list")["clients"]}

    peer.call("session.attach", session_id=session)
    baseline = identities()
    require(peer.client_id in baseline, "client list did not include the observer")
    known_attachments = {row["client_id"] for row in peer.call("session.list_clients", session_id=session)["clients"]}
    require(known_attachments == {peer.client_id}, "expected only the observer to be attached")
    endpoint = f"unix://{lab.relay_sock}"
    env = lab.env(**display_env(lab), **no_drivers(lab.dir), REX_OX_API_REVISION=args.api_revision,
                  REX_SOCKET=endpoint, GSETTINGS_BACKEND="memory", REX_GUI_MOTION="off")
    argv = [str(args.bin)]
    if args.launch == "workspace":
        argv += ["-S", endpoint, session]
    elif args.launch == "settings":
        argv += ["--settings"]
    pid, exit_code, elapsed, stderr = run_gui(lab, argv, env, interrupt)
    with backend(lab) as display:
        windows = display.window_of(pid, None) if args.backend == "gnome" else display.windows(pid=pid)
    print(f"exit={exit_code}, elapsed={elapsed:.2f}s, windows={windows!r}\nstderr:\n{stderr}", flush=True)
    trace_path = lab.dir / "logs/relay.log"
    for _ in range(40):
        interrupt.check()
        trace = trace_path.read_text()
        opened = set(re.findall(r"\bconn (\d+) awaiting upgrade\b", trace))
        closed = set(re.findall(r"\bconn (\d+) \w+ closed$", trace, re.M))
        if opened == closed:
            break
        time.sleep(0.05)
    clients = identities()
    attachments = peer.call("session.list_clients", session_id=session)["clients"]
    attached = {row["client_id"] for row in attachments}
    negotiated = re.findall(r"\bcontrol (?:up hello|down welcome)\b", trace)
    print(f"r{peer.selected_revision}: relay opened={len(opened)}, closed={len(closed)}; "
          f"handshake frames={len(negotiated)}, new identities={len(clients - baseline)}, "
          f"new attachments={len(attached - known_attachments)}")
    require(exit_code is not None, "rex-gui was still running after five seconds")
    require(exit_code > 0, "rex-gui did not exit with an error status")
    require(not windows, "rex-gui opened a window despite having no driver")
    require_renderer_diagnostic(stderr)
    require(opened == closed and clients == baseline and attached == known_attachments,
            "the failed launch left a connection, identity or attachment behind")
    require(not negotiated, "the failed launch negotiated a client")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="unused lab name")
    parser.add_argument("--bin", type=lambda s: Path(s).resolve(strict=True), required=True)
    parser.add_argument("--rex", type=lambda s: Path(s).resolve(strict=True), required=True)
    parser.add_argument("--api-revision", type=int,
                        choices=range(API_MIN_REVISION, API_MAX_REVISION + 1), required=True)
    parser.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    parser.add_argument("--launch", choices=("workspace", "bare", "settings"), default="workspace")
    args = parser.parse_args()
    if is_installed_rex(args.rex):
        parser.error("--rex must name a dedicated lab binary, not the installed Rex")
    lab = RendererLab(args.name)
    interrupt = Interrupt()
    for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    prepare_private_directory(lab.dir.parent)
    with lab.try_lock_name() as locked:
        require(locked and not os.path.lexists(lab.dir), "choose a fresh, unreserved lab name")
        lab.dir.mkdir(mode=0o700)
        try:
            _server_start(lab, str(args.rex))
            settings = lab.dir / "config/rex-gui/settings.json"
            settings.parent.mkdir()
            settings.write_text('{"onboarded": true}')
            subprocess.run(rex_command(lab, ["new", "renderer-test", "-c", str(lab.home)]),
                           env=lab.env(), check=True, timeout=10)
            if args.backend == "gnome":
                Gnome(lab).start("1400x900", private_system_bus=True)
            else:
                x11_start(lab, None, "1400x900")
            relay_start(lab, audit_resume=True)
            with ControlPeer(lab.sock, args.api_revision, "renderer", check_interrupt=interrupt.check) as peer:
                (session,) = peer.call("session.list")["sessions"]
                assert_launch(lab, args, peer, session["session_id"], interrupt)
        finally:
            for role in reversed(list(lab.children)):
                lab.stop(role)
            require(_down(lab) == 0 and check(lab) == 0,
                    "lab teardown found a remaining process; keep the lab for inspection")
            shutil.rmtree(lab.dir)


if __name__ == "__main__":
    main()
