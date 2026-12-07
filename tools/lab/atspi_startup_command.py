#!/usr/bin/env -S python3 -I -B
"""Check Startup command traversal and saving with a private AT-SPI bus."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from atspi_probe import walk
from atspi_settings_search import SearchLab, SearchProbe, output_path
from core import WORKSPACE_TITLE
from recording import record
from smoke import Failed

FIELD = "Startup command"
APPLY = "Apply"
PREVIOUS = "Prefer generated titles"
NEXT = "Search Settings"
COMMAND = "/bin/echo sample"
MULTILINE = "/bin/echo first\n/bin/echo second"
PALETTE = "Search commands, sessions, and tabs…"


class StartupProbe(SearchProbe):
    def snapshot(self):
        def read(root):
            focus = []
            draft = None
            enabled = None
            for node, _ in walk(root):
                name = node.get_name()
                if self.state(node, "FOCUSED"):
                    focus.append(name)
                if name == FIELD and self.state(node, "EDITABLE"):
                    draft = self.atspi.Text.get_text(node, 0, -1)
                if name == APPLY and node.get_role() == self.atspi.Role.PUSH_BUTTON:
                    enabled = self.state(node, "ENABLED")
            return {"focus": focus, "draft": draft, "apply_enabled": enabled}

        return self.read_app("Settings tree from the exact GUI PID", read)

    def step(self, *keys, focus=None, still=None, clip=None):
        if clip and self.args.clip:
            video = record(self.lab, clip, 3, 30, None, ["sleep:0.4", *keys])
            shutil.copyfile(video, self.args.out / clip)
        else:
            self.keys(*keys)
        time.sleep(0.23)
        state = self.snapshot()
        if focus is not None and state["focus"] != [focus]:
            try:
                self.wait_named(focus, "FOCUSED")
            except Failed:
                pass  # Report the observed node, draft and settings below.
            state = self.snapshot()
        state["saved"] = self.saved_command()
        print(json.dumps({"pid": self.pid, "keys": keys, "still": still, **state}), flush=True)
        if still:
            self.shot(still)
        if focus is not None:
            assert state["focus"] == [focus], f"{keys}: expected {focus!r}, got {state['focus']!r}"
        return state

    def saved_command(self):
        settings = self.lab.dir / "config/rex-gui/settings.json"
        return json.loads(settings.read_text()).get("startup_command", "")

    def draft(self, state, text, *, enabled, saved=""):
        assert (state["draft"], state["apply_enabled"], state["saved"]) == (text, enabled, saved), state

    def find_field(self):
        self.step("ctrl+f", focus=NEXT)
        self.step("ctrl+a", focus=NEXT)
        self.step(f"text:{FIELD}", focus=NEXT)
        self.wait_named(FIELD, "SELECTED")
        self.step("enter", focus=FIELD)

    def paste(self, text):
        if self.backend == "gnome":
            self.display.set_clipboard_text(text)
        else:
            source = self.lab.dir / "paste.txt"
            source.write_text(text)
            env = self.lab.env(**kit.display_env(self.lab))
            self.lab.spawn("clipboard", ["sh", "-c", 'exec xsel --clipboard --input --nodetach < "$1"',
                                         "sh", str(source)], env)
            self.wait_for("private clipboard", lambda: subprocess.check_output(
                ["xsel", "--clipboard", "--output"], env=env, text=True, timeout=5) == text)

    def workspace_save(self, command):
        self.display.activate(self.workspace_window)
        self.keys("ctrl+shift+p")
        self.wait_named(PALETTE, "FOCUSED")
        self.keys("text:Startup Command", "sleep:0.25", "enter", "sleep:0.25", f"text:{command}", "enter")
        self.wait_for("workspace Startup Command save", lambda: self.saved_command() == command)
        # Opening the palette again without explicitly activating the workspace
        # shows that sync did not activate Settings.
        self.keys("ctrl+shift+p")
        self.wait_named(PALETTE, "FOCUSED")
        self.keys("esc")
        print(json.dumps({"workspace_saved": command, "workspace_retained_focus": True}), flush=True)
        self.display.activate(self.settings_window)

    def workspace_sync(self):
        draft = COMMAND + " pending"
        other = COMMAND + " other"
        self.step("ctrl+a", focus=FIELD)
        self.draft(self.step(f"text:{draft}", focus=FIELD), draft, enabled=True, saved=COMMAND + " final")
        self.step("tab", focus=APPLY, still="sync-apply")

        self.workspace_save(other)
        self.draft(self.step(focus=APPLY, still="sync-different"), draft, enabled=True, saved=other)
        self.workspace_save(draft)
        self.draft(self.step(focus=FIELD, still="sync-matching"), draft, enabled=False, saved=draft)

        self.step("ctrl+a", focus=FIELD)
        self.step(f"text:{other}", focus=FIELD)
        self.step("ctrl+f", focus=NEXT)
        self.workspace_save(other)
        self.draft(self.step(focus=NEXT, still="sync-other-focus"), other, enabled=False, saved=other)
        self.pass_check("workspace save only returns focus to Startup command when focused Apply becomes disabled")

    def reveal_apply(self):
        if self.backend == "x11":
            x, y = self.display.window_place(self.settings_window)
            bottom = self.display.window_size(self.settings_window)[1]
        else:
            x, y, _, _ = self.display.window_buffer_rect(self.settings_window)
            _, frame_y, _, height = self.display.focused()
            bottom = frame_y - y + height
        self.step("shift+tab", focus=FIELD)
        move = f"move:{x + 540},{y + 350}"
        self.draft(self.step(move, move, "scroll:-45", focus=FIELD, still="apply-offscreen"), COMMAND, enabled=True)
        hidden = self.extents(self.wait_named(APPLY, "ENABLED"))
        assert hidden.y >= bottom, f"Apply was not scrolled out of view: y={hidden.y}, window bottom={bottom}"
        self.draft(self.step("tab", focus=APPLY, still="apply-revealed", clip="reveal.mp4"), COMMAND, enabled=True)
        shown = self.extents(self.wait_named(APPLY, "FOCUSED"))
        print(f"Apply reveal: y={shown.y}..{shown.y + shown.height}, window bottom={bottom}", flush=True)
        assert 0 <= shown.y < shown.y + shown.height <= bottom, "Apply's focus border is clipped"
        self.pass_check("Tab reveals the full focused Apply button, including its border")

    def run(self):
        self.lab.make()
        self.start({"color_scheme": "dark"}, relay=True)
        self.workspace_window = self.display.wait_for_window(WORKSPACE_TITLE, self.pid)
        self.keys("ctrl+shift+comma")
        self.settings_window = self.display.wait_for_window("Settings", self.pid)
        self.display.activate(self.settings_window)
        self.find_field()
        self.draft(self.step(f"text:{COMMAND}", focus=FIELD, still="field"), COMMAND, enabled=True)

        # Start with a valid draft so both directions have an unambiguous target.
        forward = self.step("tab", still="forward", clip="tab.mp4")
        if forward["focus"] == [APPLY]:
            self.step("shift+tab", focus=FIELD)
        reverse = self.step("shift+tab", still="reverse")
        assert forward["focus"] == [APPLY] and reverse["focus"] == [PREVIOUS], (
            f"valid draft: expected Tab → Apply and Shift+Tab → {PREVIOUS}; "
            f"got {forward['focus']} and {reverse['focus']}"
        )
        for state in (forward, reverse):
            self.draft(state, COMMAND, enabled=True)
        self.step("tab", focus=FIELD)
        self.step("tab", focus=APPLY)
        self.draft(self.step("tab", focus=NEXT), COMMAND, enabled=True)
        self.step("shift+tab", focus=APPLY)
        self.pass_check("valid draft traverses both neighbors and Apply without saving or editing")
        self.reveal_apply()

        # Count replacements, not just the final file contents: two writes of
        # the same command would leave identical settings on disk.
        directory = self.lab.dir / "config/rex-gui"
        writes = self.lab.dir / "settings-writes"
        ready = self.lab.dir / "logs/save-watch.log"
        with writes.open("wb") as stdout:
            self.lab.spawn("save-watch", ["inotifywait", "-m", "-e", "moved_to", "--format", "%f", str(directory)],
                           self.lab.env(LC_ALL="C"), stdout=stdout)
        self.wait_for("settings watcher", lambda: "Watches established" in ready.read_text())

        def saves():
            return writes.read_text().splitlines().count("settings.json")

        self.draft(self.step("enter", focus=FIELD, still="saved"), COMMAND, enabled=False, saved=COMMAND)
        self.wait_for("one settings replacement", lambda: saves() == 1)
        for key, focus in (("shift+tab", PREVIOUS), ("tab", FIELD), ("tab", NEXT), ("shift+tab", FIELD)):
            self.draft(self.step(key, focus=focus), COMMAND, enabled=False, saved=COMMAND)
        self.pass_check("unchanged draft skips disabled Apply in both directions")

        self.paste(MULTILINE)
        self.step("ctrl+a", focus=FIELD)
        self.draft(self.step("ctrl+v", focus=FIELD, still="multiline"), MULTILINE, enabled=False, saved=COMMAND)
        for key, focus in (("shift+tab", PREVIOUS), ("tab", FIELD), ("tab", NEXT), ("shift+tab", FIELD),
                           ("enter", FIELD)):
            self.draft(self.step(key, focus=focus), MULTILINE, enabled=False, saved=COMMAND)
        self.draft(self.step("esc", focus=FIELD), COMMAND, enabled=False, saved=COMMAND)
        self.step("end", focus=FIELD)
        self.draft(self.step("text: again", focus=FIELD), COMMAND + " again", enabled=True, saved=COMMAND)
        self.draft(self.step("esc", focus=FIELD), COMMAND, enabled=False, saved=COMMAND)
        assert saves() == 1, f"expected one save through Apply, found {saves()}"
        self.pass_check("one Apply save; multiline paste is rejected unchanged; Escape restores the saved command")

        self.step("end", focus=FIELD)
        self.step("text: final", focus=FIELD)
        self.draft(self.step("enter", focus=FIELD), COMMAND + " final", enabled=False, saved=COMMAND + " final")
        assert saves() == 2, f"expected one more save through the field, found {saves()} total"
        self.pass_check("Enter in the field still saves once without inserting a newline")
        self.workspace_sync()

    def finish(self):
        for role in ("save-watch", "clipboard", "gui"):
            self.lab.stop(role)
        return super().finish()


def main():
    parser = argparse.ArgumentParser(description=__doc__, epilog="Needs inotifywait and, on X11, xsel.")
    parser.add_argument("name", help="fresh lab name")
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--revision", required=True, type=kit.api_revision)
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--clip", action="store_true")
    args = parser.parse_args()
    if args.clip and (args.backend != "x11" or not args.out):
        parser.error("--clip requires X11 and --out")
    if args.out:
        args.out = output_path(args.out)
    args.motion = "off"
    args.reduce_motion = False
    lab = SearchLab(args.name)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            parser.error("a fresh lab name is required")
        if args.out:
            args.out.mkdir(parents=True)
        probe = StartupProbe(lab, args)
        try:
            probe.run()
        except (Failed, AssertionError) as error:
            print(f"FAIL: {error}", file=sys.stderr, flush=True)
            return 1
        finally:
            cleaned = probe.finish() == 0
            if cleaned:
                shutil.rmtree(lab.dir)
        return 0 if cleaned else 1


if __name__ == "__main__":
    raise SystemExit(main())
