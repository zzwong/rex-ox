"""Clicks through rex-gui and judges each step by state, not by screenshots.

Run it through `lab.py NAME smoke --bin PATH`, which starts a lab of its own:
a server, Xvfb or headless GNOME, a session and rex-gui with `REX_GUI_BOUNDS`
set (see `crates/gui/src/bounds.rs`). That file says where each named control
is, so the steps click by element ID rather than at fixed coordinates.

A step passes when the server's session view, the display's window list, or the
controls the window reports say what it expected. On failure the runner tries
to save the screen, so `--keep DIR` can collect what a failure looked like.
"""

import json
import shutil
import subprocess
import sys
import time
from contextlib import ExitStack
from dataclasses import dataclass
from pathlib import Path

sys.dont_write_bytecode = True

from core import WORKSPACE_TITLE, WORKSPACE_TITLES_WITH_LEGACY, is_workspace_title, matches_host_title

# How long a step waits for the state it expects: every click travels through
# the app, the server and back before the next reading.
TIMEOUT = 10.0
# A tab's close button arms on the first click and closes on the second,
# within this window (chrome::ARMED_CLOSE).
ARMED_CLOSE = 2.5
# A press on a tab's close button that has been out under the pointer for
# less than chrome::CLOSE_READY (150 ms) goes to the tab. Rest well past it.
CLOSE_REST = 0.4


class Failed(Exception):
    """A step saw something other than what it expected."""


@dataclass(frozen=True)
class Rect:
    x: int
    y: int
    w: int
    h: int

    @property
    def center(self) -> tuple[int, int]:
        return self.x + self.w // 2, self.y + self.h // 2


def parse_line(line: str, window: int | None = None):
    """One bounds line as ("rect", id, Rect) or ("gone", id, None)."""
    line = line.strip()
    if not line:
        return None
    try:
        entry = json.loads(line)
    except json.JSONDecodeError:
        # The window may be part way through writing this line.
        return None
    if not isinstance(entry, dict) or not isinstance(entry.get("id"), str):
        return None
    if window is not None and entry.get("window") != window:
        return None
    if entry.get("gone"):
        return "gone", entry["id"], None
    try:
        return "rect", entry["id"], Rect(*(int(entry[key]) for key in ("x", "y", "w", "h")))
    except (KeyError, TypeError, ValueError):
        return None


class BoundsFile:
    """The controls the window reports: one JSON line each time they change.

    The last line for an ID wins, and `{"id": …, "gone": true}` means the
    control stopped being drawn.
    """

    def __init__(self, path, *, window: int | None = None):
        self.path = Path(path)
        self.window = window
        self.latest: dict[str, Rect] = {}

    def read(self) -> dict[str, Rect]:
        try:
            text = self.path.read_text()
        except FileNotFoundError:
            return dict(self.latest)
        for line in text.splitlines():
            parsed = parse_line(line, self.window)
            if parsed is None:
                continue
            kind, name, rect = parsed
            if kind == "gone":
                self.latest.pop(name, None)
            else:
                self.latest[name] = rect
        return dict(self.latest)

    def wait(self, what: str, found, timeout: float = TIMEOUT):
        """Returns what `found(state)` says the file holds, or raises Failed."""
        deadline = time.monotonic() + timeout
        while True:
            state = self.read()
            answer = found(state)
            if answer:
                return answer
            if time.monotonic() >= deadline:
                names = sorted(state)
                seen = ", ".join(names[:12]) + (", …" if len(names) > 12 else "") if names else "none"
                raise Failed(f"no {what} within {timeout:g} s; the window reports {seen}")
            time.sleep(0.05)

    def wait_for(self, name: str, timeout: float = TIMEOUT) -> Rect:
        return self.wait(f"control {name!r}", lambda state: state.get(name), timeout)

    def wait_gone(self, name: str, timeout: float = TIMEOUT):
        self.wait(f"control {name!r} to go", lambda state: name not in state, timeout)

    def find(self, name: str = None, *, suffix: str = None, prefix: str = None, timeout: float = TIMEOUT):
        """The one control named, ending, or starting as given: its ID and rect."""

        def found(state):
            if name is not None:
                return (name, state[name]) if name in state else None
            keys = [k for k in state if (suffix is None or k.endswith(suffix)) and (prefix is None or k.startswith(prefix))]
            if len(keys) > 1:
                raise Failed(f"expected one control like that, found {len(keys)}: {', '.join(sorted(keys))}")
            return (keys[0], state[keys[0]]) if keys else None

        return self.wait("matching control", found, timeout)


@dataclass
class Step:
    name: str
    expect: str
    run: object


class Runner:
    """Runs steps in order, printing one PASS or FAIL line for each."""

    def __init__(self, steps, on_failure=None, out=sys.stdout):
        self.steps = steps
        self.on_failure = on_failure
        self.out = out

    def run(self) -> int:
        failed = 0
        for step in self.steps:
            try:
                seen = step.run()
            except (Failed, SystemExit) as why:
                # Lab backends use strings in SystemExit for CLI diagnostics.
                if isinstance(why, SystemExit) and not isinstance(why.code, str):
                    raise
                failed += 1
                self.report(step, f"FAIL  {step.name}: {why}")
            except Exception as error:  # a bug in a step is not a reason to skip the rest
                failed += 1
                self.report(step, f"FAIL  {step.name}: {type(error).__name__}: {error}")
            else:
                print(f"PASS  {step.name}: {seen}", file=self.out)
                continue
            if self.on_failure:
                try:
                    self.on_failure(step)
                except (Exception, SystemExit) as error:
                    print(f"      screenshot failed for {step.name}: {type(error).__name__}: {error}", file=self.out)
        return failed

    def report(self, step: Step, line: str):
        print(line, file=self.out)
        print(f"      expected {step.expect}", file=self.out)


def short(control_id: str) -> str:
    """The end of an ID, enough to say which tab, session or pane a line is about."""
    return control_id.rsplit(":", 1)[-1][:8]


def tailscale_fixture(lab_dir: Path) -> Path:
    """Shadow any real Tailscale CLI for Add Remote Host discovery."""
    directory = lab_dir / "smoke-bin"
    directory.mkdir(exist_ok=True)
    fake = directory / "tailscale"
    fake.write_text("""#!/bin/sh
[ "$#" -eq 2 ] && [ "$1" = status ] && [ "$2" = --json ] || exit 1
printf '%s\\n' '{"BackendState":"Running","Peer":{}}'
""")
    fake.chmod(0o755)
    # A successful chmod does not mean the lab filesystem allows execution.
    try:
        subprocess.run([fake, "status", "--json"], check=True, capture_output=True, timeout=5)
    except (OSError, subprocess.SubprocessError) as why:
        raise Failed(f"cannot run the smoke Tailscale fixture at {fake}: {why}; use an executable TMPDIR") from why
    return directory


class Smoke:
    """The lab, the app and the readings a step takes."""

    SESSION = "smoke"

    def __init__(self, lab, binary: str, rex: str, *, backend: str = "x11", api_revision: int | None = None,
                 legacy_title: bool = False):
        self.lab = lab
        self.binary = binary
        self.rex = rex
        self.backend = backend
        self.api_revision = api_revision
        self.legacy_title = legacy_title
        self.display_connection = ExitStack()
        self.bounds = BoundsFile(lab.dir / "bounds.jsonl")

    # The lab, from nothing to a window showing one session.

    def start(self, settings: dict, *, relay: bool = False, restore: bool = False,
              x11_display: str | None = None):
        from lab import _server_start, backend, relay_start, x11_start

        _server_start(self.lab, self.rex, restore=restore)
        self.cli(["new", self.SESSION, "-c", str(self.lab.home)])
        if self.backend == "gnome":
            from gnome import Gnome

            Gnome(self.lab).start("1400x900")
        else:
            x11_start(self.lab, x11_display, "1280x800")
        self.display = self.display_connection.enter_context(backend(self.lab))
        if self.backend == "x11":
            self.display_connection.callback(self.display.release_held)
        self.gui_path = tailscale_fixture(self.lab.dir)
        if relay:
            relay_start(self.lab, audit_resume=True)
        self.open_gui(settings, relay=relay)
        # The first frame reports the window's controls; nothing can be
        # clicked before it.
        self.bounds.wait_for("toolbar-new-tab")
        self.wait_for("rex-gui to attach to the session", lambda: self.attached_session() == self.session_id())

    def open_gui(self, settings: dict, *, relay: bool = False, terminal_trace: Path | None = None,
                 relay_as_local: bool = False, x11_session_bus: bool = False):
        """Starts rex-gui with `settings`, and finds its window on the screen."""
        from lab import gui_start

        gui_start(
            self.lab,
            self.binary,
            self.SESSION,
            relay,
            json.dumps(settings),
            False,
            "off",
            bounds=self.bounds.path,
            api_revision=self.api_revision,
            gui_path=self.gui_path,
            terminal_trace=terminal_trace,
            relay_as_local=relay_as_local,
            x11_session_bus=x11_session_bus,
            legacy_title=self.legacy_title,
        )
        window = self.rex_window()
        if self.backend == "gnome":
            self.display.activate(window)
            x, y, w, h = self.display.window_buffer_rect(window)
            self.place = (x, y)
            # Get the virtual pointer into the terminal stage before aiming at
            # a control: its first diagonal move can drop one axis.
            park = f"move:{x + 3 * w // 4},{y + h // 2}"
            self.display.run([park, park])
        else:
            self.place = self.display.window_place(window)

    def restart(self, settings: dict):
        """Starts the window again with another layout, on the same server."""
        if self.backend == "x11":
            self.display.release_held()
        self.lab.stop("gui")
        self.bounds = BoundsFile(self.bounds.path)
        if self.backend == "gnome" and settings.get("toolbar_layout") == "left":
            # Leave room for New Tab alongside the client-side window controls.
            settings = {**settings, "sidebar_width": 320}
        self.open_gui(settings)
        self.bounds.wait_for("toggle-sidebar")
        self.bounds.wait_for("sidebar-new-session")

    def finish(self) -> int:
        from lab import _down

        try:
            self.display_connection.close()
        finally:
            status = _down(self.lab) if self.lab.dir.is_dir() else 0
        return status

    # The server's state, through the lab's own CLI.

    def argv(self, args: list) -> list:
        return [self.rex, "-S", f"unix://{self.lab.sock}", "--autostart=false", *args]

    def cli(self, args: list) -> str:
        out = subprocess.run(self.argv(args), env=self.lab.env(), capture_output=True, text=True, timeout=30)
        if out.returncode != 0:
            raise Failed(f"rex {' '.join(args)} failed: {out.stderr.strip() or out.stdout.strip()}")
        return out.stdout

    def json(self, args: list):
        try:
            return json.loads(self.cli([*args, "--json"]))
        except json.JSONDecodeError as error:
            raise Failed(f"rex {' '.join(args)} printed no JSON: {error}") from error

    def inspect(self) -> dict:
        return self.json(["session", "inspect", self.SESSION])

    def tab_ids(self) -> list:
        return [w["window_id"] for w in self.inspect()["windows"]]

    def active_tab(self) -> str:
        view = self.inspect()
        active = view.get("active_window_id")
        if active:
            return active
        windows = view.get("windows") or []
        if not windows:
            raise Failed("the session has no tabs")
        return windows[0]["window_id"]

    def pane_ids(self, tab: str = None) -> list:
        view = self.inspect()
        tab = tab or self.active_tab()
        for window in view["windows"]:
            if window["window_id"] == tab:
                return [b["block_id"] for layer in window.get("layers", []) for b in layer.get("blocks", [])]
        return []

    def focused_block(self) -> str:
        view = self.inspect()
        active = self.active_tab()
        for window in view["windows"]:
            if window["window_id"] == active:
                return window["focused_block_id"]
        raise Failed("the session has no active tab")

    def sessions(self) -> list:
        return self.json(["session", "list"])["sessions"]

    def session_id(self) -> str:
        for session in self.sessions():
            if session["label"] == self.SESSION:
                return session["session_id"]
        raise Failed(f"session {self.SESSION!r} is gone")

    def clients(self) -> list:
        return self.json(["client", "list"])["clients"]

    def attached_session(self) -> str:
        for client in self.clients():
            if client["info"]["name"] == "rex-gui" and client.get("session_ids"):
                return client["session_ids"][0]
        return None

    def windows(self) -> list:
        return [name for _, name in self.display.windows() if name]

    # Waiting for a state, and saying what was seen instead.

    def wait_for(self, what: str, read, timeout: float = TIMEOUT):
        deadline = time.monotonic() + timeout
        while True:
            answer = read()
            if answer:
                return answer
            if time.monotonic() >= deadline:
                raise Failed(f"no {what} within {timeout:g} s")
            time.sleep(0.05)

    def wait_tabs(self, count: int) -> list:
        return self.wait_for(f"{count} tabs", lambda: self.tab_ids() if len(self.tab_ids()) == count else None)

    def wait_panes(self, count: int) -> list:
        return self.wait_for(f"{count} panes", lambda: self.pane_ids() if len(self.pane_ids()) == count else None)

    def wait_active(self, tab: str) -> str:
        return self.wait_for(f"tab {short(tab)} in front", lambda: self.active_tab() == tab)

    def wait_sessions(self, count: int) -> list:
        return self.wait_for(f"{count} sessions", lambda: self.sessions() if len(self.sessions()) == count else None)

    def wait_windows(self, titles: list) -> list:
        expected = sorted(titles)

        def read():
            names = self.windows()
            actual = sorted(WORKSPACE_TITLE if is_workspace_title(name) else name for name in names)
            return names if actual == expected else None

        return self.wait_for(f"{len(titles)} windows ({', '.join(titles)})", read)

    def wait_attached(self, session: str) -> str:
        return self.wait_for("rex-gui back on the smoke session", lambda: self.attached_session() == session)

    # Pointing and clicking.

    def rex_window(self) -> int:
        titles = WORKSPACE_TITLES_WITH_LEGACY if self.legacy_title else (WORKSPACE_TITLE,)
        for wid, name in self.display.windows():
            if any(matches_host_title(name, title) for title in titles):
                return wid
        raise Failed(f"no workspace window among {self.windows()}")

    def focus_main_window(self):
        self.display.activate(self.rex_window())

    def at(self, rect: Rect) -> tuple[int, int]:
        x, y = rect.center
        return self.place[0] + x, self.place[1] + y

    def click_rect(self, rect: Rect):
        self.hover(rect)
        # Give the move a frame of its own before hit-testing. GNOME's move
        # already does this; keep its button down across a redraw too.
        if self.backend == "gnome":
            self.display.held_click(1, 0.16)
        else:
            time.sleep(0.15)
            self.display.run(["click"])

    def hover(self, rect: Rect):
        x, y = self.at(rect)
        self.display.run([f"move:{x},{y}"])

    def click(self, name: str = None, *, suffix: str = None) -> str:
        control_id, rect = self.bounds.find(name, suffix=suffix)
        self.click_rect(rect)
        return control_id

    def click_close(self, suffix: str) -> str:
        """Clicks a close button twice: the first click arms it, the second closes.

        The pointer rests on the button before the first click, which the app
        would otherwise take as a press on the tab. A toolbar tab's close
        button takes a new name while armed; a sidebar row's keeps its name
        and widens, so it is found again by its size.
        """
        control_id, rect = self.bounds.find(suffix=suffix)
        self.hover(rect)
        time.sleep(CLOSE_REST)
        self.click_rect(rect)
        before = rect
        armed = control_id.replace("close:", "close-confirm:", 1)

        def showing_armed(state):
            if armed in state:
                return state[armed]
            now = state.get(control_id)
            return now if now is not None and now != before else None

        # Well inside the arming window, which the second click must beat.
        self.click_rect(self.bounds.wait(f"{control_id!r} to arm", showing_armed, ARMED_CLOSE / 2))
        return control_id

    def keys(self, *tokens):
        self.display.run(list(tokens))

    def focus_pane(self):
        """Clicks the tab the window shows, which gives its pane the keys.

        A sidebar field that still holds the keyboard swallows the window's
        shortcuts, so a key step starts from the terminal.
        """
        tab = self.active_tab()
        at = self.bounds.read()
        for suffix in ("w:" + tab, "pill:" + tab):
            if any(key == suffix or key.endswith(":" + suffix) for key in at):
                self.click(suffix=suffix)
                return
        raise Failed("no tab control to give the keys back to the pane")

    # Putting the state back to what a step starts from.

    def close_extra_tabs(self):
        keep = self.active_tab()
        for tab in self.tab_ids():
            if tab != keep:
                self.cli(["window", "close", "-s", self.SESSION, tab])
        self.wait_tabs(1)

    def close_extra_panes(self):
        keep = self.focused_block()
        for block in self.pane_ids():
            if block != keep:
                self.cli(["block", "close", "-s", self.SESSION, block])
        self.wait_panes(1)

    def back_to_smoke_session(self):
        if self.attached_session() != self.session_id():
            self.click(suffix="s:" + self.session_id())
            self.wait_attached(self.session_id())

    # A screenshot of a failing step.

    def screenshot(self, step: Step, keep: Path) -> Path:
        from lab import shot

        taken = shot(self.lab, "smoke-" + step.name.replace(" ", "-"))
        target = keep / taken.name
        if target != taken:
            keep.mkdir(parents=True, exist_ok=True)
            shutil.move(str(taken), target)
        return target


def toolbar_steps(smoke: Smoke) -> list:
    """The toolbar's own row, in the layout that gives it one."""

    def tabs() -> list:
        return smoke.tab_ids()

    def other_tab() -> str:
        in_front = smoke.active_tab()
        return next(tab for tab in tabs() if tab != in_front)

    def toolbar_new_tab():
        before = len(tabs())
        smoke.click("toolbar-new-tab")
        smoke.wait_tabs(before + 1)
        return f"{before} -> {len(tabs())} tabs"

    def toolbar_command_key():
        smoke.click("toolbar-commands")
        smoke.bounds.wait_for("palette")
        smoke.keys("esc")
        smoke.bounds.wait_gone("palette")
        return "the palette opened, and Esc closed it"

    def toolbar_activity():
        smoke.click("toolbar-activity")
        smoke.bounds.wait_for("activity")
        smoke.click("toolbar-activity")
        smoke.bounds.wait_gone("activity")
        return "the Activity popover opened and closed"

    def toolbar_tab_chip():
        smoke.wait_tabs(2)
        other = other_tab()
        smoke.click("pill:" + other)
        smoke.wait_active(other)
        return f"clicking the chip for tab {short(other)} brought it in front"

    def toolbar_tab_close():
        other = other_tab()
        smoke.hover(smoke.bounds.wait_for("pill:" + other))
        smoke.click_close("close:" + other)
        smoke.wait_tabs(1)
        return "two clicks on the tab's close button left 1 tab"

    return [
        Step("toolbar-new-tab", "one more tab", toolbar_new_tab),
        Step("toolbar-command-key", "the palette opens and Esc closes it", toolbar_command_key),
        Step("toolbar-activity", "the Activity popover opens and closes", toolbar_activity),
        Step("toolbar-tab-chip", "the clicked tab is in front", toolbar_tab_chip),
        Step("toolbar-tab-close", "two clicks on the close button leave one tab", toolbar_tab_close),
    ]


def check_window_buttons(rows: dict) -> set:
    """Check the window's Minimize, Maximize and Close against the row each sits in.

    The Left layout puts the sidebar's top row on the left. A button over the
    sidebar shares that row with **Toggle Sidebar**. A button over the stage
    shares the pane header row with **Close Pane**, which is the case for the
    desktop's default layout (Close on the right). Returns the buttons shown.
    """
    buttons = {button for button in ("min", "max", "close") if button in rows}
    toggle = rows["toggle-sidebar"]
    sidebar = rows.get("sidebar-new-session")
    headers = [rect for name, rect in rows.items() if name.startswith("pane-close:")]
    for button in sorted(buttons):
        centre = rows[button].center
        over_sidebar = sidebar is not None and centre[0] < sidebar.x + sidebar.w
        if over_sidebar:
            row, name = toggle, "Toggle Sidebar"
        elif headers:
            row, name = min(headers, key=lambda rect: rect.y), "Close Pane"
        else:
            raise Failed(f"{button} is over the stage but no pane header reports Close Pane")
        if abs(centre[1] - row.center[1]) > 1:
            raise Failed(f"{button} centre y={centre[1]}, {name} centre y={row.center[1]}")
    return buttons


def app_steps(smoke: Smoke) -> list:
    """The sidebar's controls, a pane's header, the palette, keys and windows."""

    def tabs() -> list:
        return smoke.tab_ids()

    def panes() -> list:
        return smoke.pane_ids()

    def other_tab() -> str:
        in_front = smoke.active_tab()
        return next(tab for tab in tabs() if tab != in_front)

    # The sidebar, whose controls the sidebar layouts put in its top row.

    def sidebar_toggle():
        def aligned_buttons():
            return check_window_buttons(smoke.bounds.read())

        buttons = aligned_buttons()
        smoke.click("toggle-sidebar")
        smoke.bounds.wait_gone("sidebar-new-session")
        smoke.bounds.wait_gone("show-tab-filter")
        smoke.bounds.wait_for("toggle-sidebar")
        if aligned_buttons() != buttons:
            raise Failed("window button membership changed when the sidebar collapsed")
        smoke.click("toggle-sidebar")
        smoke.bounds.wait_for("sidebar-new-session")
        smoke.bounds.wait_for("show-tab-filter")
        return "the toggle put the sidebar away, and the toggle in the title row brought it back"

    def sidebar_top_row_new_tab():
        before = len(tabs())
        smoke.click("toolbar-new-tab")
        smoke.wait_tabs(before + 1)
        return f"the sidebar's + made {before} -> {len(tabs())} tabs"

    def sidebar_tab_row():
        smoke.wait_tabs(2)
        other = other_tab()
        smoke.click(suffix="w:" + other)
        smoke.wait_active(other)
        return f"clicking the row for tab {short(other)} brought it in front"

    def sidebar_tab_row_close():
        other = other_tab()
        session = smoke.session_id()
        smoke.hover(smoke.bounds.find(suffix="w:" + other)[1])
        smoke.click_close(f"close:{session}:{other}")
        smoke.wait_tabs(1)
        return "two clicks on the row's close button left 1 tab"

    def sidebar_session_plus():
        session = smoke.session_id()
        smoke.hover(smoke.bounds.find(suffix="s:" + session)[1])
        before = len(tabs())
        _, rect = smoke.bounds.wait(
            "the session's + button",
            lambda state: next(
                ((k, state[k]) for k in state if k.startswith("new-tab:") and k.endswith(":" + session)),
                None,
            ),
        )
        smoke.click_rect(rect)
        smoke.wait_tabs(before + 1)
        return f"the session's + made {before} -> {len(tabs())} tabs"

    def sidebar_session_label():
        session = smoke.session_id()
        row = smoke.bounds.find(suffix="s:" + session)[1]
        rows = ["w:" + tab for tab in tabs()]

        def shown(state, name):
            return name in state or any(key.endswith(":" + name) for key in state)

        smoke.click_rect(row)
        smoke.bounds.wait("the session's tab rows to fold away", lambda state: not any(shown(state, r) for r in rows))
        smoke.click_rect(row)
        smoke.bounds.wait("the session's tab rows to come back", lambda state: all(shown(state, r) for r in rows))
        return "clicking the label folded the session's rows away, and clicking again brought them back"

    def sidebar_filter_button():
        smoke.click("show-tab-filter")
        smoke.bounds.wait_for("context-menu")
        smoke.bounds.wait_for("sidebar-filter-box")
        smoke.keys("esc")
        smoke.bounds.wait_gone("context-menu")
        smoke.keys("esc")
        smoke.bounds.wait_gone("sidebar-filter-box")
        return "the filter button opened the host filter menu in place of the field, and Esc put both away"

    def sidebar_new_session():
        before = len(smoke.sessions())
        smoke.click("sidebar-new-session")
        smoke.wait_sessions(before + 1)
        made = len(smoke.sessions())
        for session in smoke.sessions():
            if session["label"] != smoke.SESSION:
                smoke.cli(["session", "kill", session["label"]])
        smoke.wait_sessions(before)
        smoke.back_to_smoke_session()
        return f"New Session made {before} -> {made} sessions"

    def sidebar_add_host():
        smoke.click("sidebar-add-host")
        smoke.bounds.wait_for("palette")
        smoke.keys("esc")
        smoke.bounds.wait_gone("palette")
        return "Add Remote Host opened the palette's Add Host step, and Esc closed it"

    # A pane's header buttons.

    def pane_split_right():
        before = len(panes())
        block = smoke.focused_block()
        smoke.click(suffix="pane-split-right:" + block)
        smoke.wait_panes(before + 1)
        return f"Split Right made {before} -> {len(panes())} panes"

    def pane_split_down():
        before = len(panes())
        block = smoke.focused_block()
        smoke.click(suffix="pane-split-down:" + block)
        smoke.wait_panes(before + 1)
        return f"Split Down made {before} -> {len(panes())} panes"

    def pane_zoom():
        block = smoke.focused_block()
        smoke.click(suffix="pane-zoom:" + block)
        smoke.bounds.wait_for("pane-zoomed:" + block)
        smoke.click(suffix="pane-zoom:" + block)
        smoke.bounds.wait_gone("pane-zoomed:" + block)
        return f"Zoom made pane {short(block)} fill its tab, and took it back"

    def pane_close():
        before = len(panes())
        block = smoke.focused_block()
        smoke.click(suffix="pane-close:" + block)
        smoke.wait_panes(before - 1)
        made = len(panes())
        smoke.close_extra_panes()
        return f"Close made {before} -> {made} panes"

    # The command palette.

    def palette_open():
        smoke.focus_pane()
        smoke.keys("ctrl+shift+p")
        smoke.bounds.wait_for("palette")
        smoke.keys("esc")
        smoke.bounds.wait_gone("palette")
        return "Ctrl+Shift+P opened the palette, and Esc closed it"

    def palette_run_row():
        smoke.focus_pane()
        smoke.keys("ctrl+shift+p")
        smoke.bounds.wait_for("palette-row-0")
        before = len(tabs())
        smoke.keys("text:new tab")
        smoke.bounds.wait_for("palette-row-0")
        smoke.click("palette-row-0")
        smoke.wait_tabs(before + 1)
        made = len(tabs())
        smoke.close_extra_tabs()
        return f"clicking the first row for \"new tab\" made {before} -> {made} tabs"

    def palette_esc():
        smoke.focus_pane()
        smoke.keys("ctrl+shift+p")
        smoke.bounds.wait_for("palette")
        smoke.keys("esc")
        smoke.bounds.wait_gone("palette")
        return "Esc closed the palette"

    # The keyboard, for the same things the controls do.

    def keys_new_tab():
        smoke.focus_pane()
        before = len(tabs())
        smoke.keys("ctrl+shift+t")
        smoke.wait_tabs(before + 1)
        made = len(tabs())
        smoke.close_extra_tabs()
        return f"Ctrl+Shift+T made {before} -> {made} tabs"

    def keys_split():
        smoke.focus_pane()
        before = len(panes())
        smoke.keys("ctrl+shift+d")
        smoke.wait_panes(before + 1)
        return f"Ctrl+Shift+D made {before} -> {len(panes())} panes"

    def keys_go_to_tab():
        smoke.focus_pane()
        smoke.cli(["window", "new", "-s", smoke.SESSION])
        smoke.wait_tabs(2)
        first, second = tabs()
        smoke.cli(["window", "focus", "-s", smoke.SESSION, second])
        smoke.wait_active(second)
        smoke.keys("ctrl+shift+1")
        smoke.wait_active(first)
        smoke.close_extra_tabs()
        return f"Ctrl+Shift+1 brought tab {short(first)} in front"

    def keys_close_pane():
        smoke.focus_pane()
        before = len(panes())
        smoke.keys("ctrl+shift+w")
        smoke.wait_panes(before - 1)
        return f"Ctrl+Shift+W made {before} -> {len(panes())} panes"

    def keys_undo_close():
        smoke.focus_pane()
        before = len(panes())
        smoke.keys("ctrl+alt+shift+t")
        smoke.wait_panes(before + 1)
        made = len(panes())
        smoke.close_extra_panes()
        return f"Undo Close brought the pane back: {before} -> {made} panes"

    # Settings and About open windows of their own.

    def settings_window():
        smoke.focus_pane()
        smoke.keys("ctrl+shift+comma")
        smoke.wait_windows([WORKSPACE_TITLE, "Settings"])
        return "Ctrl+Shift+, opened a Settings window beside the main one"

    def settings_host_sheet_bounds():
        settings = next(wid for wid, title in smoke.display.windows() if title == "Settings")
        smoke.display.activate(settings)
        place = smoke.place
        controls = {"host-test", "host-save"}
        try:
            smoke.place = (tuple(smoke.display.window_buffer_rect(settings)[:2]) if smoke.backend == "gnome"
                           else smoke.display.window_place(settings))
            smoke.click("settings-nav-remote-hosts")
            smoke.click("rh-add")
            smoke.bounds.wait("both host sheet controls", controls.issubset)

            smoke.place = place
            smoke.focus_main_window()
            palette_open()
            smoke.bounds.wait("both host sheet controls after a workspace redraw", controls.issubset)

            smoke.display.activate(settings)
            smoke.keys("esc")
            smoke.bounds.wait("only the sheet controls to go",
                              lambda state: "settings-nav-remote-hosts" in state and controls.isdisjoint(state))
            smoke.wait_windows([WORKSPACE_TITLE, "Settings"])
        finally:
            smoke.place = place
        return "the dismissed host sheet retracted its bounds while Settings remained visible"

    def settings_close_bounds():
        settings = next(wid for wid, title in smoke.display.windows() if title == "Settings")
        smoke.display.activate(settings)
        place = smoke.place
        controls = {"host-test", "host-save", "settings-nav-remote-hosts"}
        try:
            smoke.place = (tuple(smoke.display.window_buffer_rect(settings)[:2]) if smoke.backend == "gnome"
                           else smoke.display.window_place(settings))
            smoke.click("rh-add")
            smoke.bounds.wait("Settings and host sheet controls", controls.issubset)
            if smoke.backend == "x11":
                smoke.display.request_window_close(settings)
            else:
                smoke.keys("alt+F4")
            smoke.wait_windows([WORKSPACE_TITLE])
            smoke.bounds.wait("closed Settings controls to go", controls.isdisjoint)
            smoke.focus_main_window()
            smoke.bounds.wait_for("toggle-sidebar")
        finally:
            smoke.place = place
        return "closing Settings retracted its host sheet and navigation bounds"

    def about_window():
        title = "About Rex Ox"
        without_about = [WORKSPACE_TITLE, "Settings"]
        with_about = [*without_about, title]

        def window_id(name):
            return next(wid for wid, present in smoke.display.windows() if present == name)

        def open_from_palette():
            smoke.focus_main_window()
            smoke.focus_pane()
            smoke.keys("ctrl+shift+p")
            smoke.bounds.wait_for("palette")
            smoke.keys(f"text:{title}", "sleep:0.25")
            smoke.bounds.wait_for("palette-row-0")
            smoke.click("palette-row-0")
            smoke.bounds.wait_gone("palette")
            smoke.wait_windows(with_about)
            return window_id(title)

        def open_from_settings():
            smoke.display.activate(window_id("Settings"))
            # Search lands on the button in General > App Version > Updates.
            smoke.keys("ctrl+f", "text:Updates", "sleep:0.25", "enter", "sleep:0.25", "enter", "sleep:0.25")
            smoke.wait_windows(with_about)
            return window_id(title)

        smoke.wait_windows(without_about)
        smoke.display.activate(open_from_settings())
        smoke.keys("esc")
        smoke.wait_windows(without_about)
        about = open_from_palette()
        if open_from_settings() != about:
            raise Failed(f"Settings replaced the {title} window opened from the palette")
        return f"{title} opened from Settings and the palette, and Settings reused it"

    def palette_new_session():
        smoke.focus_main_window()
        smoke.focus_pane()
        name = "palette-named-session"
        before = {session["session_id"] for session in smoke.sessions()}
        smoke.keys("ctrl+shift+p")
        smoke.bounds.wait_for("palette-row-0")
        smoke.keys("enter")
        smoke.bounds.wait_gone("palette-row-0")
        smoke.keys(f"text:{name}", "ctrl+shift+n")
        sessions = smoke.wait_sessions(len(before) + 1)
        added = [session for session in sessions if session["session_id"] not in before]
        if len(added) != 1 or added[0]["label"] != name:
            raise Failed(f"expected one new session named {name!r}")
        created = added[0]["session_id"]
        smoke.wait_for(
            "rex-gui to show the named session",
            lambda: any(c["info"]["name"] == "rex-gui" and created in c.get("session_ids", []) for c in smoke.clients()),
        )
        smoke.bounds.wait_gone("palette")
        for session in smoke.sessions():
            if session["label"] != smoke.SESSION:
                smoke.cli(["session", "kill", session["label"]])
        smoke.wait_sessions(len(before))
        smoke.back_to_smoke_session()
        return f"Ctrl+Shift+N created and showed {name!r} from the Session step"

    return [
        Step("sidebar-toggle", "the sidebar goes and comes back", sidebar_toggle),
        Step("sidebar-top-row-new-tab", "the sidebar's + opens a tab", sidebar_top_row_new_tab),
        Step("sidebar-tab-row", "the clicked row is in front", sidebar_tab_row),
        Step("sidebar-tab-row-close", "two clicks on the row's close leave one tab", sidebar_tab_row_close),
        Step("sidebar-session-plus", "the session's + opens a tab", sidebar_session_plus),
        Step("sidebar-session-label", "the label folds the session's rows and opens them", sidebar_session_label),
        Step("sidebar-filter", "the filter field shows and goes", sidebar_filter_button),
        Step("sidebar-new-session", "one more session", sidebar_new_session),
        Step("sidebar-add-host", "the Add Host palette opens", sidebar_add_host),
        Step("pane-split-right", "one more pane", pane_split_right),
        Step("pane-split-down", "one more pane", pane_split_down),
        Step("pane-zoom", "the pane fills its tab and comes back", pane_zoom),
        Step("pane-close", "one fewer pane", pane_close),
        Step("palette-open", "Ctrl+Shift+P opens the palette", palette_open),
        Step("palette-run-row", "the first row runs", palette_run_row),
        Step("palette-esc", "Esc closes the palette", palette_esc),
        Step("keys-new-tab", "Ctrl+Shift+T opens a tab", keys_new_tab),
        Step("keys-split", "Ctrl+Shift+D splits the pane", keys_split),
        Step("keys-go-to-tab", "Ctrl+Shift+1 shows the first tab", keys_go_to_tab),
        Step("keys-close-pane", "Ctrl+Shift+W closes the pane", keys_close_pane),
        Step("keys-undo-close", "Undo Close brings the pane back", keys_undo_close),
        Step("settings-window", "a Settings window appears", settings_window),
        Step("settings-host-sheet-bounds", "dismissed host sheet bounds disappear", settings_host_sheet_bounds),
        Step("settings-close-bounds", "closing Settings retracts its bounds", settings_close_bounds),
        Step("settings-window-again", "Settings can reopen", settings_window),
        Step("about-window", "the palette and Settings open one About Rex Ox window", about_window),
        Step("palette-new-session", "the Session step creates the typed name with Ctrl+Shift+N", palette_new_session),
    ]


def run(lab, binary: str, rex: str, keep=None, *, backend: str = "x11", api_revision: int | None = None) -> int:
    """Starts a lab, runs both layouts' steps, takes the lab down, and reports."""
    with lab.try_lock_name() as locked:
        if not locked:
            print(f"lab {lab.name} is reserved; choose a fresh lab name for smoke", file=sys.stderr)
            return 1
        try:
            lab.dir.mkdir(mode=0o700)
        except FileExistsError:
            print(f"{lab.dir} already exists; choose a fresh lab name for smoke", file=sys.stderr)
            return 1
        smoke = Smoke(lab, binary, rex, backend=backend, api_revision=api_revision)
        return _run_reserved(smoke, Path(keep) if keep else lab.dir)


def _run_reserved(smoke: Smoke, keep: Path) -> int:
    lab = smoke.lab
    on_failure = lambda step: print("      screen: " + str(smoke.screenshot(step, keep)))
    started = time.monotonic()
    failed = 0
    total = 0
    start_failed = False
    try:
        smoke.start({"toolbar_layout": "above"})
        first = toolbar_steps(smoke)
        total += len(first)
        failed += Runner(first, on_failure=on_failure).run()
        smoke.restart({"toolbar_layout": "left"})
        rest = app_steps(smoke)
        total += len(rest)
        failed += Runner(rest, on_failure=on_failure).run()
    except Failed as why:
        start_failed = True
        print(f"FAIL  start: {why}")
    finally:
        cleanup_failed = smoke.finish()
    seconds = time.monotonic() - started
    ok = not (start_failed or failed or cleanup_failed)
    print(f"smoke {'passed' if ok else 'FAILED'}: {total - failed} of {total} steps in {seconds:.1f} s")
    if not ok:
        print(f"the lab is left at {lab.dir} for inspection")
        return 1
    # Nothing is left to look at once every step passed.
    shutil.rmtree(lab.dir, ignore_errors=True)
    return 0
