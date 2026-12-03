#!/usr/bin/env -S python3 -I -B
"""Exercise GUI transfer limits and interruptions on a private Rex server."""

import argparse
from pathlib import Path
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from atspi_probe import private_address
from core import Lab, is_installed_rex, prepare_private_directory
from lost_reply import require
from smoke import Failed, Smoke
from transfer_fixture import (
    BYTE_CAP, DOWNLOAD, ENTRY_CAP, MIB, TRANSFER_TIMEOUT, UPLOAD,
    TransferAudit, contents, entry_tree, names, sparse_file, wait_until,
)


class GuiTransfer(Smoke):
    SESSION = "Transfer Lab"

    def __init__(self, lab, args):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.api_revision)
        self.source = lab.dir / "sources"
        self.remote = lab.home
        self.local = lab.home / "Downloads"
        self.selection = lab.dir / "selection"

    def open_gui(self, settings, *, relay):
        lab = self.lab
        x11 = self.backend == "x11"
        if x11:
            log = lab.dir / "logs/dbus-address"
            with log.open("wb") as out:
                lab.spawn("dbus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                                  f"--address=unix:path={lab.run}/bus"], lab.env(), stdout=out)
            with lab.edit_state() as state:
                state["dbus"] = self.wait_for("private session bus", lambda: log.read_text().strip())
        bus = private_address(lab, lab.load()["dbus"])
        lab.spawn("file-chooser", [sys.executable, "-I", "-B", str(Path(__file__).with_name("transfer_portal.py")),
                                  str(self.selection)], lab.env(DBUS_SESSION_BUS_ADDRESS=bus))

        def chooser_owns_name():
            reply = subprocess.check_output(
                ["gdbus", "call", "--address", bus, "--dest", "org.freedesktop.DBus",
                 "--object-path", "/org/freedesktop/DBus", "--method", "org.freedesktop.DBus.NameHasOwner",
                 "org.freedesktop.portal.Desktop"], text=True, timeout=5,
            )
            return reply.strip() == "(true,)"

        self.wait_for("private file chooser", chooser_owns_name)
        self.initial_audit = TransferAudit(lab.dir)
        super().open_gui(settings, relay=relay, x11_session_bus=x11)

    def palette_action(self, query):
        self.click("toolbar-commands")
        self.bounds.wait_for("palette")
        self.keys(f"text:{query}", "sleep:0.25", "enter")

    def upload(self, source, *, confirm=True):
        self.selection.write_text(source.name)
        self.palette_action("upload to pane folder")
        source_row = self.bounds.wait_for("palette-row-1")
        self.click("palette-row-1" if source.is_dir() else "palette-row-0")
        if confirm:
            # The source chooser and confirmation reuse row IDs.
            def confirmation(state):
                row = state.get("palette-row-1")
                return row if row != source_row else None

            self.click_rect(self.bounds.wait("the upload confirmation", confirmation))

    def download(self, source):
        self.palette_action("download from pane")
        self.keys("sleep:0.5", "end", f"text:{source.name}", "sleep:0.25", "enter")
        self.click("palette-row-0")  # Download the checked entry.
        self.bounds.wait_for("palette-row-2")
        self.click("palette-row-1")  # Cancel, Download, Choose Another Folder…

    def card(self, label, *expected):
        self.bounds.wait_for("transfer-close", timeout=TRANSFER_TIMEOUT)
        rect = self.bounds.wait_for("transfer")
        image = kit.shot(self.lab, label)
        x, y = self.place
        crop = f"{rect.w}x{rect.h}+{x + rect.x}+{y + rect.y}"
        pixels = subprocess.check_output(
            ["magick", str(image), "-crop", crop, "+repage", "-resize", "300%", "-colorspace", "gray", "png:-"],
            timeout=5,
        )
        text = subprocess.check_output(
            ["tesseract", "stdin", "stdout", "-l", "eng", "--psm", "6"], input=pixels, timeout=10,
        ).decode()
        sentence = " ".join(text.split())
        require(all(part.casefold() in sentence.casefold() for part in expected),
                f"{label}: expected {expected!r} in transfer card, read {sentence!r}")
        self.click("transfer-close")
        self.bounds.wait_gone("transfer")

    def round_trip(self, source, count):
        expected = contents(source)
        require(len(expected) == count, f"{source.name}: wrong fixture entry count")
        remote_before, local_before = names(self.remote), names(self.local)
        self.upload(source)
        self.card(f"{source.name}-uploaded", f"Uploaded {source.name}")
        require(names(self.remote) == remote_before | {source.name}, "wrong server publication or staging residue")
        require(contents(self.remote / source.name) == expected, f"{source.name}: uploaded content differs")
        self.download(source)
        self.card(f"{source.name}-downloaded", f"Downloaded {source.name}")
        require(names(self.local) == local_before | {source.name}, "wrong local publication or staging residue")
        require(contents(self.local / source.name) == expected, f"{source.name}: downloaded content differs")
        print(f"PASS  {source.name}: exact upload and download, including {count} entries", flush=True)

    def refuse_over_limit(self, source, limit):
        remote_before, local_before = names(self.remote), names(self.local)
        self.upload(source, confirm=False)
        self.card(f"{source.name}-upload-refused", "Nothing was uploaded", limit)
        require(names(self.remote) == remote_before, "refused upload changed the server destination")
        remote_source = source.rename(self.remote / source.name)
        self.download(remote_source)
        self.card(f"{source.name}-download-refused", "Download failed", limit)
        require(names(self.local) == local_before, "refused download changed the local destination")
        require(names(self.remote) == remote_before | {source.name}, "refused download changed the server paths")
        remote_source.rename(source)
        print(f"PASS  {source.name}: refused both ways without publishing or leaving staging", flush=True)

    def wait_reconnected(self, audit, session):
        wait_until(audit.revisions, 25, "a new relay welcome")
        require(audit.revisions() == {self.api_revision}, "GUI reconnected at the wrong revision")
        self.wait_for("the GUI to reattach", lambda: any(
            client["info"]["name"] == "rex-gui" and client["connection_state"] == "connected"
            and session in client.get("session_ids", []) for client in self.clients()), timeout=20)

    def lose_receipt(self, session):
        source = self.source / "receipt"
        source.write_bytes(b"synthetic commit receipt\n")
        expected = contents(source)
        remote_before = names(self.remote)
        audit = TransferAudit(self.lab.dir)
        audit.arm_receipt_hold(self.lab)
        self.upload(source)
        audit.wait_held_receipt(self.remote / source.name)
        self.lab.stop("relay")
        reconnected = TransferAudit(self.lab.dir)
        kit.relay_start(self.lab, audit_resume=True)
        self.card("lost-receipt", "outcome is unknown")
        self.wait_reconnected(reconnected, session)
        require(audit.requests() == {UPLOAD: 1}, f"expected one upload request, saw {audit.requests()}")
        require(names(self.remote) == remote_before | {source.name}, "lost-receipt upload left unexpected server paths")
        require(contents(self.remote / source.name) == expected, "published receipt fixture differs")
        print("PASS  lost receipt: server published exact bytes, GUI reported unknown, one upload request", flush=True)

    def restart_during_extraction(self, session, pane):
        source = entry_tree(self.source / "interrupted-upload", ENTRY_CAP)
        expected = contents(source)
        remote_before, local_before = names(self.remote), names(self.local)
        audit = TransferAudit(self.lab.dir)
        self.upload(source)

        def extracting():
            return any(next(stage.rglob("entry-0000"), None) is not None
                       for stage in self.remote.glob(".rex-fs-*"))

        wait_until(extracting, 25, "the server extracting a file into upload staging")
        require(not (self.remote / source.name).exists(), "the interrupted upload had already published")
        self.lab.stop("server")
        require(not (self.remote / source.name).exists(), "the upload published during shutdown")
        reconnected = TransferAudit(self.lab.dir)
        kit._server_start(self.lab, self.rex, restore=True)
        self.card("interrupted-extraction", "outcome is unknown")
        self.wait_reconnected(reconnected, session)
        require(audit.requests() == {UPLOAD: 1}, f"expected one interrupted upload request, saw {audit.requests()}")
        require(names(self.remote) == remote_before, "server restart left upload staging or a published path")
        require(names(self.local) == local_before, "server restart changed the local download directory")
        require(contents(source) == expected, "server restart changed the local upload source")
        blocks = self.json(["block", "list", "-s", session])["blocks"]
        require([block["block_id"] for block in blocks] == [pane], "server restart left a transfer block")
        print("PASS  server restart during extraction: no published path, staging gone, no retry", flush=True)

    def exercise(self, display):
        self.lab.make()
        self.source.mkdir()
        self.local.mkdir()
        self.start({"toolbar_layout": "left", "sidebar_width": 320, "color_scheme": "light"},
                   relay=True, restore=True, x11_display=display)
        session = self.session_id()
        pane = self.focused_block()
        self.round_trip(sparse_file(self.source / "at-size", BYTE_CAP), 1)
        self.round_trip(entry_tree(self.source / "at-count", ENTRY_CAP), ENTRY_CAP)
        self.refuse_over_limit(sparse_file(self.source / "over-size", 1024 * MIB), "100 MiB")
        self.refuse_over_limit(entry_tree(self.source / "over-count", ENTRY_CAP + 1), "4096 files")
        require(self.initial_audit.revisions() == {self.api_revision}, "GUI negotiated the wrong revision")
        requests = self.initial_audit.requests()
        require(requests == {UPLOAD: 2, DOWNLOAD: 4}, f"unexpected requests for the limit cases: {requests}")
        self.lose_receipt(session)
        self.restart_during_extraction(session, pane)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="a fresh lab name")
    parser.add_argument("--bin", type=Path, required=True, help="rex-gui binary")
    parser.add_argument("--rex", type=Path, required=True, help="dedicated Rex server binary")
    parser.add_argument("--api-revision", type=kit.api_revision, required=True)
    parser.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    parser.add_argument("--display", help="explicit X11 display, e.g. :174")
    parser.add_argument("--evidence", type=Path, help="copy card screenshots to this directory")
    args = parser.parse_args()
    if args.api_revision < 23:
        parser.error("file transfers require Rex API r23 or later")
    if args.backend == "x11" and not args.display:
        parser.error("X11 needs an explicit --display")
    if not args.rex.is_file() or is_installed_rex(args.rex):
        parser.error("--rex must name a dedicated Rex server binary")
    if not args.bin.is_file():
        parser.error("--bin must name a rex-gui binary")

    lab = Lab(args.name)
    prepare_private_directory(lab.dir.parent)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            parser.error("choose a fresh lab name")
        lab.dir.mkdir(mode=0o700)
        scenario = GuiTransfer(lab, args)
        try:
            scenario.exercise(args.display)
            if args.evidence:
                args.evidence.mkdir(parents=True, exist_ok=True)
                for shot in lab.shots.glob("*.png"):
                    shutil.copyfile(shot, args.evidence / f"{args.backend}-r{args.api_revision}-{shot.name}")
        except (AssertionError, Failed, SystemExit) as error:
            print(f"FAIL  {error}\nDiagnostics are in {lab.dir}", file=sys.stderr)
            return 1
        finally:
            try:
                lab.stop("file-chooser")
            finally:
                cleanup = scenario.finish()
        if cleanup:
            return cleanup
        shutil.rmtree(lab.dir)
    return 0


if __name__ == "__main__":
    sys.exit(main())
