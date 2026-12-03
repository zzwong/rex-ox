"""Exercise local bindings against a raw pane in the private PTY lab."""

import json
import os
from pathlib import Path
import shutil
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from test_tui import GRID, SERVERS, TUI, TuiLab


PANE = r"""
import os
import tty

tty.setraw(0)
os.write(1, b"Pane input fixture\r\n")
received = bytearray()
while byte := os.read(0, 1):
    if byte == b"!":
        os.write(1, f"Pane received: {received.hex(' ')}\r\n".encode())
        received.clear()
    else:
        received += byte
"""


def kitty(code, modifiers=1):
    return f"\x1b[{code};{modifiers}u"


def wire(data):
    return "bytes:" + data.encode().hex()


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiBindings(TuiLab):
    name = "keys776"

    def check_bindings(self, revision, profile, custom):
        label = f"{profile}-{'custom' if custom else 'default'}"
        self.lab("rex", "new", label, "--window", "Shell", "-c", self.lab_dir / "home",
                 "--shell", "none", "--", sys.executable, "-I", "-B", "-c", PANE)
        config = self.lab_dir / "config/rex-tui/keys.json"
        config.parent.mkdir(parents=True, exist_ok=True)
        if custom:
            config.write_text(json.dumps({"prefix": "ctrl+a", "bindings": {
                "help": ["/", "0"], "detach": ["e"], "name-window": ["N"],
            }}))
        else:
            config.unlink(missing_ok=True)

        if profile == "kitty":
            old_prefix = kitty(93, 5)
            prefix = kitty(97, 5) if custom else old_prefix
            help_key = kitty(47) if custom else kitty("47:63", 2)
            name_key = kitty(110, 2) if custom else kitty(44)
            nav_down = kitty(57420)
            nav_up = kitty(57419)
            enter = kitty(13)
            esc = kitty(27)
            clear = kitty(117, 5)
            detach = kitty(101 if custom else 100)
        else:
            old_prefix = "\x1d"
            prefix = "\x01" if custom else old_prefix
            help_key = "/" if custom else "?"
            name_key = "N" if custom else ","
            nav_down, nav_up = "\x1b[B", "\x1b[A"
            enter, esc = "\r", "\x1b"
            clear = "\x15"
            detach = "e" if custom else "d"

        hint = "^a /" if custom else "^] ?"
        name_binding = "N" if custom else ","
        expected = "1d 01" if custom else "1d"
        out = f"r{revision}-{label}"
        paste = self.lab_dir / "window-query"
        paste.write_text("name")
        tokens = [
            "wait-grid:Pane input fixture", f"wait-grid:{hint} help", "grid:ready",
            wire(prefix + name_key), "wait-grid:name window",
            wire(esc), f"wait-grid:{hint} help",
        ]
        if custom:
            # French AZERTY types 0 with Shift on the à key.
            digit = "\x1b[224:48:48;2;48u" if profile == "kitty" else "0"
            tokens += [wire(prefix + digit), "wait-grid:Local commands",
                       wire(esc), "wait-grid-absent:Local commands"]
        tokens += [
            wire(prefix + help_key),
            "wait-grid:Local commands", "wait-grid:Rex init.lua binds pane keys", "grid:commands",
            "resize:36x12", "wait-cell:1,1: Filter: ", "grid:narrow",
            f"paste:{paste}", "wait-grid:Filter: name",
            "wait-grid:> Name window", f"wait-cell:33,2:{name_binding}", "grid:filtered",
            wire(nav_down), "wait-grid:> Name session", "grid:next",
            wire(nav_up), "wait-grid:> Name window", "grid:selected",
            wire(enter), "wait-grid:name window", "wait-grid-absent:Local commands", "grid:invoked",
            wire(clear), "text:Build review", wire(enter), "wait-grid:1:Build review", f"wait-grid:{hint} help",
            "grid:renamed",
            wire(prefix + "&"), "wait-grid:Unknown command",
        ]
        if custom:
            tokens.append(wire(old_prefix))
        tokens += [
            wire(prefix + prefix), "text:!", f"wait-grid:Pane received: {expected}", "grid:literal",
            wire(prefix + detach), "wait:[detached: detached]", "restored",
        ]
        try:
            self.lab("tui", "--bin", TUI, "--grid-bin", GRID, "--host", profile, "--session", label,
                     "--api-revision", revision, "--size", "72x16", "--timeout", "6", "--out", out,
                     "--synthetic", *tokens, timeout=45)
            literal = json.loads((self.lab_dir / f"{out}.grid-literal.json").read_text())
            self.assertIn(f"Pane received: {expected}", ["".join(row).rstrip() for row in literal["cells"]])
        except AssertionError as error:
            tail = self.lab_dir / f"{out}.txt"
            if tail.exists():
                error.add_note(tail.read_text(errors="replace")[-1800:].strip())
            raise
        finally:
            if evidence := os.environ.get("REX_LAB_TUI_BINDINGS_EVIDENCE"):
                dest = Path(evidence)
                dest.mkdir(parents=True, exist_ok=True)
                for artifact in self.lab_dir.glob(f"{out}.*.json"):
                    shutil.copyfile(artifact, dest / artifact.name)

    def check_server(self, build, revision):
        self.start(build)
        for profile in ("legacy", "kitty"):
            for custom in (False, True):
                with self.subTest(profile=profile, custom=custom):
                    self.check_bindings(revision, profile, custom)

    def test_preview_r24(self):
        self.check_server("preview.25", 24)

    def test_snapshot_r20(self):
        self.check_server("snapshot.2819", 20)

    def test_snapshot_r25(self):
        self.check_server("snapshot.2819", 25)

    def test_snapshot_r27(self):
        self.check_server("snapshot.2819", 27)
