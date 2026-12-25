#!/usr/bin/env -S python3 -I -B
"""Measure terminal drop transfers and their effects in one private Rex lab."""

import argparse
import base64
from contextlib import ExitStack, contextmanager
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import shlex
import signal
import socket
import struct
import sys
import tarfile
import time
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parent))

from ownership_probe import Interrupt, View, dedicated_server, require, single_block
from pane_host_probe import BUILDS, FixtureLab, Peer, start_lab
from terminal_link import ControlSocket, TIMEOUT

DROP = "com.superlogical.terminal.drop"
FS_DROP = "com.superlogical.fs.drop"
FS_DRAG = "com.superlogical.fs.drag"
UPLOAD = "com.superlogical.terminal.upload_begin"
BYTES = "rex.data.bytes.v1"
EXTRA_BUILDS = {
    "264dc38f3b3438f4d260062eb3126aa22cb356eae22e159d80ef265ca864c694": ("1.0.2-snapshot.3416", 50, 49),
    "8b23c932b5e19cbf2909addc65e04686f62f4f4c82c3649f9b724ca409ae5f4c": ("1.1.0-snapshot.3555", 57, 57),
}
READER = """import os, sys, tty
with open(sys.argv[1], 'wb', buffering=0) as log:
    tty.setraw(0)
    log.write(b'ready\\n')
    while chunk := os.read(0, 4096):
        log.write(chunk)
"""


def emit(case, **result):
    print(json.dumps({"case": case, **result}, sort_keys=True), flush=True)


def error(reply):
    return (reply.get("error") or {}).get("code")


@contextmanager
def byte_stream(peer, ticket):
    wire = ControlSocket(peer.path, peer.revision, "drop-data")
    deadline = time.monotonic() + TIMEOUT
    with socket.socket(socket.AF_UNIX) as wire.sock:
        wire.set_deadline(deadline)
        wire.sock.connect(str(peer.path))
        pid, uid, _ = struct.unpack("3i", wire.sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        require((pid, uid) == (peer.expected_pid, os.getuid()), "data socket is not the lab's server")
        with wire.sock.makefile("rb") as wire.stream:
            wire.upgrade(deadline, path="/api/data", protocol=BYTES)
            hello = b"\x01" + base64.urlsafe_b64decode(ticket + "==")
            require(len(hello) == 17, "invalid data ticket length")
            wire.send(2, hello, deadline)
            fin, opcode, data = wire.receive(deadline)
            require(fin and opcode == 2 and len(data) == 32 and data[0] == 0x81,
                    "the server did not accept the data ticket")
            yield wire


def send(wire, content):
    deadline = time.monotonic() + TIMEOUT
    for i in range(0, len(content), 65536):
        wire.send(2, content[i:i + 65536], deadline)


def finish(wire):
    deadline = time.monotonic() + TIMEOUT
    wire.send(2, b"", deadline)
    while True:
        fin, opcode, data = wire.receive(deadline)
        if opcode == 8:
            require(len(data) >= 2, "data stream ended without a close status")
            wire.send(8, data, deadline)
            return int.from_bytes(data[:2], "big")
        if opcode == 9:
            wire.send(10, data, deadline)
        else:
            require(fin and opcode == 2 and not data, "unexpected output on a drop data stream")


def fixture_owner(member):
    member.uid = member.gid = 0
    member.uname = member.gname = ""
    return member


def archive(path):
    buf = BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        tar.add(path, arcname=path.name, filter=fixture_owner)
    return buf.getvalue()


def sample_files(root, count):
    root.mkdir()
    result = [root / f"item {n:02}.txt" for n in range(count)]
    for n, path in enumerate(result):
        path.write_bytes(f"Synthetic item {n:02}\n".encode())
    return result


def item(path, local=False):
    row = {"kind": "directory" if path.is_dir() else "file", "name": path.name}
    if path.is_file():
        row["size"] = path.stat().st_size
    if local:
        row["path"] = str(path)
    return row


def tree(root):
    return {p.relative_to(root).as_posix(): p.read_bytes() if p.is_file() else None for p in root.rglob("*")}


def wait(peer, test, why):
    deadline = time.monotonic() + TIMEOUT
    while not test():
        peer.check_interrupt()
        require(time.monotonic() < deadline, why)
        time.sleep(0.02)


class Pane:
    def __init__(self, peer, lab, name):
        self.peer = peer
        self.uploads = lab.dir / "server-state" / "uploads"
        self.cwd = lab.home / name
        self.cwd.mkdir()
        self.input = lab.dir / f"{name}.input"
        self.other = lab.dir / f"{name}.other"
        created = peer.must("session.create", label=name, initial_windows=[{"layout": self.layout(self.other)}])
        self.session = created["session_id"]
        self.focus = single_block(created["initial_windows"][0])
        peer.must("session.attach", session_id=self.session)
        self.block = single_block(peer.must("session.new_split", session_id=self.session, anchor_id=self.focus,
                                            direction="horizontal", side="after", focus=False,
                                            layout=self.layout(self.input)))
        wait(peer, lambda: all(p.exists() and p.read_bytes() == b"ready\n" for p in (self.input, self.other)),
             "raw PTYs did not become ready")

    def layout(self, log):
        return {"block": {"flavor": "com.superlogical.terminal.shell", "options": {
            "cwd": str(self.cwd), "command": [sys.executable, "-I", "-B", "-c", READER, str(log)],
        }}}

    def rpc(self, method, **args):
        return self.peer.rpc(method, session_id=self.session, block_id=self.block, **args)

    def io(self):
        return self.input.read_bytes().removeprefix(b"ready\n")

    def fs(self):
        return {"cwd": tree(self.cwd), "uploads": tree(self.uploads)}

    def upload_residue(self, baseline):
        after = tree(self.uploads)
        entries = {Path(name): value for name, value in after.items() if name not in baseline or baseline[name] != value}
        directories = {path for path, value in entries.items() if value is None}
        parents = {Path(name).parent for name in after}
        return {"files": len(entries) - len(directories), "directories": len(directories),
                "nested_directories": sum(path.parent in directories for path in directories),
                "empty_directories": len(directories - parents)}

    def check_focus(self):
        view = View.read(self.peer, self.session)
        require(view.focus[view.active] == self.focus and self.other.read_bytes() == b"ready\n",
                "the drop changed focus or sent input to the focused pane")

    def drop(self, paths, local=False):
        return self.rpc(DROP, args={"items": [item(p, local) for p in paths]})

    def stream(self, ref):
        reply = self.rpc("data.connect", data_ref_id=ref, subprotocol=BYTES)
        require(error(reply) is None, f"drop data.connect returned {error(reply)}")
        return byte_stream(self.peer, reply["payload"]["ticket"])

    def verify_paths(self, paths, previous, *, local=False):
        wait(self.peer, lambda: bool(self.io()), "no drop paths reached the PTY")
        time.sleep(0.2)
        self.check_focus()
        raw = self.io()
        require(raw.endswith(b" ") and not any(c in raw for c in b"\r\n\x1b"),
                "expected a trailing space and no control bytes in pasted paths")
        names = shlex.split(raw.decode())
        require(len(names) == len(paths), "wrong path count in pasted paths")
        for name, src in zip(names, paths, strict=True):
            dst = self.cwd / name
            require(dst.name == src.name, "wrong name or order in pasted paths")
            if src.is_dir():
                require(dst.is_dir() and tree(dst) == tree(src), "directory tree or contents differ")
            else:
                require(dst.read_bytes() == src.read_bytes(), "file contents differ")
            if local:
                require(dst == src, "the local drop did not paste the original path")
            else:
                require(dst.is_relative_to(self.uploads), "copy did not land in terminal uploads")
        if local:
            require(self.fs() == previous, "the local path drop made a copy")
        else:
            require(self.fs()["cwd"] == previous["cwd"], "drop modified the running program's cwd")
        return {"pasted": len(names), "paths": "original" if local else "uploads", "bytes_match": True,
                "trailing_space": raw.endswith(b" "), "enter": False, "focus_changed": False}


def transfers(reply, count):
    require(error(reply) is None, f"terminal drop returned {error(reply)}")
    send_refs = (reply.get("payload") or {}).get("send") or []
    refs = sorted((r["item"], r["ref"]) for r in send_refs)
    require([i for i, _ in refs] == list(range(count)) and len({r for _, r in refs}) == count,
            "drop did not return one unique target ref per expected item")
    return refs


def successful_drop(peer, lab, name, paths, *, local=False):
    pane = Pane(peer, lab, name)
    before = pane.fs()
    refs = transfers(pane.drop(paths, local), 0 if local else len(paths))
    statuses = []
    for i, ref in refs:
        require(not pane.io(), "paths reached the PTY before the last item")
        with pane.stream(ref) as wire:
            send(wire, archive(paths[i]))
            statuses.append(finish(wire))
    require(all(code == 1000 for code in statuses), f"drop ended with close statuses {statuses}")
    emit(name, close_codes=statuses, refs=len(refs), **pane.verify_paths(paths, before, local=local))


def shell_prompt_drop(peer, lab, source, *, mixed_hints=False):
    label = "shell-mixed-hint" if mixed_hints else "shell-prompt"
    cwd = lab.home / label
    cwd.mkdir()
    rc = lab.home / "drop.bashrc"
    prompt = "DROP-PROMPT> "
    rc.write_text(f"PS1={shlex.quote(prompt)}\n")
    layout = {"block": {"flavor": "com.superlogical.terminal.shell", "options": {
        "cwd": str(cwd), "command": ["/bin/bash", "--noprofile", "--rcfile", str(rc), "-i"],
    }}}
    created = peer.must("session.create", label=label, initial_windows=[{"layout": layout}])
    dest = {"session_id": created["session_id"], "block_id": single_block(created["initial_windows"][0])}
    peer.must("session.attach", session_id=dest["session_id"])

    def capture():
        return peer.must("com.superlogical.terminal.format", **dest, args={"trim": True, "unwrap": True})["content"]

    wait(peer, lambda: prompt.strip() in capture(), "Bash did not show its prompt")
    if mixed_hints:
        require(not list(cwd.iterdir()), "Bash fixture's working directory was not empty")
        missing = source.with_name("missing.txt")
        require(not missing.exists(), "missing-path fixture exists")
        unreadable = {**item(source), "name": missing.name, "path": str(missing)}
        reply = peer.rpc(DROP, **dest, args={"items": [item(source, local=True), unreadable]})
        require(error(reply) is None, f"mixed-hint drop returned {error(reply)}")
        refs = reply["payload"].get("send") or []
        require([ref["item"] for ref in refs] == [1], "the mixed drop did not request only the missing item")
        directories = sum(p.is_dir() for p in cwd.iterdir())
        require(directories > 0, "the mixed-hint drop did not create a working-directory entry")
        emit(label, requested_items=[1], cwd_directories=directories, streams_opened=0)
        return

    uploads = lab.dir / "server-state" / "uploads"
    before = tree(uploads)
    reply = peer.rpc(DROP, **dest, args={"items": [item(source)]})
    ref = transfers(reply, 1)[0][1]
    ticket = peer.must("data.connect", **dest, data_ref_id=ref, subprotocol=BYTES)["ticket"]
    with byte_stream(peer, ticket) as wire:
        send(wire, archive(source))
        code = finish(wire)
    expected = prompt + "./" + source.name.replace(" ", "\\ ")
    wait(peer, lambda: expected in capture(), "Bash did not show the relative path at the prompt")
    require(code == 1000 and tree(cwd) == {source.name: source.read_bytes()} and tree(uploads) == before,
            "prompt drop did not copy only to the shell's working directory")
    require(capture().count(prompt.strip()) == 1, "prompt drop ran another shell command")
    emit("shell-prompt", close_code=code, paths="relative", copy="cwd", bytes_match=True, enter=False)


def cancellation_pane(peer, lab, name):
    pane = Pane(peer, lab, name)
    baseline = tree(pane.uploads)
    # Rex can create server locks before any transfer.
    require(not any(pane.cwd.iterdir()) and all(Path(name).parts[0] == ".locks" for name in baseline),
            "cancellation did not start before all file transfers")
    return pane, baseline


def observe_cancellation(pane, baseline, label, **details):
    started = time.monotonic()
    for elapsed in (1, 65):
        until = started + elapsed
        while time.monotonic() < until:
            pane.peer.check_interrupt()
            require(not pane.io(), "cancelled transfer pasted paths")
            time.sleep(min(0.1, max(0, until - time.monotonic())))
        remaining = pane.upload_residue(baseline)
        require(not pane.io() and not any(pane.cwd.iterdir()) and remaining["files"] == 0,
                "cancelled transfer left new files or input")
        pane.check_focus()
        emit(label, elapsed_seconds=elapsed, pasted=0, **details, **remaining)


def cancelled_drop(peer, lab, paths):
    pane, baseline = cancellation_pane(peer, lab, "cancel-drop")
    refs = transfers(pane.drop(paths), len(paths))
    with pane.stream(refs[0][1]) as wire:
        send(wire, archive(paths[0]))
        first = finish(wire)
    require(first == 1000 and not pane.io(), "the first item did not finish without pasting paths")
    with pane.stream(refs[1][1]) as wire:
        send(wire, archive(paths[1])[:520])
    observe_cancellation(pane, baseline, "cancel-drop", completed_items=1, partial_items=1, first_close=first)


def cancelled_upload(peer, lab):
    paths = sample_files(lab.dir / "source", 2)
    pane, baseline = cancellation_pane(peer, lab, "cancel-upload")
    batch = str(uuid4())
    with ExitStack() as streams:
        opened = []
        for i, path in enumerate(paths):
            reply = pane.rpc(UPLOAD, args={"ref": f"upload:{uuid4()}", "name": path.name, "size": path.stat().st_size,
                                           "batch": batch, "index": i, "count": len(paths)})
            require(error(reply) is None, f"upload_begin returned {error(reply)}")
            opened.append(streams.enter_context(byte_stream(peer, reply["payload"]["ticket"])))
        send(opened[0], paths[0].read_bytes())
        opened[0].send(2, b"", time.monotonic() + TIMEOUT)
        send(opened[1], paths[1].read_bytes()[:4])
        opened[1].sock.shutdown(socket.SHUT_RDWR)
        deadline = time.monotonic() + TIMEOUT
        fin, opcode, data = opened[0].receive(deadline)
        require(fin and opcode == 8 and len(data) >= 2, "the interrupted upload did not end its sibling stream")
        code = int.from_bytes(data[:2], "big")
        require(code != 1000, "the interrupted upload reported success")
    observe_cancellation(pane, baseline, "cancel-upload", ended_items=1, partial_items=1, sibling_close=code)


def capabilities(peer, lab, local, *, pre_copy):
    pane = Pane(peer, lab, "capabilities")
    rows = peer.must("session.list_blocks", session_id=pane.session)["blocks"]
    row = next(row for row in rows if row["block_id"] == pane.block)
    catalog = peer.must("help.all")
    methods = {row["invoke"]["method"] for block_type in catalog["block_types"] for row in block_type["methods"]}
    offered = {method: method in methods for method in (DROP, FS_DROP, FS_DRAG)}
    require(offered[DROP] == (peer.revision != 31), "unexpected terminal drop catalog entry")
    # Builds from 1.1.0-snapshot.3750 also accept dragged text, at every pin from r49.
    kinds = ["file", "directory", "text/plain"] if peer.maximum >= 67 else ["file", "directory"]
    require(row.get("drop") == (kinds if peer.revision >= 49 else None), "unexpected drop list on the terminal row")
    before = pane.fs()
    reply = pane.drop([local])
    if peer.revision == 31:
        expected = "method_not_found"
    elif peer.revision < 49:
        expected = "revision_too_low"
    else:
        expected = "refused" if pre_copy else None
    require(error(reply) == expected, f"remote pathless drop returned {error(reply)}, expected {expected}")
    refs = []
    if expected is None:
        refs = transfers(reply, 1)
        with pane.stream(refs[0][1]) as wire:
            send(wire, archive(local))
            require(finish(wire) == 1000, "pathless pin check did not complete")
        pane.verify_paths([local], before)
    if not refs:
        time.sleep(0.2)
        require(not pane.io() and pane.fs() == before, "a drop without transfer pasted paths or left files behind")
    emit("capabilities", offered=offered, terminal_drop=row.get("drop"), pathless_error=error(reply), refs=len(refs))
    if peer.revision >= 49:
        flavor = "com.superlogical.onboarding.onboarding"
        other = peer.must("session.new_block", session_id=pane.session, flavor=flavor)["block_id"]
        rows = peer.must("session.list_blocks", session_id=pane.session)["blocks"]
        other_row = next(row for row in rows if row["block_id"] == other)
        require("drop" not in other_row, "the onboarding block advertised drop support")
        reply = peer.rpc(DROP, session_id=pane.session, block_id=other, args={"items": [item(local)]})
        require(error(reply) is not None, "the onboarding block accepted a terminal drop")
        emit("no-drop-row", flavor=flavor, error=error(reply))


def run(peer, lab, build):
    sources = lab.dir / "source"
    sources.mkdir()
    three = sample_files(sources / "three", 3)
    many = sample_files(sources / "many", 17)
    folder = sources / "nested folder"
    sample_files(folder, 1)
    sample_files(folder / "child", 1)
    (folder / "empty").mkdir()
    if peer.revision >= 51:
        cancelled_drop(peer, lab, three[:2])
    capabilities(peer, lab, three[0], pre_copy=build == "1.0.2-snapshot.3416")
    if peer.revision >= 49:
        successful_drop(peer, lab, "local-file", three[:1], local=True)
    if peer.revision >= 51:
        successful_drop(peer, lab, "three-files", three)
        successful_drop(peer, lab, "directory", [folder])
        successful_drop(peer, lab, "seventeen-files", many)
    if peer.revision >= 55:
        shell_prompt_drop(peer, lab, three[0])
        shell_prompt_drop(peer, lab, three[0], mixed_hints=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name", help="fresh lab name")
    p.add_argument("--rex", type=Path, required=True)
    p.add_argument("--revision", type=int, choices=(31, 48, 49, 50, 51, 52, 55, 57, *range(69, 74)), required=True)
    args = p.parse_args()
    interrupt = Interrupt()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    try:
        rex = dedicated_server(args.rex)
        with rex.open("rb") as stream:
            fixture = {**BUILDS, **EXTRA_BUILDS}.get(hashlib.file_digest(stream, "sha256").hexdigest())
        require(fixture is not None, "Rex fixture does not match a recorded checksum")
        build, maximum, minimum = fixture
        require(minimum <= args.revision <= maximum, "pin is outside the fixture's recorded range")
        lab = FixtureLab(args.name)
        with start_lab(lab, rex, interrupt), Peer(lab, args.revision, "drop", interrupt) as peer:
            emit("welcome", build=build, revision=peer.selected_revision, server_max=peer.maximum)
            run(peer, lab, build)
        compare_upload = args.revision == 31 or args.revision >= 55
        if compare_upload:
            legacy = FixtureLab(args.name + "-up")
            with start_lab(legacy, rex, interrupt), Peer(legacy, args.revision, "upload", interrupt) as peer:
                cancelled_upload(peer, legacy)
        emit("teardown", status="PASS", labs=1 + compare_upload)
    except (OSError, ValueError) as exc:
        emit("error", message=str(exc))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
