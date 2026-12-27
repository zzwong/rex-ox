#!/usr/bin/env -S python3 -I -B
"""Check workspace accessibility on a private AT-SPI bus. See docs/lab.md."""

import argparse
import ast
from contextlib import suppress
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_probe import speech_since, start_orca
from gnome import Gnome
from lab import Lab, _server_start, api_revision, backend, display_env, gui_start, relay_start, shot, x11_start
from smoke import Failed, Smoke, tailscale_fixture

MOVE = "Move Tab to New Window"
QUERY = "Search commands, sessions, and tabs…"
ENABLED = {"enabled", "sensitive"}
DISABLED = ENABLED | {"read-only"}
DISCLOSURE = {"expandable", "expanded", "collapsed"}
TAB_MARKERS = ("lab-first-tab", "lab-second-tab")
TAB_FILTER = "Filter Tabs"
SIDEBAR_TREE = "Sessions and tabs"


def disclosure_states(opened):
    if opened is None:
        return set()
    return {"expandable", "expanded" if opened else "collapsed"}


def identity(node):
    return node.app.bus_name, node.path


def session_matches(row, expected_identity, name, states, opened, visible_tabs, expected_tabs):
    return (identity(row) == expected_identity and row.get_name() == name
            and row.get_role_name() == "tree item" and "selected" in states
            and states & DISCLOSURE == disclosure_states(opened) and visible_tabs == expected_tabs)


def expansion_details(events, row_id):
    return [detail for source, detail in events if source == row_id]


def atspi_program(name):
    path = shutil.which(name, path="/usr/libexec:/usr/lib")
    if path is None:
        raise RuntimeError(f"AT-SPI needs {name} from at-spi2-core")
    return path


def private_bus(smoke):
    lab = smoke.lab
    if smoke.backend == "x11":
        path = lab.dir / "logs/dbus-address"
        with path.open("wb") as out:
            lab.spawn("dbus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                               f"--address=unix:path={lab.run}/bus"], lab.env(), stdout=out)
        session = smoke.wait_for("private session bus", lambda: path.read_text().strip())
        with lab.edit_state() as state:
            state["dbus"] = session
    session = lab.load()["dbus"]
    if session.split(",", 1)[0] != f"unix:path={lab.run}/bus" or not lab.running("dbus"):
        raise RuntimeError("refusing a session bus outside the lab")
    env = lab.env(**(display_env(lab) | {"DBUS_SESSION_BUS_ADDRESS": session}),
                  ATSPI_DBUS_IMPLEMENTATION="dbus-daemon", GSETTINGS_BACKEND="keyfile")

    def call(address, dest, path, method, *args):
        return subprocess.check_output(["gdbus", "call", "--address", address, "--dest", dest, "--object-path", path,
                                        "--method", method, *args], env=env, text=True, timeout=5).strip()

    def owns(address, name):
        return call(address, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                    "org.freedesktop.DBus.NameHasOwner", name) == "(true,)"

    lab.spawn("accessibility", [atspi_program("at-spi-bus-launcher")], env)
    bus = "org.a11y.Bus"
    smoke.wait_for(bus, lambda: owns(session, bus))
    path = "/org/a11y/bus"
    address, = ast.literal_eval(call(session, bus, path, f"{bus}.GetAddress"))
    if not address.startswith(f"unix:path={lab.run}/") or ";" in address:
        raise RuntimeError("refusing an accessibility bus outside the lab")
    registry = "org.a11y.atspi.Registry"
    if not owns(address, registry):
        lab.spawn("registry", [atspi_program("at-spi2-registryd")], dict(env, AT_SPI_BUS_ADDRESS=address))
    smoke.wait_for(registry, lambda: owns(address, registry))
    call(session, bus, path, "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>")
    os.environ.update(DBUS_SESSION_BUS_ADDRESS=session, AT_SPI_BUS_ADDRESS=address)


def tick_count(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def probe(s, out, revision, baseline=False, speech=None, *, pane_menu=False):
    # libatspi must not initialize until both bus addresses have been checked.
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    pid = s.lab.load()["procs"]["gui"]["pid"]
    Atspi.set_timeout(2000, 2000)
    Atspi.init()
    def children(node):
        node.clear_cache()
        return filter(None, (node.get_child_at_index(i) for i in range(node.get_child_count())))

    def walk(node):
        yield node
        for child in children(node):
            yield from walk(child)

    app = s.wait_for("lab GUI PID in private registry", lambda: next(
        (n for n in children(Atspi.get_desktop(0)) if n.get_process_id() == pid), None))
    print(f"PASS private registry lists GUI PID {pid}")
    audit = s.lab.dir / "logs/relay.log"
    revisions = s.wait_for("GUI welcomes", lambda: re.findall(r"conn \d+ control down welcome r(\d+)", audit.read_text()))
    assert set(revisions) == {str(revision)}, revisions
    print(f"PASS negotiated r{revision}")
    enabled_events, expanded_events, selected_events, focused_events = [], [], [], []
    bus_name = identity(app)[0]
    announcements = []

    def changed(event):
        source = event.source
        if source is None or source.app is None:
            return
        source_id = identity(source)
        if source_id[0] != bus_name:
            return
        if event.type == "object:announcement":
            if event.any_data == "Copied version info":
                announcements.append(source_id)
        elif event.type == "object:state-changed:expanded":
            expanded_events.append((source_id, event.detail1))
        elif event.type == "object:state-changed:selected":
            selected_events.append((source_id, event.detail1))
        elif event.type == "object:state-changed:focused":
            if event.detail1:
                focused_events.append(source_id)
        elif event.detail1 == 0:
            with suppress(GLib.Error):  # A replaced row can become defunct before delivery.
                enabled_events.append(source.get_name())

    context = GLib.MainContext.default()
    listener = Atspi.EventListener.new(changed)
    subscriptions = ("object:announcement", "object:state-changed:enabled", "object:state-changed:expanded", "object:state-changed:selected")
    if pane_menu:
        subscriptions += ("object:state-changed:focused",)
    for event_type in subscriptions:
        assert listener.register(event_type), event_type

    def drain_events():
        while context.pending():
            context.iteration(False)

    def disabled_event():
        drain_events()
        return MOVE in enabled_events

    def find_now(name, role):
        with suppress(GLib.Error):  # Changing pages can replace a node during the walk.
            return next((n for n in walk(app) if n.get_role_name() == role and n.get_name() == name), None)

    def find(name, role):
        return s.wait_for(f"{role} {name!r}", lambda: find_now(name, role))

    def states(node):
        node.clear_cache()
        return {state.value_nick for state in node.get_state_set().get_states()}

    def actions(node):
        return [Atspi.Action.get_action_name(node, i) for i in range(Atspi.Action.get_n_actions(node))] \
            if "Action" in node.get_interfaces() else []

    def click(node):
        assert actions(node) == ["click"] and Atspi.Action.do_action(node, 0), node.get_name()

    def capture(name):
        if out:
            shutil.copyfile(shot(s.lab, name), out / f"{name}.png")

    passed = True

    def check(ok, label, detail):
        nonlocal passed
        print(f"{'PASS' if ok else 'FAIL'} {label}: {detail}")
        passed &= ok

    def control(name, role, blocked):
        node = find(name, role)
        current, verbs = states(node), actions(node)
        check(not (DISABLED & current) and not verbs if blocked else ENABLED <= current and verbs == ["click"],
              name, (sorted(current), verbs))
        return node

    def focus(text):
        query = find(QUERY, "entry")
        assert "focused" in states(query) and Atspi.Text.get_text(query, 0, -1) == text, text

    def filter_to(text):
        s.keys("ctrl+shift+p", f"text:{text}")
        focus(text)

    def pane_menu_navigation():
        block, = s.pane_ids()
        grid = s.bounds.wait_for(f"pane-grid:{block}")
        frame = s.wait_for("initial pane focus", lambda: next(
            (n for n in walk(app) if n.get_role_name() == "frame" and "focused" in states(n)), None))

        def expect_focus(label, name=None, *, changed=True):
            menu = find("Pane", "menu")
            rows = {n.get_name(): n for n in children(menu) if n.get_role_name() == "menu item"}
            target = menu if name is None else rows[name]

            def ready():
                drain_events()
                focused = [identity(n) for n in (menu, *rows.values()) if "focused" in states(n)]
                return (focused == [identity(target)] and "focused" not in states(frame)
                        and (not changed or identity(target) in focused_events))

            s.wait_for(f"{label} to focus {name or 'the pane menu'}", ready)
            assert not any(identity(node) in focused_events for node in rows.values() if not ENABLED <= states(node))
            focused_events.clear()
            print(f"PASS {label} focused {name or 'the pane menu'}")
            return rows

        def hover(node):
            rect = Atspi.Component.get_extents(node, Atspi.CoordType.WINDOW)
            x, y = s.place
            s.keys(f"move:{x + rect.x + rect.width // 2},{y + rect.y + rect.height // 2}")

        def closed():
            s.bounds.wait_gone("context-menu")
            s.wait_for("pane focus restored", lambda: "focused" in states(frame) and find_now("Pane", "menu") is None)

        s.hover(grid)
        s.keys("rclick")
        rows = expect_focus("Right-click")
        for name in ("Copy", "Float Pane", "Zoom Pane"):
            assert not DISABLED & states(rows[name]) and not actions(rows[name]), name
        assert ENABLED <= states(rows["Paste"]) and actions(rows["Paste"]) == ["click"]
        s.keys("down")
        expect_focus("Down", "Paste")
        capture("pane-menu-paste")
        hover(rows["Select All"])
        expect_focus("Pointer", "Select All")
        hover(rows["Copy"])
        s.keys("click")
        expect_focus("Disabled Copy", "Select All", changed=False)
        hover(rows["Split Up"])
        expect_focus("Pointer", "Split Up")
        s.keys("down")
        expect_focus("Down past disabled pane actions", "Rename Pane…")
        s.keys("up")
        expect_focus("Up past disabled pane actions", "Split Up")
        last = next(name for name in reversed(rows) if ENABLED <= states(rows[name]))
        for key, name in (("home", "Paste"), ("up", last), ("down", "Paste"), ("end", last)):
            s.keys(key)
            expect_focus(key, name)
        s.keys("esc")
        closed()
        s.keys("text:echo menu-focus", "enter")
        s.wait_for("typing in the original pane after Escape", lambda: "menu-focus" in s.cli(
            ["capture", "-s", s.SESSION, "-b", block, "--trim"]).splitlines())
        print("PASS Escape returned keyboard input to the pane")
        s.keys("ctrl+l", "Menu")
        expect_focus("Menu key", "Paste")
        s.keys("down", "down")
        expect_focus("Down past a separator", "Split Right")
        capture("pane-menu-split")
        s.keys("enter")
        closed()
        panes = s.wait_panes(2)
        new_block, = set(panes) - {block}
        s.bounds.wait_for(f"pane-grid:{new_block}")
        assert block in panes and s.pane_ids() == panes, panes
        print("PASS Enter on Split Right added one pane")

    def session_rows(tabs):
        for tab, label in zip(tabs, TAB_MARKERS, strict=True):
            s.cli(["window", "rename", "-s", s.SESSION, tab, label])
        row_id = identity(find(s.SESSION, "tree item"))
        bounds_id = "s:" + s.session_id()

        def read_row(label, opened, expected_tabs, screenshot=None):
            expected_open = None if baseline else opened
            observed = None

            def read():
                nonlocal observed
                with suppress(GLib.Error):
                    row = find_now(s.SESSION, "tree item")
                    if row is None:
                        return None
                    # The sidebar renders the tabs as tree items beside the session, not inside it.
                    siblings = children(row.get_parent())
                    visible = {n.get_name() for n in siblings if n.get_role_name() == "tree item"
                               and {"visible", "showing"} <= states(n)} & set(TAB_MARKERS)
                    current = states(row)
                    observed = identity(row), sorted(current), sorted(visible)
                    return session_matches(row, row_id, s.SESSION, current, expected_open, visible, expected_tabs)

            try:
                s.wait_for(f"{label}: {s.SESSION!r} {row_id} with {sorted(disclosure_states(expected_open))} "
                           f"and tabs {sorted(expected_tabs)}", read)
            except Failed as error:
                raise Failed(f"{error}; last read: {observed}") from error
            _, current, visible = observed
            print(f"PASS {label}: {s.SESSION!r} tree item {row_id[1]}, states={current}, visible tabs={visible}")
            if screenshot:
                capture(screenshot)

        def expect_events(details):
            expected = [] if baseline else details

            def read():
                drain_events()
                actual = expansion_details(expanded_events, row_id)
                assert actual == expected[:len(actual)], (row_id, actual, expected)
                return actual == expected

            s.wait_for(f"expanded detail {expected} on {row_id}", read)
            print(f"PASS expanded events on {row_id[1]}: {expected}")

        all_tabs = set(TAB_MARKERS)
        read_row("sidebar expanded", True, all_tabs, "session-expanded")
        leaf = find(TAB_MARKERS[0], "tree item")
        assert not states(leaf) & DISCLOSURE, states(leaf)
        print(f"PASS leaf {TAB_MARKERS[0]!r}: no disclosure states")
        def close_button(name):
            return next((n for role in ("push button", "button") if (n := find_now(name, role))), None)

        # The close button is exported for every row, including rows the pointer is not over.
        for marker in TAB_MARKERS:
            close = s.wait_for(f"close button for {marker!r}", lambda marker=marker: close_button(f"Close Tab: {marker}"))
            ancestors = []
            node = close.get_parent()
            while node is not None and len(ancestors) < 8:
                ancestors.append((node.get_role_name(), node.get_name()))
                node = node.get_parent()
            assert ("tree item", marker) in ancestors, ancestors
            print(f"PASS {marker!r} row names its close button")
        # No row has its close button drawn, so the Click below goes to an unseen button.
        s.bounds.wait("no drawn sidebar close button",
                      lambda state: not any(re.search(r"(^|:)close:[^:]+:[^:]+$", name) for name in state))
        temp = "lab-close-tab"
        s.cli(["window", "new", "-s", s.SESSION])
        temp_tab = next(tab for tab in s.wait_tabs(3) if tab not in tabs)
        s.cli(["window", "rename", "-s", s.SESSION, temp_tab, temp])
        close = s.wait_for(f"close button for {temp!r}", lambda: close_button(f"Close Tab: {temp}"))
        click(close)
        s.wait_tabs(2)
        s.wait_for("temporary tab to leave the sidebar", lambda: find_now(temp, "tree item") is None)
        s.cli(["window", "focus", "-s", s.SESSION, tabs[1]])
        s.wait_active(tabs[1])
        print(f"PASS AT-SPI Click closed the unseen close button of {temp!r}")
        drain_events()
        expanded_events.clear()
        s.click(suffix=bounds_id)
        read_row("sidebar collapsed", False, set(), "session-collapsed")
        expect_events([0])
        s.click(suffix=bounds_id)
        read_row("sidebar reopened", True, all_tabs, "session-reopened")
        expect_events([0, 1])

        s.wait_active(tabs[1])
        s.click(suffix="w:" + tabs[0])
        s.wait_active(tabs[0])
        print(f"PASS pointer selected tab row {TAB_MARKERS[0]!r}")
        s.click(suffix=bounds_id)
        read_row("sidebar refolded", False, set())

        def filter_sidebar(query):
            filter_to("focus tab filter")
            s.keys("enter")
            s.bounds.wait_gone("palette")
            s.bounds.wait_for("sidebar-filter-box")
            s.keys(f"text:{query}")

        def sidebar_query(query):
            return s.wait_for("focused sidebar query with the filter text", lambda: next(
                (n for n in walk(app) if n.get_role_name() == "entry" and "focused" in states(n)
                 and Atspi.Text.get_text(n, 0, -1) == query), None))

        if baseline:
            filter_sidebar(TAB_MARKERS[1])
            read_row("sidebar filtered while folded", True, {TAB_MARKERS[1]}, "session-filtered")
            s.keys("esc", "esc")
            read_row("sidebar filter cleared", False, set())
            filter_sidebar(TAB_MARKERS[1])
            focused = sidebar_query(TAB_MARKERS[1])
            s.keys("enter")
            s.wait_active(tabs[1])
            s.wait_for("keyboard focus left the sidebar filter", lambda: "focused" not in states(focused))
            return

        tree = []

        def read_selection(label, selected, query=None, present=TAB_MARKERS):
            observed = {}

            def read():
                nonlocal observed
                with suppress(GLib.Error):
                    observed = {n.get_name(): (identity(n), states(n)) for n in walk(app)
                                if n.get_role_name() == "tree item" and n.get_name() in TAB_MARKERS}
                    return (set(observed) == set(present)
                            and {name for name, (_, state) in observed.items() if "selected" in state} == set(selected))

            try:
                s.wait_for(f"{label}: selected tab rows {list(selected)}", read)
            except Failed as error:
                raise Failed(f"{error}; last read: {observed}") from error
            lines = [label]
            if query is not None:
                field = sidebar_query(query)
                assert field.get_name() == TAB_FILTER, field.get_name()
                lines.append(f"  {field.get_role_name()} {field.get_name()!r} {field.path} "
                             f"{sorted(states(field))} query={query!r}")
            sidebar = find(SIDEBAR_TREE, "tree")
            selected_children = [Atspi.Selection.get_selected_child(sidebar, i).get_name()
                                 for i in range(Atspi.Selection.get_n_selected_children(sidebar))]
            assert set(selected_children) & set(TAB_MARKERS) == set(selected), selected_children
            lines.append(f"  tree {sidebar.get_name()!r} {sidebar.path} selected={selected_children!r}")
            for name, ((_, path), state) in observed.items():
                assert "selectable" in state and "focused" not in state, (name, state)
                lines.append(f"    tree item {name!r} {path} {sorted(state)}")
            tree.extend(lines)
            print(f"PASS {label}: selected tab rows {list(selected)}")
            return {name: row_id for name, (row_id, _) in observed.items()}

        filter_sidebar("lab-")
        read_row("sidebar filtered while folded", True, all_tabs, "session-filtered")
        if out:
            cost("20 sidebar filter arrow presses", lambda: s.keys(*("down", "up") * 10))
        # Check the change before testing the entry name so a regression in row state is diagnosed on its own.
        drain_events()
        selected_events.clear()
        s.keys("down")
        ids = read_selection("Down highlights the second tab", TAB_MARKERS[1:], "lab-")
        assert s.active_tab() == tabs[0]

        def expect_selection_events(first_selected):
            expected = {(ids[TAB_MARKERS[0]], int(first_selected)), (ids[TAB_MARKERS[1]], int(not first_selected))}

            def selection_changed():
                drain_events()
                return set(selected_events) >= expected

            s.wait_for("selected state events for both tab rows", selection_changed)
            tree.append(f"  state-changed:selected {TAB_MARKERS[0]}={first_selected}, "
                        f"{TAB_MARKERS[1]}={not first_selected}")
            selected_events.clear()

        expect_selection_events(False)
        capture("sidebar-filter-down")
        s.keys("up")
        assert read_selection("Up highlights the first tab", TAB_MARKERS[:1], "lab-") == ids
        expect_selection_events(True)
        capture("sidebar-filter-up")
        s.keys("down", "ctrl+a", "text:no-matching-tabs")
        read_selection("No matching tabs", (), "no-matching-tabs", present=())
        s.keys("ctrl+a", "text:lab-")
        read_selection("Editing the query highlights its first result", TAB_MARKERS[:1], "lab-")
        s.keys("down", "ctrl+shift+p")
        focus("")
        read_selection("Palette takes focus and the open tab is selected again", TAB_MARKERS[:1])
        capture("sidebar-filter-focus-left")
        s.keys("esc")
        s.bounds.wait_gone("palette")
        filter_sidebar(TAB_MARKERS[1])
        read_row("sidebar shows only the matching tab", True, {TAB_MARKERS[1]})
        read_selection("Single match is selected", TAB_MARKERS[1:], TAB_MARKERS[1], present=TAB_MARKERS[1:])
        s.keys("ctrl+a", "text:lab-", "down")
        read_selection("Second result ready for Enter", TAB_MARKERS[1:], "lab-")
        focused = sidebar_query("lab-")
        s.keys("enter")
        s.wait_active(tabs[1])
        s.wait_for("keyboard focus left the sidebar filter", lambda: "focused" not in states(focused))
        read_selection("Enter opens the selected tab and leaves the filter", TAB_MARKERS[1:])
        capture("sidebar-filter-accepted")

        click(find("Clear filter", "button"))
        read_row("sidebar filter cleared", False, set())

        other_session, other_tab = "lab-background", "lab-other-tab"
        s.cli(["new", other_session, "-c", str(s.lab.home)])
        other_id = s.json(["session", "inspect", other_session])["windows"][0]["window_id"]
        s.cli(["window", "rename", "-s", other_session, other_id, other_tab])
        filter_sidebar(other_tab)
        other = find(other_tab, "tree item")
        s.wait_for("selected match from the other session", lambda: "selected" in states(other))
        assert sidebar_query(other_tab).get_name() == TAB_FILTER and s.attached_session() == s.session_id()
        tree.extend(["Highlighted tab in another session", f"    tree item {other_tab!r} {other.path} {sorted(states(other))}"])
        print(f"PASS selected tab row {other_tab!r} without attaching its session")
        s.keys("esc")
        read_row("sidebar filter cleared again", False, set())
        if out:
            (out / "sidebar-filter-tree.txt").write_text("\n".join(tree) + "\n")

    def cost(label, workload):
        start, ticks = time.monotonic(), tick_count(pid)
        workload()
        print(f"{label}: {tick_count(pid) - ticks} CPU ticks at {os.sysconf('SC_CLK_TCK')} Hz, "
              f"{time.monotonic() - start:.3f} s wall")

    try:
        assert len(s.tab_ids()) == 1
        if pane_menu:
            pane_menu_navigation()
            return False
        if not baseline:
            marker = "lab-terminal-private"

            def check_notice(count):
                s.keys(f"text:echo notice-{count}-ready", "enter")
                s.wait_for("keyboard input in the pane", lambda: f"notice-{count}-ready" in s.cli(
                    ["capture", "-s", s.SESSION, "-b", block, "--trim"]).splitlines())
                drain_events()
                assert len(announcements) == count, (count, len(announcements))
                if speech:
                    lines = speech_since(speech)
                    assert sum(line.startswith("'Copied version info'") for line in lines) == count
                    assert not any(marker in line for line in lines)
                    print(f"PASS Orca speech output for copy confirmation {count}")

            s.keys("sleep:0.6", "text: printf 'lab-terminal-%s\\n' private", "enter")
            block = s.focused_block()
            s.wait_for("synthetic marker in the pane", lambda: marker in s.cli(
                ["capture", "-s", s.SESSION, "-b", block, "--trim"]))
            filter_to("copy version info")
            s.keys("enter")
            s.bounds.wait_gone("palette")
            status = s.wait_for("copy notice", lambda: next(
                (n for n in walk(app) if n.get_name() == "Copied version info"), None))
            status_role = status.get_role_name()
            dismiss = find("Dismiss Notice", "button")
            check("Action" in dismiss.get_interfaces(), "Dismiss Notice", actions(dismiss))
            assert not any(marker in (n.get_name() or "") for n in walk(app))
            time.sleep(1)
            click(dismiss)
            s.wait_for("notice dismissed", lambda: find_now("Dismiss Notice", "button") is None)
            check_notice(1)
            filter_to("copy version info")
            s.keys("enter")
            s.bounds.wait_gone("palette")
            find("Dismiss Notice", "button")
            s.wait_for("notice expired", lambda: find_now("Dismiss Notice", "button") is None, timeout=8)
            check_notice(2)
            s.keys("ctrl+shift+p")
            focus("")
            s.keys("esc")
            print(f"PASS copy notice {status_role!r}, dismiss and expiry, and no terminal marker")
        control("Close Pane", "button", True)
        control("Split Right", "button", False)
        capture("pane-header")
        if out:
            cost("idle", lambda: time.sleep(3))
            s.keys("ctrl+shift+p")
            focus("")
            cost("80 query edits", lambda: [s.keys("text:settings", "sleep:0.15", *("backspace",) * 8, "sleep:0.15")
                                            for _ in range(5)])
            s.keys("esc")
            s.bounds.wait_gone("palette")
        filter_to("move tab")
        s.keys("down", "up")
        row = find(MOVE, "list item")
        s.wait_for("highlighted command", lambda: "selected" in states(row))
        focus("move tab")
        current, verbs, reason = states(row), actions(row), row.get_description()
        capture("unavailable")
        check(not (DISABLED | {"selectable"}) & current and not verbs and bool(reason),
              MOVE, (sorted(current), verbs, reason))
        before = (s.tab_ids(), s.windows())
        s.keys("enter")
        with suppress(GLib.Error):  # The disabled row has no Action interface.
            assert not Atspi.Action.do_action(row, 0) or verbs
        time.sleep(0.3)
        assert (s.tab_ids(), s.windows()) == before
        focus("move tab")
        print("PASS highlighted result keeps query focus; Enter and AT-SPI cannot move the tab")
        s.keys("esc", "esc")
        s.bounds.wait_gone("palette")
        filter_to("new tab")
        new_tab = control("New Tab", "list item", False)
        assert "selectable" in states(new_tab)
        click(new_tab)
        tabs = s.wait_tabs(2)
        s.bounds.wait_gone("palette")
        assert set(before[0]) < set(tabs) and len(s.tab_ids()) == 2
        print("PASS AT-SPI Click on New Tab added exactly one tab")
        session_rows(tabs)
        filter_to("move tab")
        control(MOVE, "list item", revision < 22)
        if revision >= 22:
            s.cli(["window", "close", "-s", s.SESSION, before[0][0]])
            s.wait_tabs(1)
            with suppress(Failed):
                s.wait_for("availability event", disabled_event, timeout=3)
            check(MOVE in enabled_events, MOVE, "enabled → disabled event")
            control(MOVE, "list item", True)
            focus("move tab")
        s.keys("esc", "esc")
        s.bounds.wait_gone("palette")
        s.keys("ctrl+shift+comma")
        s.display.activate(s.wait_for("Settings window", lambda: next(
            (wid for wid, title in s.display.windows() if title and "Settings" in title), None)))
        click(find("General", "list item"))
        control("Show window on launch", "toggle button", False)
        capture("settings-general")
        for page, controls in (
            ("Terminal", [("Shader", "combo box", False)]),
            ("Developer", [("Add Origin", "button", True), ("Web Client Origins", "entry", True)]),
        ):
            click(find(page, "list item"))
            for name, role, blocked in controls:
                control(name, role, blocked)
            capture(f"settings-{page.lower()}")
        click(find("Interface", "list item"))
        picker_name = "Toolbar behavior"
        picker = find(picker_name, "combo box")
        for opened in (False, True):
            if opened:
                click(picker)
                find("Show on hover", "radio menu item")
            else:
                assert find_now("Show on hover", "radio menu item") is None
            expected = disclosure_states(None if baseline else opened)

            def picker_has_state():
                node = find_now(picker_name, "combo box")
                return node is not None and states(node) & DISCLOSURE == expected

            s.wait_for(f"Settings picker with {sorted(expected)}", picker_has_state)
            print(f"PASS Settings {picker_name} disclosure ({'open' if opened else 'closed'}): {sorted(expected)}")
            capture(f"settings-disclosure-{'expanded' if opened else 'collapsed'}")
    finally:
        for event_type in subscriptions:
            listener.deregister(event_type)
        Atspi.exit()
    return not passed


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name")
    p.add_argument("--rex", required=True)
    p.add_argument("--bin", required=True)
    p.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    p.add_argument("--api-revision", type=api_revision)
    p.add_argument("--expect-revision", required=True, type=api_revision)
    p.add_argument("--out", type=Path)
    p.add_argument("--pane-menu", action="store_true", help="check the pane menu with the pointer and Menu key")
    p.add_argument("--baseline", action="store_true", help="expect no disclosure states or events from a pre-fix GUI")
    p.add_argument("--orca", action="store_true", help="start Orca on the private bus")
    a = p.parse_args()
    if a.out:
        a.out.mkdir(parents=True, exist_ok=True)
    lab = Lab(a.name)
    s = Smoke(lab, a.bin, a.rex, backend=a.backend, api_revision=a.api_revision, legacy_title=a.baseline)
    with lab.try_lock_name() as locked:
        if not locked or lab.dir.exists():
            p.error("choose a fresh lab name")
        try:
            _server_start(lab, a.rex)
            s.cli(["new", s.SESSION, "-c", str(lab.home)])
            relay_start(lab, audit_resume=True)
            if a.backend == "x11":
                x11_start(lab, None, "1280x800")
            else:
                Gnome(lab).start("1400x900")
            private_bus(s)
            if a.orca:
                env = lab.env(**(display_env(lab) | {"DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
                                                     "AT_SPI_BUS_ADDRESS": os.environ["AT_SPI_BUS_ADDRESS"]}))
                speech = start_orca(lab, env, s.wait_for)
            settings = {"pane_headers": "always", "developer_mode": True, "toolbar_layout": "left"}
            if a.backend == "gnome":
                settings["sidebar_width"] = 320
            gui_start(lab, a.bin, s.SESSION, True, json.dumps(settings),
                      False, "off", bounds=True, api_revision=a.api_revision, gui_path=tailscale_fixture(lab.dir),
                      x11_session_bus=a.backend == "x11", legacy_title=a.baseline)
            s.display = s.display_connection.enter_context(backend(lab))
            s.focus_main_window()
            window = s.rex_window()
            if a.backend == "gnome":
                x, y, w, h = s.display.window_buffer_rect(window)
                s.place = (x, y)
                # The virtual pointer's first diagonal move can drop one axis.
                park = f"move:{x + 3 * w // 4},{y + h // 2}"
                s.display.run([park, park])
            else:
                s.place = s.display.window_place(window)
            s.wait_for("attached GUI", lambda: s.attached_session() == s.session_id())
            status = probe(s, a.out, a.expect_revision, a.baseline, speech if a.orca else None, pane_menu=a.pane_menu)
        finally:
            if a.orca and a.out and (lab.dir / "logs/orca-debug").exists():
                shutil.copyfile(lab.dir / "logs/orca-debug", a.out / "orca-debug")
            for role in ("orca", "speechd", "gui", "registry", "accessibility"):
                lab.stop(role)
            cleanup = s.finish()
        if not cleanup:
            shutil.rmtree(lab.dir)
        return status or cleanup


if __name__ == "__main__":
    sys.exit(main())
