#!/usr/bin/env -S python3 -I -B
"""Check keyboard navigation in Settings with a private AT-SPI registry."""

import argparse
import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atspi_probe import walk
from atspi_settings_search import SearchLab, SearchProbe, output_path
from lab import api_revision
from recording import record
from smoke import Failed


class PageProbe(SearchProbe):
    def keys(self, *tokens):
        print("KEY", *tokens, flush=True)
        super().keys(*tokens, "sleep:0.2")

    def snapshot(self, tag):
        def states(root):
            settings = next((node for node, _ in walk(root) if node.get_name() == "Settings"
                             and node.get_role() == self.atspi.Role.FRAME), None)
            if settings is not None:
                return [(node.get_role_name(), node.get_name(),
                         sorted(state.value_nick for state in node.get_state_set().get_states()))
                        for node, _ in walk(settings)]

        rows = self.read_app("Settings tree", states)
        if self.args.out:
            (self.args.out / f"{tag}.json").write_text(json.dumps(rows, indent=2) + "\n")
            self.shot(tag)
        print(tag, "focused:", [name for _, name, flags in rows if "focused" in flags],
              "selected:", [name for _, name, flags in rows if "selected" in flags], flush=True)
        return rows

    def finish(self):
        self.lab.stop("gui")
        return super().finish()

    @staticmethod
    def states(rows, role, name):
        flags = next((flags for kind, label, flags in rows if (kind, label) == (role, name)), None)
        assert flags is not None, f"no {role} named {name!r} in Settings"
        return flags

    def page(self, tag, current, focused, *, back=False, forward=False):
        rows = self.snapshot(tag)
        self.states(rows, "heading", current)
        assert [name for role, name, flags in rows if role == "list item" and "selected" in flags] == [current]
        assert [name for _, name, flags in rows if "focused" in flags] == [focused]
        for name, enabled in [("Back", back), ("Forward", forward)]:
            flags = self.states(rows, "button", name)
            assert ("enabled" in flags) == enabled and ("focusable" in flags) == enabled, (name, flags)

    def before(self):
        self.keys("ctrl+f", "text:Cursor style", "enter")
        self.wait_named("Terminal", "SELECTED")
        self.keys("ctrl+f", "tab")
        self.snapshot("history-skipped")
        self.keys("ctrl+f", "text:font")
        self.snapshot("search-all")
        self.keys("tab", "down")
        self.snapshot("search-scope-skipped")
        self.keys("esc", "ctrl+f", "text:zxqv987")
        self.snapshot("no-results")
        self.keys("tab", "down", "enter", "esc")
        self.snapshot("no-results-escape")

    def open_settings(self):
        self.lab.make()
        self.start({"color_scheme": "dark", "tint_with_theme": False, "developer_mode": True}, relay=True,
                   x11_display=self.args.x11_display)
        print("GUI PID", self.pid, "binary", self.binary, flush=True)
        self.focus_main_window()
        self.keys("sleep:0.25", "ctrl+shift+comma")
        window = self.display.wait_for_window("Settings", self.pid)
        self.display.activate(window)
        self.place = (self.display.window_place(window) if self.backend == "x11"
                      else tuple(self.display.window_buffer_rect(window)[:2]))

    def open_font_style(self):
        self.search("Font style")
        self.wait_named("Font style", "SELECTED")
        self.keys("enter")
        self.wait_named("Font style", "FOCUSED")
        self.keys("enter")
        self.wait_named("Font style", "EXPANDED")

    def menu_to_search(self):
        self.open_font_style()
        self.snapshot("font-style-open")
        self.keys("esc")
        rows = self.snapshot("font-style-dismissed")
        assert "expanded" not in self.states(rows, "combo box", "Font style")
        self.states(rows, "heading", "Terminal")
        self.keys("enter")
        self.wait_named("Font style", "EXPANDED")
        self.search("font")
        self.wait_named("All Settings", "SELECTED")
        self.keys("tab")
        self.wait_named("All Settings", "FOCUSED")
        self.keys("down")
        focused = self.snapshot("scope-after-popup")
        self.keys("esc")
        escaped = self.snapshot("escape-after-popup")
        assert "focused" in self.states(focused, "list item", "Terminal"), "open popup blocked search scope arrows"
        self.states(escaped, "heading", "Terminal")
        assert "expanded" not in self.states(escaped, "combo box", "Font style")
        self.pass_check("Ctrl+F leaves the detail popup; scope arrows work and one Esc returns to Terminal")

    def menu_to_pages(self):
        self.open_font_style()
        for target in ("Choose", "Back", "Terminal"):
            self.keys("shift+tab")
            self.wait_named(target, "FOCUSED")
        self.keys("down")
        rows = self.snapshot("page-after-popup")
        assert "focused" in self.states(rows, "list item", "Shortcuts"), "open popup blocked page list arrows"
        assert "expanded" not in self.states(rows, "combo box", "Font style")
        self.states(rows, "heading", "Terminal")
        self.pass_check("Shift+Tab from a popup to the page list dismisses the popup without opening another page")

    def pointer_history(self):
        for button, destination in [("Back", "General"), ("Forward", "Terminal")]:
            self.search("font")
            self.wait_named("All Settings", "SELECTED")
            control = self.wait_named(button, "ENABLED")
            tag = f"pointer-{button.lower()}"
            if self.backend == "x11":
                rect = self.extents(control)
                x = self.place[0] + rect.x + rect.width // 2
                y = self.place[1] + rect.y + rect.height // 2
                move = f"move:{x},{y}"
                self.keys(move, move, "press:1")
                try:
                    pressed = self.snapshot(f"{tag}-pressed")
                finally:
                    self.keys("release:1")
                assert "focused" in self.states(pressed, "entry", "Search Settings"), f"{button} press stole editor focus"
            else:
                self.click_named(button, self.atspi.Role.PUSH_BUTTON)
            released = self.snapshot(tag)
            self.keys("text:abc")
            typed = self.snapshot(f"{tag}-typed")
            editor = self.wait_named("Search Settings", "EDITABLE")
            assert "focused" in self.states(released, "entry", "Search Settings"), f"{button} lost editor focus"
            assert self.atspi.Text.get_text(editor, 0, -1) == "fontabc", f"typing after {button} did not edit the query"
            assert not any(role == "list item" and "selected" in flags and name != "All Settings"
                           for role, name, flags in typed), f"typing after {button} did not clear the matching results"
            self.keys("esc")
            self.states(self.snapshot(f"{tag}-escape"), "heading", destination)
        self.pass_check("pointer Back and Forward keep Search Settings focused and typing still filters the results")

    def run(self):
        self.open_settings()
        self.keys("ctrl+f")
        self.wait_named("Search Settings", "FOCUSED")
        self.snapshot("search-start")
        self.keys("tab")
        rows = self.snapshot("tab-from-search")
        if self.args.baseline_evidence:
            self.before()
        assert "focused" in self.states(rows, "list item", "General"), (
            "Tab from Search Settings did not focus General in Settings pages")
        self.page("initial-page", "General", "General")
        self.pass_check("one Tab from Search Settings reaches General; both history buttons are disabled")
        self.keys("end")
        self.page("last-page-focused", "General", "Developer")
        self.keys("home", "down")
        self.wait_named("General", "FOCUSED")
        self.keys("down", "down", "down", "down")
        self.page("terminal-focused", "General", "Terminal")
        self.pass_check("Down focuses Terminal without selecting or opening it")
        self.keys("enter")
        self.page("terminal-open", "Terminal", "Terminal", back=True)
        self.keys("tab")
        self.page("terminal-back", "Terminal", "Back", back=True)
        self.keys("tab")
        self.page("terminal-detail", "Terminal", "Choose", back=True)
        self.keys("shift+tab", "shift+tab")
        self.page("terminal-return", "Terminal", "Terminal", back=True)
        self.pass_check("Enter opens Terminal; Tab and Shift+Tab traverse one list stop, Back and detail")
        self.keys("down")
        self.wait_named("Shortcuts", "FOCUSED")
        self.keys("enter")
        self.page("shortcuts-open", "Shortcuts", "Shortcuts", back=True)
        self.keys("tab")
        self.wait_named("Back", "FOCUSED")
        self.keys("enter")
        self.page("back-terminal", "Terminal", "Back", back=True, forward=True)
        self.keys("space")
        self.page("back-endpoint", "General", "Forward", forward=True)
        self.keys("enter")
        self.page("forward-terminal", "Terminal", "Forward", back=True, forward=True)
        self.keys("enter")
        self.page("forward-endpoint", "Shortcuts", "Back", back=True)
        self.pass_check("history moves between all three pages and skips disabled endpoint buttons")

        self.search("font")
        self.wait_named("All Settings", "SELECTED")
        self.keys("tab")
        all_rows = self.snapshot("search-all")
        assert "focused" in self.states(all_rows, "list item", "All Settings"), "Tab missed All Settings"
        self.keys("down")
        rows = self.snapshot("search-terminal-focused")
        assert "focused" in self.states(rows, "list item", "Terminal")
        assert "selected" in self.states(rows, "list item", "All Settings")
        assert "enabled" not in self.states(rows, "list item", "General")
        self.keys("down")
        self.wait_named("Shortcuts", "FOCUSED")
        self.keys("up")
        self.wait_named("Terminal", "FOCUSED")
        self.keys("enter")
        rows = self.snapshot("search-terminal-scope")
        assert {"focused", "selected"}.issubset(self.states(rows, "list item", "Terminal"))
        assert sum(role == "list item" for role, _, _ in rows) < sum(
            role == "list item" for role, _, _ in all_rows)
        self.states(rows, "heading", "Search")
        self.keys("space")
        rows = self.snapshot("search-widened")
        assert "focused" in self.states(rows, "list item", "Terminal")
        assert "selected" in self.states(rows, "list item", "All Settings")
        self.keys("enter")
        self.keys("esc")
        rows = self.snapshot("search-escape")
        assert "selected" in self.states(rows, "list item", "Shortcuts")
        self.states(rows, "heading", "Shortcuts")
        self.pass_check("search arrows skip empty scopes; Enter narrows without opening a result; Esc returns")

        self.search("zxqv987")
        self.wait_named("All Settings", "SELECTED")
        self.keys("tab")
        self.wait_named("All Settings", "FOCUSED")
        self.keys("down", "up", "enter")
        rows = self.snapshot("no-results")
        assert [name for role, name, flags in rows if role == "list item" and "enabled" in flags] == ["All Settings"]
        assert {"focused", "selected"}.issubset(self.states(rows, "list item", "All Settings"))
        self.states(rows, "heading", "Search")
        self.keys("esc")
        rows = self.snapshot("no-results-escape")
        assert "selected" in self.states(rows, "list item", "Shortcuts")
        self.states(rows, "heading", "Shortcuts")
        self.pass_check("All Settings remains the only eligible scope with no results; Esc does not navigate")
        self.search("Label")
        self.wait_named("Label", "SELECTED")
        self.keys("enter")
        self.wait_named("Label", "FOCUSED", "EDITABLE")
        self.snapshot("label-landing")
        self.pass_check("Enter from Search Settings still lands on the Label editor")
        if self.args.clip:
            self.keys("ctrl+f")
            print("RECORD tab, Down ×4, Enter, Tab ×2, Shift+Tab ×2", flush=True)
            clip = record(self.lab, "page-navigation.mp4", 9, 30, None, [
                "sleep:0.5", "tab", "sleep:0.45", "down", "sleep:0.35", "down", "sleep:0.35",
                "down", "sleep:0.35", "down", "sleep:0.5", "enter", "sleep:0.5", "tab", "sleep:0.4",
                "tab", "sleep:0.6", "shift+tab", "sleep:0.4", "shift+tab",
            ])
            self.page("clip-end", "Terminal", "Terminal", back=True)
            shutil.copyfile(clip, self.args.out / clip.name)
        self.menu_to_search()
        self.menu_to_pages()
        self.pointer_history()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="unused lab name")
    parser.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    parser.add_argument("--x11-display", help="use a dedicated Xvfb display number")
    parser.add_argument("--revision", required=True, type=api_revision)
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--out", type=lambda path: output_path(Path(path)))
    parser.add_argument("--baseline-evidence", action="store_true", help="capture the unfixed search and history too")
    parser.add_argument("--clip", action="store_true", help="record a short X11 keyboard traversal")
    parser.set_defaults(reduce_motion=False, motion="off")
    args = parser.parse_args()
    if args.clip and (args.backend != "x11" or args.out is None):
        parser.error("--clip requires X11 and --out")
    lab = SearchLab(args.name)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            parser.error("a fresh lab name is required")
        if args.out:
            args.out.mkdir(parents=True, exist_ok=True)
        probe = PageProbe(lab, args)
        failed = False
        try:
            probe.run()
        except (Failed, AssertionError, SystemExit) as error:
            print(f"FAIL: {error}", file=sys.stderr)
            failed = True
            if args.out:
                for name in ("gui.log", "xvfb.log", "gnome-shell.log"):
                    path = lab.dir / "logs" / name
                    if path.is_file():
                        shutil.copyfile(path, args.out / name)
        finally:
            cleaned = probe.finish() == 0
            if cleaned and lab.dir.exists():
                shutil.rmtree(lab.dir)
        return int(failed or not cleaned)


if __name__ == "__main__":
    raise SystemExit(main())
