"""Drive the public tab-window controls from the pointer in the presenter lab."""

import shutil
import time

from ownership_audit import identity_tag, workspace_welcomes
from presenter_window import CommandsLab, KeyFixture, LABELS, WAIT, emit, kit, read_frames
from ownership_probe import ControlPeer, require
from smoke import BoundsFile

SHOW = "Show Tab in Its Own Window"
RESTORE = "Restore to This Window"


class PublicTabLab(CommandsLab):
    def __init__(self, lab, args, enabled, stack):
        super().__init__(lab, args, enabled, stack)
        for key in ("REX_LAB_PRESENTER", "REX_LAB_PRESENTER_INACTIVE"):
            self.env.pop(key, None)

    def fixtures(self):
        super().fixtures()
        fixture = KeyFixture(self.lab.dir, "S")
        spare = self.peer.call("session.create", label=LABELS[1], initial_windows=[
            {"window_label": "Lab Standby", "layout": fixture.layout("S", self.lab.home)},
        ])
        self.standby = spare["session_id"]
        self.standby_pane = spare["initial_windows"][0]["block_ids"][0]
        self.peer.call("session.attach", session_id=self.standby)
        if self.enabled and self.args.case != "public-close-session-main":
            lab = self.second_host
            self.second_peer = self.stack.enter_context(ControlPeer(lab.sock, self.args.revision, "second-host",
                expected_pid=lab.children["server"].pid, check_interrupt=self.lab.check_interrupt))
            fixture = KeyFixture(lab.dir, "H")
            session = self.second_peer.call("session.create", label="Lab Remote", initial_windows=[
                {"window_label": "Lab Other Host", "layout": fixture.layout("H", lab.home)},
            ])
            self.remote = session["session_id"]
            self.remote_pane = session["initial_windows"][0]["block_ids"][0]
            self.second_peer.call("session.attach", session_id=self.remote)

    def workspace_start(self, label=None):
        super().workspace_start(label)
        surface = self.wait(lambda: next((wid for _, role, wid, _ in reversed(read_frames(self.trace.read_text()))
                                          if role == "workspace"), None), "main paint ID")
        self.bounds = BoundsFile(self.bounds.path, window=surface)

    def find_presenter(self):
        windows = [w[0] for w in self.windows() if w[1] == self.child.pid and " — Tab Window" in w[2]]
        require(len(windows) <= 1, "more than one tab window")
        return next(iter(windows), None)

    def window_of_presenter(self):
        return self.find_presenter()

    def tab(self, name):
        tab = self.tabs[name]
        if self.args.chrome != "left":
            return "pill:" + tab
        return self.bounds.find(suffix="w:" + tab)[0]

    def click(self, wid, name, *, button=1, bounds=None):
        target = (bounds or self.bounds).wait_for(name)
        x, y, width, height = self.rect(wid)
        tx, ty = target.center
        require(0 < tx < width and 0 < ty < height, f"{name}: control outside the window")
        x, y = x + tx, y + ty
        move = f"move:{x},{y}"
        # A distinct motion lets a newly entered Wayland surface pick up the pointer.
        self.display.run([f"move:{x + 4},{y}", "sleep:.12", move, "sleep:.12"])
        if self.wayland:
            # The virtual pointer can land in the top-left hot corner when
            # first created. Verify its position before sending a button.
            for _ in range(3):
                if self.display.result("JSON.stringify(global.get_pointer().slice(0, 2))") == [x, y]:
                    break
                self.display.run([f"move:{x + 1},{y + 1}", move])
            else:
                require(False, "the GNOME pointer did not reach the control")
        self.display.run([f"press:{button}", "sleep:.18", f"release:{button}"])

    def menu(self, tab):
        self.focus(self.workspace)
        self.click(self.workspace, self.tab(tab), button=3)
        self.bounds.wait_for("tab-menu-float")

    def search(self, text):
        self.focus(self.workspace)
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.display.run([f"text:{text}", "sleep:.25"])

    def palette_click(self, text, shot=None):
        self.search(text)
        self.bounds.wait_for("palette-row-0")
        if shot:
            self.capture(shot)
        self.click(self.workspace, "palette-row-0")
        if text != "Switch Host":
            self.bounds.wait_gone("palette")

    def finish_open(self, start):
        old = self.presenter
        self.presenter = self.wait(self.find_presenter, "tab window to open")
        self.native(self.presenter)
        if old:
            require(self.presenter == old, "Show replaced the existing window")
            self.wait(lambda: self.focused() == old, "second Show to raise the same window")
        else:
            self.surface = self.wait(lambda: self.read_presenter(start, "ready"), "tab window to paint")
            self.tab_bounds = BoundsFile(self.bounds.path, window=self.surface)
            restore = f"presenter:{self.surface}:restore"
            initial = self.tab_bounds.wait_for(restore)
            self.move_resize(self.presenter, 800, 152, 606, 380)
            self.tab_bounds.wait("title strip painted at its new size",
                                 lambda rows: (r := rows.get(restore)) and r.x > initial.x)

    def open_menu(self, tab="T", *, shot=None):
        self.menu(tab)
        if shot:
            self.capture(shot)
        start = time.monotonic_ns()
        self.click(self.workspace, "tab-menu-show-window")
        self.finish_open(start)

    def open_palette(self, *, shot=None):
        start = time.monotonic_ns()
        self.palette_click(SHOW, shot)
        self.finish_open(start)

    def title(self, item):
        self.focus(self.presenter)
        if item == "close" and not self.wayland:
            self.close(self.presenter)  # The X11 window manager's native close request.
        else:
            self.click(self.presenter, f"presenter:{self.surface}:{item}", bounds=self.tab_bounds)

    def select_tab(self, name):
        self.focus(self.workspace)
        tab = self.tabs[name]
        self.bounds.wait_for(self.tab(name))
        index = next(i for i, w in enumerate(self.tabs_raw(), 1) if w["window_id"] == tab)
        self.display.run([f"ctrl+shift+{index}"])
        self.wait(lambda: self.view().active == tab, "wanted tab selected on Rex")

    def inline(self, tab="T"):
        self.retired()
        self.select_tab(tab)
        self.bounds.wait_for("pane-cell:" + self.panes[tab])
        self.bounds.wait_gone("presented-close-tab")

    def assert_topology(self, before, streams):
        require(self.structure() == before, "Show or Restore changed session, tab or layer structure")
        require(self.streams.read() == streams and self.streams.opened["data"] == 3, "terminal streams changed")
        require(self.gui_clients() == {self.identity: "connected"} and self.attached(self.sid) == {self.identity},
                "a tab window created an extra GUI client or attachment")

    def run_public(self):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 36, 110, 734, 588)
        self.workspace_ready(LABELS[0])
        self.wait(lambda: list(self.streams.read().values()).count("data") == 3, "one stream per pane")
        self.capture("main-before")
        self.select_tab("T")
        self.showing("T")
        self.wait(lambda: set(self.view().owners.values()) == {self.identity}, "workspace to own all three PTYs")
        self.capture("inline-before")
        if self.args.case == "public-close-session-main":
            self.close_session_and_undo("main-window")
            return
        self.select_tab("U")
        self.showing("U")
        if not self.enabled:
            self.menu("T")
            self.capture("menu-before")
            require("tab-menu-show-window" not in self.bounds.read(), "baseline already offers Show")
            self.display.run(["Escape"])
            self.search(SHOW)
            self.capture("palette-before")
            self.display.run(["Escape", f"text:{RESTORE}", "sleep:.25"])
            self.capture("palette-restore-before")
            emit("no-public-action", status="pass")
            return

        topology = self.structure()
        streams, before, requests = self.streams.read(), self.view(), self.requests()
        self.open_menu(shot="menu-show")
        after = self.view()
        require(after.active == before.active and after.focus == before.focus, "Show changed shared focus")
        require(not any((self.requests() - requests)[m] for m in (
            "session.focus_window", "session.focus_block", "session.move_window", "session.transfer_window",
            "session.new_window", "session.create",
        )), "Show sent a focus or layout request")
        self.showing("U")
        self.assert_topology(topology, streams)
        attached = self.peer.call("session.list_clients", session_id=self.sid)["clients"]
        require({c["client_id"] for c in attached if c["connection_state"] == "connected"}
                == {self.identity, self.peer.client_id}, "expected one GUI attachment and its measuring peer")
        self.capture("inactive-tab-window")
        self.open_menu()  # A second click must activate the same window, not create another one.
        self.menu("U")
        self.capture("one-window-limit")
        self.click(self.workspace, "tab-menu-show-window")
        require(self.find_presenter() == self.presenter and "tab-menu-show-window" in self.bounds.read(),
                "Show was available for the second tab")
        self.display.run(["Escape"])
        self.bounds.wait_gone("tab-menu-float")
        self.select_tab("T")
        self.bounds.wait_for("presented-close-tab")
        self.capture("blank-stage")
        self.menu("T")
        self.capture("menu-restore-and-float-refused")
        self.click(self.workspace, "tab-menu-restore-window")
        self.inline()
        self.open_palette(shot="palette-show")
        self.bounds.wait_for("presented-close-tab")
        self.palette_click(RESTORE, "palette-restore")
        self.inline()
        self.open_menu()
        self.bounds.wait_for("presented-close-tab")
        self.click(self.workspace, "presented-close-tab")  # Restore wins over an unconfirmed close.
        self.click(self.workspace, "tab-restore:" + self.tabs["T"])
        self.inline()
        self.capture("inline-after")
        self.open_menu()
        self.title("restore")
        self.inline()
        emit("title-strip-restore", status="pass")
        self.open_menu()
        self.title("close")
        self.inline()
        emit("title-bar-close", status="pass")
        self.assert_topology(topology, streams)
        require(not any(self.requests()[m] for m in ("session.close_window", "block.close", "session.destroy")),
                "a restore closed a running program")
        emit("public-controls", status="pass", layout=self.args.chrome, controls=8, close_requests=0)

        if self.args.clip and not self.wayland:
            child, clip = self.start_clip()
            self.open_menu()
            self.title("restore")
            self.retired()
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not finish")
            self.lab.forget("record", child.pid)
            shutil.copyfile(clip, self.args.out / "show-and-restore.mp4")

        self.select_tab("U")
        self.showing("U")
        self.open_menu()
        self.focus(self.presenter)
        self.display.run(["text:alpha"])
        self.delivery("presenter-first-pane", T=b"alpha")
        # A native click in the right half selects the second split pane.
        stage = self.tab_bounds.wait_for("float-stage")
        x, y, _, _ = self.rect(self.presenter)
        self.display.run([f"move:{x + stage.x + stage.w * 3 // 4},{y + stage.y + stage.h // 2}", "click:1"])
        self.wait(lambda: self.view().focus[self.tabs["T"]] == self.panes["B"], "pointer focus in second pane")
        time.sleep(.4)
        self.display.run(["text:beta"])
        self.delivery("presenter-second-pane", B=b"beta")
        self.focus(self.workspace)
        self.showing("U")
        self.display.run(["text:gamma"])
        self.delivery("main-pane", U=b"gamma")
        self.assert_topology(topology, streams)
        self.capture("exact-input")
        self.recovery()
        self.peer_closes()
        self.close_and_undo()
        self.switch_hosts_and_sessions()
        self.exit_and_reconnect()
        self.transfer()

    def welcome(self, kind, old=None):
        identities = self.wait(lambda: self.attached(self.sid), "GUI to attach on the current connection")
        (identity,) = identities
        welcomes = self.wait(lambda: [row for row in workspace_welcomes(self.audit.read_text())
                                     if row[2:4] == (identity_tag(identity), self.child.pid)], "workspace WELCOME")
        require(welcomes[-1][1] == self.args.revision and welcomes[-1][4] == kind, "wrong handshake")
        if old is not None:
            require((identity == old) == (kind == "resumed"), "unexpected client identity after reconnect")
        self.identity = identity
        emit("welcome", status="pass", handshake=kind, revision=welcomes[-1][1])

    def recovery(self):
        initial = self.saved()
        self.focus(self.workspace)
        for offline_close in (False, True):
            old, start = self.identity, time.monotonic_ns()
            self.lab.reap("relay")
            self.relay_socket.unlink(missing_ok=True)
            require(self.wait(lambda: self.read_presenter(start, "reconnecting"), "tab window to suspend") == self.surface,
                    "a different tab window suspended")
            require(self.find_presenter() == self.presenter, "the suspended window disappeared")
            self.capture("offline-close" if offline_close else "suspended")
            if offline_close:
                self.title("close")
                self.retired()
            start = time.monotonic_ns()
            self.relay_up()
            self.welcome("resumed", old)
            if not offline_close:
                require(self.wait(lambda: self.read_presenter(start, "ready"), "tab window to resume") == self.surface,
                        "reconnect replaced the tab window")
                require(self.view().focus[self.tabs["T"]] == self.panes["B"], "recovery changed the selected pane")
                self.focus(self.presenter)
                self.display.run(["text:r"])
                self.delivery("presenter-resumed-without-reclick", B=b"r")
            else:
                require(not self.find_presenter(), "a tab window closed offline reopened")
                self.wait(lambda: any(line.split()[0].isdigit() and int(line.split()[0]) >= start
                                      and f"post-restore-admitted {self.main_surface}" in line
                                      for line in self.trace.read_text().splitlines() if line),
                          "inline stage to accept the recovered view")
        require(initial == self.saved(), "opening or closing a tab window changed saved workspace state")
        emit("connection-lifetime", status="pass", same_window_resumed=True, offline_close_reopened=False, saved=False)

    def peer_closes(self):
        self.select_tab("T")
        self.open_palette()
        self.peer_focus("T", "T")
        self.tab_bounds.wait_for("pane-split-right:" + self.panes["T"])
        self.peer.call("client.key", session_id=self.sid, block_id=self.panes["B"], key={
            "key": "key_x", "mods": "", "consumed_mods": "", "text": "x", "unshifted_codepoint": 120,
            "composing": False, "action": "press",
        })
        self.delivery("peer-input", B=b"x")
        self.capture("peer-output")
        self.peer.call("block.close", session_id=self.sid, block_id=self.panes["B"], **kit.undo_close_args(self.peer.selected_revision))
        self.wait(lambda: self.panes["B"] not in self.view().owners, "peer closed the second pane")
        self.tab_bounds.wait_for("pane-split-right:" + self.panes["T"])
        require(self.find_presenter() == self.presenter, "closing one pane retired the tab window")
        self.peer.call("client.undo_close")
        self.wait(lambda: self.panes["B"] in self.view().panes[self.tabs["T"]], "peer restored the second pane")
        self.tab_bounds.wait_for("pane-cell:" + self.panes["B"])
        self.peer.call("session.close_window", session_id=self.sid, window_id=self.tabs["T"], **kit.undo_close_args(self.peer.selected_revision))
        self.retired()
        self.peer.call("client.undo_close")
        self.inline()
        require(self.panes["B"] in self.view().panes[self.tabs["T"]], "peer Undo lost the split layout")
        self.capture("peer-undo-inline")
        emit("peer-close-and-undo", status="pass", pane=True, tab=True, reopened_inline=True)
        self.open_palette()
        self.peer.call("session.destroy", session_id=self.sid, **kit.undo_close_args(self.peer.selected_revision))
        self.retired()
        self.bounds.wait_for("pane-split-right:" + self.standby_pane)
        self.peer.call("client.undo_close")
        self.peer.call("session.attach", session_id=self.sid)
        if self.args.chrome == "left":
            self.bounds.find(suffix=f"s:{self.sid}")
        self.palette_click(LABELS[0])
        self.inline()
        emit("peer-destroys-session", status="pass", reopened_inline=True)

    def close_and_undo(self):
        for source in ("tab-window", "main-window"):
            start = self.requests()["session.close_window"]
            self.open_palette()
            if source == "tab-window":
                self.focus(self.presenter)
                self.display.run(["ctrl+shift+F5"])
            else:
                self.focus(self.workspace)
                self.click(self.workspace, "presented-close-tab")
                require(self.requests()["session.close_window"] == start, "first Close Tab click confirmed itself")
                self.click(self.workspace, "presented-close-tab")
            self.retired()
            self.wait(lambda: self.tabs["T"] not in self.view().focus, "closed tab absent on server")
            require(self.requests()["session.close_window"] == start + 1, "expected exactly one Close Tab request")
            if source == "main-window":
                self.capture("closed-from-main")
                self.select_tab("U")
                self.open_palette()  # The only tab can have its own window, too.
                self.title("restore")
                self.inline("U")
            self.palette_click("Undo Close")
            self.inline()
            self.capture("undo-" + source)
            emit("close-and-undo", status="pass", source=source, requests=1, reopened_inline=True)

        for source in ("tab-window", "main-window"):
            self.close_session_and_undo(source)

    def close_session_and_undo(self, source):
        require(source in {"tab-window", "main-window"}, "unknown Close Session source")
        start = self.requests()["session.destroy"]
        self.open_palette()
        presenter = self.presenter
        require(presenter is not None and presenter != self.workspace and self.find_presenter() == presenter,
                "Close Session requires an open tab presenter")
        target = self.presenter if source == "tab-window" else self.workspace
        self.focus(target)
        self.wait(lambda: self.focused() == target, "Close Session source to receive native focus")
        self.display.run(["ctrl+shift+F6"])
        self.retired()
        self.wait(lambda: presenter not in {row[0] for row in self.windows()}, "closed session's native presenter to vanish")
        self.wait(lambda: self.sid not in self.inventory()[1], "closed session absent on server")
        self.bounds.wait_for("pane-split-right:" + self.standby_pane)
        require(self.requests()["session.destroy"] == start + 1, "expected one ordered Close Session")
        require(any(row[0] == self.workspace for row in self.windows()), "Close Session closed Main")
        self.palette_click("Undo Close")
        self.wait(lambda: self.sid in self.inventory()[1], "Undo Close to restore the session")
        self.peer.call("session.attach", session_id=self.sid)
        self.inline()
        require(not self.find_presenter(), "Undo Close reopened the retired tab presenter")
        emit("close-session-and-undo", status="pass", source=source, requests=1, native_input="ctrl+shift+F6",
             presenter_open_before=True, presenter_retired=True, session_removed=True, main_standby=True,
             reopened_inline=True)

    def switch_hosts_and_sessions(self):
        self.open_palette()
        self.palette_click("Next Session")
        self.retired()
        self.bounds.wait_for("pane-split-right:" + self.standby_pane)
        self.palette_click("Previous Session")
        self.inline()
        self.open_palette()
        self.palette_click("Switch Host")
        self.display.run(["text:Lab Satellite", "sleep:.4", "enter"])
        self.retired()
        self.bounds.wait_for("pane-split-right:" + self.remote_pane)
        clients = self.second_peer.call("session.list_clients", session_id=self.remote)["clients"]
        require(sum(c["info"]["name"] == "rex-gui" and c["connection_state"] == "connected" for c in clients) == 1,
                "the second server did not see one direct GUI attachment")
        self.capture("switched-host")
        self.palette_click("Switch Host")
        self.display.run(["text:This Computer", "sleep:.4", "enter"])
        self.inline()
        self.wait(lambda: self.attached(self.sid), "workspace to return to the first server")
        self.capture("returned-host")
        emit("session-and-host-switch", status="pass", new_server_attachments=1, reopened=False)

    def exit_and_reconnect(self):
        self.open_palette()
        self.focus(self.workspace)
        self.display.run(["ctrl+shift+q"])
        self.exited()
        self.workspace_start()
        self.welcome("fresh")
        self.inline()
        require(not self.find_presenter(), "relaunch reopened a tab window")
        self.capture("relaunch")
        self.open_palette()
        self.focus(self.workspace)
        self.close(self.workspace)
        self.exited()
        self.workspace_start(LABELS[0])
        self.welcome("fresh")
        self.inline()
        self.open_palette()
        start, old = time.monotonic_ns(), self.identity
        self.lab.reap("relay")
        self.relay_socket.unlink(missing_ok=True)
        self.wait(lambda: self.read_presenter(start, "reconnecting"), "tab window to suspend")
        self.lab.reap("server")
        kit._server_start(self.lab, str(self.args.rex), restore=True)
        self.server_peer()
        self.observe_sessions()
        self.relay_up()
        self.welcome("fresh", old)
        self.inline()
        emit("relaunch-and-fresh-client", status="pass", reopened=False, main_close_retired=True)

    def transfer(self):
        self.open_palette()
        start = self.requests()["session.transfer_window"]
        self.palette_click("Move Tab to New Window")
        self.retired()
        self.wait(lambda: self.tabs["T"] not in self.view().focus, "tab to leave the original session")
        require(self.requests()["session.transfer_window"] == start + 1, "Move Tab did not send one transfer")
        self.wait(lambda: len([w for w in self.windows() if w[1] == self.child.pid]) == 2, "two workspace windows")
        self.capture("moved-to-new-session")
        emit("move-tab", status="pass", transfers=1, retired_local_window=True)
