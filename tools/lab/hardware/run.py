"""Guide one operator through isolated Rex hardware checks."""

import argparse
import contextlib
import fcntl
import hashlib
import json
import os
import pwd
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
LAB = HERE / "lab" if (HERE / "lab").is_dir() else HERE.parent
sys.path[:0] = [str(HERE), str(LAB)]

from cancel import answer, checkpoint, install, pause  # noqa: E402
from core import Lab, is_installed_rex, prepare_private_directory, reap_owned_group  # noqa: E402
from desktop import Desktop, command, wait_for  # noqa: E402
from lab import (API_MAX_REVISION, API_MIN_REVISION, ROLES_IN_STOP_ORDER, endpoint, relay_start,  # noqa: E402
                 rex_command, server_start)
from paths import CHECK_PREFIX, DEFAULT_SCRATCH, LAB_NAME, require_socket_room  # noqa: E402
from results import (CHECKS, Results, complete_lines, horizontal_reports, ime_events, monitor_move,  # noqa: E402
                     pty_bytes, sample_path, scale_events, sidebar_events, wayland_outputs)
from swipe import Capture, FULL_SWIPE_PX, drain, now_ms, saw_scroll, scroll_trace, wayland_capture, xi2_capture  # noqa: E402
from theme import Source, changes, same_source  # noqa: E402

SESSION = "hardware-fixture"
SCRATCH = HERE / DEFAULT_SCRATCH
ERRORS = (OSError, RuntimeError, SystemExit, ValueError, KeyError, subprocess.SubprocessError)


class Skip(Exception):
    pass


class OwnedLab(Lab):
    def __init__(self):
        super().__init__(LAB_NAME)
        self.children = {}

    @staticmethod
    def inherited_env():
        # Driver and toolkit overrides can redirect writes independently of XDG_CACHE_HOME.
        return {key: value for key, value in os.environ.items()
                if key in {"PATH", "LANG", "LANGUAGE", "TERM"} or key.startswith("LC_")}

    def env(self, **extra):
        # Missing bus variables can trigger host discovery or X11 autolaunch.
        defaults = {"DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={self.run}/no-system-bus",
                    "DBUS_SESSION_BUS_ADDRESS": f"unix:path={self.run}/no-session-bus",
                    "FLATPAK_USER_DIR": self.dir / "data/flatpak"}
        return super().env(**(defaults | extra))

    def spawn(self, role, *args, **kw):
        checkpoint()
        proc = super().spawn(role, *args, **kw)
        self.children[role] = proc
        checkpoint()
        return proc

    def stop(self, role):
        proc = self.children.get(role)
        if proc is not None:
            with contextlib.suppress(ChildProcessError):
                reap_owned_group(proc)
            self.children.pop(role)
            self.forget(role, proc.pid)

    def close(self):
        # The run keeps each child unreaped until its group is stopped.
        failures = []
        for role in dict.fromkeys((*ROLES_IN_STOP_ORDER, *self.children)):
            try:
                self.stop(role)
            except (OSError, ValueError, subprocess.TimeoutExpired) as error:
                failures.append(f"{role}: {error}")
        if failures or self.leftovers():
            raise RuntimeError(f"lab processes remain; inspect {self.dir} (teardown timeouts: {failures})")


class Check:
    def __init__(self, args, desktop, name, results, record):
        self.args, self.desktop, self.name, self.results, self.record = args, desktop, name, results, record
        self.dry = desktop.dry
        self.out = results.path.parent
        self.serial = 0
        self.side = "left"

    def step(self, name, **values):
        self.record["steps"].setdefault(name, {}).update(values)
        self.results.flush()

    def ask(self, question):
        text = answer(question + " (s = skip this check) ")
        if text.lower() == "s":
            raise Skip("operator skipped")
        return text

    def yes(self, question):
        if self.dry:
            return True  # Dry mode has no path to a real setter or desktop.
        while True:
            if (answer := self.ask(question + " [y/N]").lower()) in ("y", "n", ""):
                return answer == "y"

    def action(self, text, simulate, seconds=10, optional=False, *, armed=lambda: None):
        print(f"\n{text}", flush=True)
        if self.dry:
            if armed() is False:
                return None
            simulate()
            pause(0.75)
        else:
            suffix = " (u = unavailable for this step)" if optional else ""
            while (response := self.ask(f"Press Enter to arm. You will have {seconds} seconds.{suffix}")):
                if optional and response.lower() == "u":
                    return False
            if armed() is False:
                return None
            print(f"Go now. Leave the fixture window in front for capture ({seconds}s).", flush=True)
            pause(seconds)
        return True

    def picture(self, name):
        if not self.dry and self.desktop.name == "gnome":
            self.step(name, screenshot_status="skipped", screenshot_reason="no private GNOME window capture")
            return
        path = sample_path(self.out / self.name, self.record["attempt"], name)
        prepare_private_directory(path.parent)
        try:
            capture = self.lab.dir / "capture.png"
            if self.name == "theme" and not self.dry:
                wait_for(self.display.is_active, "focus the fixture to capture the theme", 10)
            self.display.screenshot(capture)
            # Replace the output entry; never have display tools follow a symlink there.
            capture.replace(path)
        except ERRORS as error:
            self.step(name, screenshot_error=str(error))
            print(f"  Screenshot unavailable: {error}", flush=True)
            return None
        self.step(name, screenshot=str(path.relative_to(self.out)))
        return path

    def sample(self, action="sample"):
        self.serial += 1
        mailbox = self.lab.dir / "pane.request"
        pending = mailbox.with_suffix(".next")
        pending.write_text(f"{self.serial} {action}\n")
        pending.replace(mailbox)

        def ack():
            try:
                result = json.loads((self.lab.dir / "pane.ack").read_text())
            except FileNotFoundError:
                return None
            return result if result["serial"] == self.serial and all(result["grid"]) else None

        return wait_for(ack, "raw PTY fixture did not acknowledge", seconds=5)

    @property
    def log(self):
        return self.lab.dir / "logs/gui.log"

    def launch(self, settings=None):
        lab = self.lab
        config = lab.dir / "config/rex-gui/settings.json"
        config.parent.mkdir(exist_ok=True)
        config.write_text(json.dumps({"onboarded": True, **(settings or {})}) + "\n")
        if not lab.running("relay"):
            relay_start(lab, audit_resume=True)
        env = lab.env(**self.env, REX_GUI_BOUNDS=lab.dir / "bounds.jsonl", REX_GUI_MOTION="natural",
                      GSETTINGS_BACKEND="keyfile", REX_GUI_OPEN_LOG=lab.dir / "logs/open.log")
        if self.name in ("ime", "mixed-dpi", "swipe-wayland") or self.desktop.name == "gnome":
            env["WAYLAND_DEBUG"] = "client"
        if self.args.revision:
            env["REX_OX_API_REVISION"] = str(self.args.revision)
        server = endpoint(lab, relay=True)
        env["REX_SOCKET"] = server
        argv = [str(self.args.gui), "-S", server, SESSION]
        if self.name == "theme":
            pid = self.display.spawn_theme_gui(argv, env, self.source.mounts())
        else:
            pid = lab.spawn("gui", argv, env, cwd=lab.home).pid
        self.display.map(pid)
        # Read the negotiated revision, not the fixture's filename.
        def welcome():
            for line in complete_lines(lab.dir / "logs/relay.log"):
                if b"welcome r" in line:
                    return int(line.rsplit(b"welcome r", 1)[1])
            return None
        self.record["api_revision"] = wait_for(welcome, "relay did not report the negotiated revision")
        if self.args.revision and self.record["api_revision"] != self.args.revision:
            raise ValueError("lab did not negotiate the requested API revision")
        pause(1)

    def gui_stop(self):
        self.lab.stop("gui")
        (self.lab.dir / "bounds.jsonl").unlink(missing_ok=True)
        self.log.unlink(missing_ok=True)

    def sidebar(self):
        return sidebar_events(self.lab.dir / "bounds.jsonl")

    def swipe(self):
        if not self.dry and self.name == "swipe-x11":
            self.record["xi2_devices"] = (command("xinput", "list", "--long", env=self.display.xenv())
                                          if shutil.which("xinput") else "xinput unavailable")
        elif not self.dry and self.desktop.name == "gnome":
            self.step("natural-scroll", status="skipped", reason="desktop settings are outside the fixture")
        elif not self.dry:
            self.record["natural_scroll"] = self.desktop.hypr("getoption", "input:touchpad:natural_scroll")
        passed = self.swipe_layout("left")
        if not (self.dry and self.display.x11):
            self.gui_stop()
            passed &= self.swipe_layout("right")
        return passed

    def swipe_layout(self, side):
        print(f"Testing the {side} sidebar.", flush=True)
        self.side = side
        controls = {"toolbar_layout": side, "sidebar_swipe": "swipe", "trackpad_gestures": True}
        hide, show, sign = ("left", "right", 1) if side == "left" else ("right", "left", -1)
        plan = [
            ("hide", f"Put two fingers on the touchpad over the terminal and swipe {hide} briskly. Lift both fingers.",
             (f"swipe-x:{5*sign}x36@12",), [False]),
            ("show", f"Put two fingers on the touchpad over the terminal and swipe {show}. "
             "Move steadily, then lift both fingers.",
             (f"swipe-x:{-5*sign}x36@12",), [True]),
            ("diagonal", "Over the terminal, start a mostly vertical two-finger diagonal swipe. Lift both fingers.",
             ("diagonal-finger",), []),
            ("short", f"Over the terminal, make a short {hide} swipe with two fingers (move only a few millimeters). Lift.",
             (f"swipe-x:{4*sign}x6@8",), []),
            ("alt-bypass", f"Hold left Alt. Over the terminal, swipe {hide} with two fingers. Lift, then release Alt.",
             ("keydown:Alt_L", f"swipe-x:{4*sign}x28@8", "keyup:Alt_L"), []),
        ]
        if self.dry and self.display.x11:
            plan = []
            self.step("native-finger", status="skipped", reason="Xvfb has no native Xorg touchpad")
        passed = True
        self.launch(controls)
        wait_for(lambda: self.sidebar() == [True], "sidebar bounds never appeared")
        self.picture(f"{side}-start")
        self.sample("idle")
        for label, prompt, tokens, expected in plan:
            passed &= self.swipe_step(label, prompt, tokens, expected)
        if self.dry and self.display.x11:
            self.step("tilt-wheel", status="skipped", reason="Xvfb has no physical wheel")
        else:
            wheel = "Over the terminal, tilt a real wheel mouse left and right (use a high-resolution mouse if available)."
            passed &= self.swipe_step("tilt-wheel", wheel, ("tilt-wheel",), [], optional=True)
        if plan:
            self.gui_stop()
            self.launch({**controls, "sidebar_swipe": "option_swipe"})
            self.sample("idle")
            for label, prompt, tokens, expected in (
                ("alt-required", plan[0][1], plan[0][2], []),
                ("alt-hide", plan[4][1], plan[4][2], [False]),
                ("alt-show", f"Hold left Alt. Put two fingers on the touchpad over the terminal and swipe {show}. "
                 "Lift, then release Alt.", ("keydown:Alt_L", f"swipe-x:{-4*sign}x28@8", "keyup:Alt_L"), [True]),
            ):
                passed &= self.swipe_step(label, prompt, tokens, expected)
            for setting, settings in (("off", {"sidebar_swipe": "off"}),
                                      ("master-off", {"trackpad_gestures": False})):
                self.gui_stop()
                self.launch({**controls, **settings})
                self.sample("idle")
                passed &= self.swipe_step(setting, plan[0][1], plan[0][2], [])
            self.gui_stop()
            self.launch(controls)
        self.sample("report")
        pause(0.5)
        prompt = ("The terminal now requests mouse reports. Focus it without clicking the terminal area. "
                  f"Swipe {hide} with two fingers over the terminal, then lift."
                  if plan else "Xvfb control: send a horizontal wheel click to the reporting fixture.")
        tokens = (f"swipe-x:{4*sign}x28@8",) if plan else ("click:6",)
        passed &= self.swipe_step("reporting-pane", prompt, tokens, [], reporting=True)
        if plan:
            self.gui_stop()
            self.launch({**controls, "trackpad_gestures": False})
            self.sample("report")
            pause(0.5)
            passed &= self.swipe_step("reporting-off", prompt, tokens, [], reporting=True)
        return passed

    def swipe_step(self, label, text, tokens, expected, *, reporting=False, optional=False):
        key = f"right-{label}" if self.side == "right" else label
        with self.display.xi2_capture() as xi2:
            synthetic_x11 = self.dry and self.display.x11
            if xi2:
                def read(*window):
                    return xi2_capture(xi2, *window)
            elif not self.display.x11:
                def read(*window):
                    return wayland_capture(self.log, *window)
            else:
                def read(*_):
                    return Capture()

            def baseline():
                states = self.sidebar()
                if not states:
                    raise ValueError("missing sidebar bounds")
                return states, pty_bytes(self.sample())

            def position():
                if (sample := self.display.prepare_swipe_pointer()) is not None:
                    placements.append(sample)

            def trace(state):
                return {**scroll_trace(state, len(initial.trace)), "synthetic_pointer_placements": placements}

            def armed():
                nonlocal arm
                if not self.dry:
                    print("Focus the fixture, put the pointer over the terminal and lift your fingers. "
                          "Wait for 'Go now' before pressing modifiers or swiping.", flush=True)
                if self.display.x11 and not xi2:
                    return False
                arm = drain(read, baseline, position=position if self.dry else None)
                return arm is not None

            placements, arm = [], None
            initial = read()
            try:
                action = self.action(text, lambda: self.display.swipe_input(*tokens), optional=optional, armed=armed)
            except (KeyboardInterrupt, Skip, *ERRORS):
                self.step(key, swipe_trace=trace(read()))
                raise
            if action is not True:
                reason = ("tilt wheel unavailable" if action is False else
                          "XI2 focus and pointer capture unavailable" if self.display.x11 and not xi2 else
                          "fixture focus, pointer entry or quiet input not acknowledged")
                status = "skipped" if action is False else "unobserved"
                self.step(key, status=status, reason=reason, swipe_trace=trace(read()))
                print(f"  {status.upper()}: {reason}", flush=True)
                return True
            state, start, (states, before) = arm
            end = now_ms()
            # Give queued frames time to reach the log without extending the action window.
            pause(0.3)
            transitions = self.sidebar()[len(states):]
            data = pty_bytes(self.sample())[len(before):]
            capture = read(start, end)
        full = {"alt-bypass", "alt-required", "off", "master-off", "reporting-pane", "reporting-off"}
        minimum = FULL_SWIPE_PX if label in full or expected else 0
        # A show gesture against an already visible sidebar proves nothing about Off.
        outward = 1 if self.side == "right" else -1
        direction = 0 if label in ("diagonal", "tilt-wheel") else -outward if expected == [True] else outward
        observed = saw_scroll(capture.scroll, "wheel" if label == "tilt-wheel" else "finger",
                              alt=label in ("alt-bypass", "alt-hide", "alt-show"), diagonal=label == "diagonal",
                              short=label == "short", both=label == "tilt-wheel", minimum_px=minimum,
                              direction=direction)
        if synthetic_x11:
            # Xvfb provides no physical XI2 device. Only its nonempty PTY report is measurable.
            observed = reporting and horizontal_reports(data)
        ok = states[-1] == (expected != [True]) and transitions == expected
        ok &= horizontal_reports(data) if reporting else not data
        status = "unobserved" if not observed else "pass" if ok else "fail"
        axes_logged = any(row["event"] in ("axis", "pointer.axis", "pointer.axis_discrete", "pointer.axis_value120")
                          for row in capture.trace[len(state.trace):])
        observation = "matched" if observed else "input did not qualify" if axes_logged else "no axes logged after arming"
        self.step(key, status=status, transition_expected=expected, scroll=capture.scroll, observation=observation,
                  expected_direction=direction,
                  sidebar_before=states[-1], transitions=transitions, pty_hex=data.hex(), minimum_swipe_px=minimum,
                  swipe_trace={**trace(capture), "arm_event_index": len(state.trace) - len(initial.trace),
                               "start_ms": start, "end_ms": end, "focus_at_arm": state.focus,
                               "pointer_at_arm": state.inside, "source": "xi2" if xi2 else "wayland"})
        self.picture(key)
        print(f"  {status.upper()}: sidebar {transitions}, PTY {len(data)} bytes", flush=True)
        return ok or not observed

    def colors(self):
        sample = self.sample("colors")
        return {key: sample[key] for key in ("background", "foreground")}

    def palette(self):
        """Replace only the disposable profile's Ghostty include directory."""
        self.record["scope"] = "terminal defaults only (OSC 10 and 11)"
        root = self.lab.dir / "config/ghostty"
        root.mkdir()
        (root / "config.ghostty").write_text("config-file = live/colors.conf\n")
        first = {"background": "#172a39", "foreground": "#edcfb3"}
        second = {"background": "#402732", "foreground": "#d5eab8"}

        def replace(label, colors):
            pending = root / "pending"
            pending.mkdir()
            (pending / "colors.conf").write_text("".join(f"{k} = {v}\n" for k, v in colors.items()))
            if (root / "live").exists():
                (root / "live").rename(root / label)
            pending.rename(root / "live")

        replace("start", first)
        self.launch()
        audit = self.lab.dir / "logs/relay.log"
        if not self.watch_colors("start", first, audit, 0, time.monotonic()):
            return False
        for label, colors in (("alternate", second), ("invalid", dict(second, background="invalid")),
                              ("recovered", first)):
            offset = len(complete_lines(audit))
            start = time.monotonic()
            replace(label, colors)
            if label == "invalid":
                # An immediate sample could precede the file watcher's first observation.
                pause(2)
                actual = self.colors()
                requests = sum(b"block.method/set_theme" in line for line in complete_lines(audit)[offset:])
                ok = actual == second and requests == 0
                self.step(label, status="pass" if ok else "fail", expected=second, pty=actual,
                          set_theme_requests=requests)
            else:
                ok = self.watch_colors(label, colors, audit, offset, start)
            if not ok:
                return False
        # Keep the pane and GUI alive. Use previously unseen colors so a
        # delayed response from before the disconnect cannot satisfy the check.
        offline = {"background": "#201e36", "foreground": "#b8eac5"}
        self.lab.stop("relay")
        offset = len(complete_lines(audit))
        replace("offline", offline)
        pause(2)
        actual = self.colors()
        self.step("offline", status="pass" if actual == first else "fail", expected=first, pty=actual)
        if actual != first:
            return False
        start = time.monotonic()
        relay_start(self.lab, audit_resume=True)
        welcome = f"welcome r{self.record['api_revision']}".encode()
        wait_for(lambda: any(line.rstrip().endswith(welcome) for line in complete_lines(audit)[offset:]),
                 "GUI did not reconnect at the original revision")
        return self.watch_colors("reconnected", offline, audit, offset, start)

    def theme(self):
        before = self.source.snapshot()
        original = self.source.name()
        self.record["original"] = original
        self.step("source-before", **before)
        self.source.connect(self.lab.dir / "config", before)
        self.launch()
        self.action("Focus the fixture window and leave it in front for the starting screenshot.", lambda: None, 6)
        original_colors = self.colors()
        self.step("before", expected=before["palette"], pty=original_colors)
        self.picture("before")
        if original_colors != before["palette"]:
            raise Skip("baseline PTY colors disagree with the recorded source; do not change the desktop theme")
        approved = self.yes(f"Are you willing to change your real theme in Omarchy's menu, then switch back to {original!r}? "
                            "The kit only observes and cannot restore it for you.")
        self.step("consent", granted=approved)
        if not approved:
            raise Skip("manual theme switch not approved")
        if self.source.name() != original or not same_source(before, self.source.snapshot()):
            raise Skip("starting theme changed before the switch prompt")
        audit = self.lab.dir / "logs/relay.log"
        initial_audit = len(complete_lines(audit))
        self.step("return", status="unverified", expected_name=original)
        try:
            print("Use Omarchy's theme menu now. Pick a different theme with different terminal colors, "
                  "then focus the fixture for its screenshot. Do not switch back until prompted.", flush=True)
            if self.dry:
                self.fixture_theme.switch("alternate")
            found = self.watch_theme(lambda name, sample: name != original and sample["palette"] != before["palette"])
            followed = False
            if found:
                name, after, detection_ms, detected_at = found
                self.record["alternate"] = name
                self.step("source-after", **after, operations=changes(before, after), detected_after_prompt_ms=detection_ms)
                followed = self.watch_colors("after", after["palette"], audit, initial_audit, detected_at)
                self.picture("after")
            else:
                self.step("after", status="unobserved", reason="no different theme and palette observed",
                          last_observation=self.last_theme)
        finally:
            print(f"Use Omarchy's theme menu to return to {original!r}, then focus the fixture. "
                  "The kit cannot switch it back for you.", flush=True)
        return_audit = len(complete_lines(audit))
        if self.dry:
            self.fixture_theme.switch(original)
        returned = self.watch_theme(lambda name, sample: name == original and same_source(before, sample))
        if not returned:
            self.step("return", status="fail", reason="starting name or source chain did not return",
                      last_observation=self.last_theme)
            self.record["reason"] = f"starting theme {original!r} was not verified; check the desktop manually"
            return False
        self.step("return", status="pass", verified_source=True, source=returned[1])
        colors_returned = self.watch_colors("restored", before["palette"], audit, return_audit, returned[3])
        self.picture("restored")
        if not followed or not colors_returned:
            self.record["reason"] = "PTY colors were not verified across the switch and return"
        if not self.dry and followed:
            followed = self.yes("While the alternate theme was active, did the already-open workspace chrome change live?")
            self.step("chrome", operator_yes=followed)
        return followed and colors_returned

    def watch_theme(self, matches):
        start = time.monotonic()
        while time.monotonic() - start < (4 if self.dry else 60):
            checkpoint()
            try:
                name = self.source.name()
                sample = self.source.snapshot()
                self.last_theme = {"name": name, "source": sample}
                if name == self.source.name() and matches(name, sample):
                    detected = time.monotonic()
                    return name, sample, round((detected - start) * 1000), detected
            except (OSError, ValueError) as error:
                # The operator's menu can briefly replace the source files.
                self.last_theme = {"error": str(error)}
            pause(0.2)
        return None

    def watch_colors(self, phase, expected, audit, initial_audit, detected_at):
        start = time.monotonic()
        observed = self.colors()
        while observed != expected and time.monotonic() - start < 8:
            observed = self.colors()
        self.step(phase, status="pass" if observed == expected else "fail", expected=expected, pty=observed,
                  detection_to_sample_ms=round((time.monotonic() - detected_at) * 1000),
                  set_theme_requests=sum(b"block.method/set_theme" in line for line in complete_lines(audit)[initial_audit:]))
        return observed == expected

    def dpi_state(self):
        if self.dry:
            return self.display.gnome.result("let w = global.display.focus_window; JSON.stringify({monitor:w.get_monitor()})")
        if self.desktop.name == "gnome":
            _, entered = wayland_outputs(self.log)
            return {"monitor": next(iter(entered))} if len(entered) == 1 else None
        return self.display.hypr_window()

    def output_pair(self):
        if self.dry:
            from desktop import configure_virtual_monitors
            return monitor_move(configure_virtual_monitors(self.display), self.dpi_state())
        if self.desktop.name != "gnome":
            return monitor_move(self.desktop.monitors(), self.dpi_state())
        # wl_output.scale rounds fractional scales. Compare the surface's
        # preferred scale with the independent values in GNOME Displays.
        names, entered = wayland_outputs(self.log)
        self.step("wayland-outputs", names=list(names.values()), scales=scale_events(self.log))
        if len(names) < 2:
            return "fewer than two named Wayland outputs", None
        if len(entered) > 1:
            self.ask("Move the fixture entirely onto one display, then press Enter here.")
            names, entered = wayland_outputs(self.log)
        if len(entered) != 1 or not entered.issubset(names):
            return "start with the window entirely on one named output", None
        origin = next(iter(entered))
        others = [key for key in names if key != origin]
        if not others:
            return "one monitor", None
        destination = others[0]
        if len(others) > 1:
            choices = ", ".join(names[key] for key in others)
            name = self.ask(f"Which display has a different scale? Choose from {choices}.")
            destination = next((key for key in others if names[key] == name), None)
            if destination is None:
                return "no destination selected", None

        def monitor(key):
            value = self.ask(f"Enter the configured scale percentage for {names[key]} (for example 125).")
            if not value.isascii() or not value.isdecimal() or not 1 <= int(value) <= 1000:
                raise ValueError("expected a positive display scale percentage")
            return {"id": key, "name": names[key], "scale": int(value) / 100}

        return monitor_move([monitor(origin), monitor(destination)], {"monitor": origin})

    def dpi_sample(self, since=0):
        return {"window": self.dpi_state(), "window_scale_events": scale_events(self.log, since),
                "pty_grid": self.sample()["grid"]}

    def move_fixture(self, target, instructions, simulate):
        def armed():
            nonlocal watch, before
            before = self.dpi_sample()
            watch = len(complete_lines(self.log))

        watch, before = 0, None
        self.action(instructions, simulate, 20, armed=armed)
        after = self.dpi_sample(watch)
        start, end, scales = before["window"], after["window"], after["window_scale_events"]
        matched = bool(start and start["monitor"] != target["id"] and end and end["monitor"] == target["id"]
                       and scales and abs(scales[-1] - target["scale"]) < 0.01)
        return matched, {"before": before, **after, "target_scale": target["scale"]}

    def dpi(self):
        self.launch()
        reason, pair = self.output_pair()
        if reason:
            raise Skip(reason)
        start, end = pair
        self.record["outputs"] = [{key: m[key] for key in ("id", "name", "scale")} for m in (start, end)]
        pause(1)
        self.step("before", **self.dpi_sample())
        self.picture("before")

        def move(monitor):
            self.display.gnome.eval(f"global.display.focus_window.move_to_monitor({monitor['id']}); true")

        passed = True
        for target, label in ((end, "other-output"), (start, "back")):
            matched, state = self.move_fixture(target, f"Move the open Rex Ox fixture window to {target['name']} "
                                                f"(scale {target['scale']}). Use the compositor's move-window-to-monitor "
                                                "shortcut or drag a floating window. Leave it focused there.", lambda: move(target))
            self.step(label, **state, status="pass" if matched else "fail")
            self.picture(label)
            passed &= bool(matched)
            if label == "other-output":
                before_grid = None

                def measure_grid():
                    nonlocal before_grid
                    before_grid = self.sample()["grid"]

                self.action("Resize or maximize the fixture window and leave it at a different size. "
                            "Check the ruler and cursor stay aligned.", self.dpi_simulate, 20, armed=measure_grid)
                after_grid = self.sample()["grid"]
                resized = before_grid != after_grid
                self.step("resize", before_grid=before_grid, after_grid=after_grid, status="pass" if resized else "fail")
                passed &= resized
                self.picture("resize")
                self.action("Open and dismiss the command palette (Ctrl+Shift+P, then Escape). Use the pane header "
                            "to split right, then drag one pane by its header.",
                            lambda: self.display.input("ctrl+shift+p", "esc"), 30)
                self.picture("menu-and-drag")
                if not self.dry:
                    visual = self.yes("Did the grid and cursor stay aligned, and did the menu and pane drag work?")
                    self.step("visual", operator_yes=visual)
                    passed &= visual
                else:
                    self.step("visual", status="synthetic-only", reason="no operator review or physical drag")
                passed &= self.paste_check()
        return passed

    def dpi_simulate(self):
        self.display.gnome.eval("global.display.focus_window.maximize(); true")

    def paste_check(self):
        text = "0123456789"

        def simulate():
            self.display.gnome.set_clipboard_text(text)
            self.display.input("ctrl+shift+v")

        self.action(f"In the original pane select only {text} from its ruler text. Copy with Ctrl+Shift+C, "
                    "then paste with Ctrl+Shift+V without changing panes.", simulate, 20,
                    armed=lambda: self.sample("input"))
        data = pty_bytes(self.sample())
        ok = data == text.encode()
        self.step("clipboard", status="pass" if ok else "fail", pty_hex=data.hex())
        self.picture("clipboard")
        return ok

    def ime(self):
        self.launch()
        expected = "日本"
        if not self.dry:
            override = self.ask("Press Enter to use 日本 (Japanese ‘nihon’), or type the expected synthetic commit here.")
            if override:
                expected = override
            if not expected.isprintable() or len(expected) > 32:
                raise ValueError("use at most 32 printable characters of synthetic text")
        self.action("Bring the fixture to the front for the baseline screenshot. Leave the fixture focused.",
                    lambda: None, 6)
        self.picture("before")
        if not self.dry:
            reason, pair = self.output_pair()
            if reason:
                self.step("move-before-composition", status="skipped", reason=reason)
            else:
                target = pair[1]
                on_target, state = self.move_fixture(target, f"Move the fixture to {target['name']} before composing. "
                                                     "Leave it focused there.", lambda: None)
                self.step("move-before-composition", status="pass" if on_target else "fail", **state)
                self.picture("move-before-composition")
        compose_start = 0

        def armed():
            nonlocal compose_start
            self.sample("input")
            compose_start = len(complete_lines(self.log))

        self.action(f"Focus the terminal. Activate your IME. Compose {expected!r} without committing. "
                    "Keep this launcher visible for COMMIT NOW; don't switch back to it.",
                    lambda: self.display.ime_input("nihon"), 18, armed=armed)
        before = pty_bytes(self.sample())
        self.picture("preedit")
        commit_start = len(complete_lines(self.log))
        preedit = ime_events(self.log, compose_start, commit_start)
        self.step("preedit", pty_hex=before.hex(), protocol=preedit)
        print(f"COMMIT NOW: commit {expected!r} once without changing window focus or sending a newline.", flush=True)
        if self.dry:
            self.display.ime_input(expected, commit=True)
            pause(0.75)
        else:
            pause(12)
        data = pty_bytes(self.sample())
        commit = ime_events(self.log, commit_start)
        self.picture("commit")
        visual = True
        if not self.dry:
            visual = self.yes("Was the preedit drawn at the cursor and the candidate UI usable?")
            self.step("preedit", operator_yes=visual)
        ok = (not before and data == expected.encode() and visual
              and bool(preedit["preedit_string"]) and not preedit["commit_string"] and commit["commit_string"] == [expected]
              and self.record["steps"].get("move-before-composition", {}).get("status") != "fail")
        self.step("commit", status="pass" if ok else "fail", expected=expected, pty_hex=data.hex(),
                  pty_text=data.decode(errors="replace"), protocol=commit,
                  input="synthetic compositor text-input" if self.dry else "real IME")
        self.step("notification-activation", status="skipped", reason="desktop session bus is not shared with the fixture")
        return ok

    def keyboard(self):
        self.launch()
        layout = self.ask("Which keyboard layout will you switch to in the fixture?")
        if not layout:
            raise Skip("no keyboard layout selected")
        self.record["layout"] = layout
        ok, attempted = True, False
        for key in ("AltGr", "a dead-key composition"):
            desired = self.ask(f"Type the single synthetic character you can enter with {key} for comparison, "
                               "or press Enter if not configured.")
            if not desired:
                self.step(key, status="skipped", reason="not configured")
                continue
            if len(desired) != 1 or not desired.isprintable():
                raise ValueError("enter one printable character for the key check")
            attempted = True
            self.action(f"Switch to {layout} in the fixture and produce {desired!r} using {key}. Do not press Enter.", lambda: None,
                        armed=lambda: self.sample("input"))
            data = pty_bytes(self.sample())
            self.step(key, status="pass" if data == desired.encode() else "fail", expected=desired, pty_hex=data.hex())
            self.picture(key.replace(" ", "-"))
            ok &= data == desired.encode()
        if not attempted:
            raise Skip("no configured layout keys")
        return ok

    def preflight(self):
        if self.name == "keyboard" and self.dry:
            raise Skip("requires hand-typed input on a physical keyboard")
        if not self.dry and self.name == "swipe-x11" and not self.desktop.native_x11:
            raise Skip("requires native Xorg and a real XI2 touchpad/mouse, not Xwayland")
        if not self.dry and self.name != "swipe-x11" and not self.desktop.native_wayland:
            raise Skip("requires native GNOME or Hyprland on Wayland")
        if not self.dry and self.desktop.name == "gnome" and self.name == "theme":
            raise Skip("the desktop theme check requires Omarchy on Hyprland")
        if not self.dry and self.name == "mixed-dpi" and self.desktop.name != "gnome":
            monitors = self.desktop.monitors()
            reason, _ = monitor_move(monitors, {"monitor": monitors[0]["id"] if monitors else -1})
            if reason in ("one monitor", "no second monitor at a different scale"):
                raise Skip(reason)
        if not self.dry and self.name == "ime":
            if not shutil.which("pgrep"):
                raise Skip("pgrep is required to detect the input method")
            if not (framework := self.desktop.ime()):
                raise Skip("no running fcitx5, fcitx or IBus framework")
            self.record["framework"] = framework
        if not self.dry and self.name == "theme":
            try:
                if not shutil.which("bwrap"):
                    raise ValueError("bubblewrap is required for read-only theme inspection")
                home = self.desktop.home
                self.source = Source(self.desktop.config, home, home / ".local/share/omarchy")
                list(self.source.mounts())
                self.source.name()
                self.source.snapshot()
            except ERRORS as error:
                raise Skip(f"cannot observe the desktop theme safely: {error}") from error

    def run(self):
        self.preflight()
        if not self.dry:
            self.ask(f"Press Enter to start {self.name} with a new, private Rex fixture.")
        tmp = Path(tempfile.mkdtemp(prefix=CHECK_PREFIX, dir=self.desktop.scratch))
        old_tmp = os.environ.get("TMPDIR")
        os.environ["TMPDIR"] = str(tmp)
        self.lab = lab = OwnedLab()
        try:
            prepare_private_directory(lab.dir)
            lab.make()
            if self.dry and self.name == "theme":
                self.fixture_theme = FixtureTheme(lab.dir / "fixture-desktop")
                self.source = self.fixture_theme.source
            self.display = self.desktop.display(lab, self.name)
            try:
                self.env = self.display.start()
                server_start(lab, str(self.args.rex))
                command(*rex_command(lab, ["new", SESSION, "--cwd", str(lab.home), "--shell", "none", "--",
                                           sys.executable, "-I", "-B",
                                           str(HERE / "pane.py"), str(lab.dir), "pane"]), env=lab.env(), timeout=15)
                operation = {"swipe-wayland": self.swipe, "swipe-x11": self.swipe, "theme": self.theme,
                             "mixed-dpi": self.dpi, "ime": self.ime, "palette": self.palette,
                             "keyboard": self.keyboard}
                passed = operation[self.name]()
            finally:
                lab.close()
            checkpoint()
            return passed
        finally:
            if old_tmp is None:
                os.environ.pop("TMPDIR", None)
            else:
                os.environ["TMPDIR"] = old_tmp
            if not lab.children and not lab.leftovers():
                shutil.rmtree(tmp)
            else:
                self.record["leftovers"] = str(tmp)


class FixtureTheme:
    def __init__(self, root):
        config = root / ".config"
        ghostty = config / "ghostty"
        ghostty.mkdir(parents=True)
        self.profile = config / "omarchy"
        (self.profile / "current").mkdir(parents=True)
        for name, fg, bg in (("starting", "edcfb3", "172a39"), ("alternate", "d5eab8", "402732")):
            path = self.profile / "themes" / name
            path.mkdir(parents=True)
            (path / "ghostty.conf").write_text(f"background = #{bg}\nforeground = #{fg}\n")
        (ghostty / "config.ghostty").write_text("config-file = ../omarchy/current/theme/ghostty.conf\n")
        self.source = Source(config, root, root / "unused")
        self.switch("starting")

    def switch(self, name):
        pending = self.source.current.with_name("next-theme")
        pending.symlink_to(f"../themes/{name}", target_is_directory=True)
        pending.replace(self.source.current)


def executable(path):
    path = path.expanduser().resolve()
    if not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f"missing executable: {path}")
    return path


def kit_directories(root, out, scratch):
    homes = {Path.home(), Path(pwd.getpwuid(os.getuid()).pw_dir)}
    protected = {Path(p) for p in ("/tmp", "/run", "/var/lib/flatpak", "/var/lib/systemd", "/etc")}
    for home in homes:
        protected.update(home / p for p in (".config", ".local/bin", ".local/share/flatpak", ".local/share/systemd", ".local/share/dconf"))
    if cfg := os.environ.get("XDG_CONFIG_HOME"):
        protected.add(Path(cfg))
    if data := os.environ.get("XDG_DATA_HOME"):
        protected.update(Path(data) / p for p in ("flatpak", "systemd", "dconf"))
    if flatpak := os.environ.get("FLATPAK_USER_DIR"):
        protected.add(Path(flatpak))
    protected = {candidate for p in protected for candidate in (p.absolute(), p.resolve())}

    def check_protected(path):
        if any(path.is_relative_to(p) for p in protected):
            raise ValueError(f"{path}: choose a private path outside /tmp and the installed desktop profiles")

    check_protected(root)
    directories = []
    for path in (out, scratch):
        path = Path(os.path.abspath(path.expanduser()))
        resolved = path.resolve()
        if not path.is_relative_to(root) or path == root or resolved != path:
            raise ValueError(f"{path}: choose a real subdirectory inside the kit at {root}")
        check_protected(resolved)
        directories.append(resolved)
    out, scratch = directories
    if out.is_relative_to(scratch) or scratch.is_relative_to(out):
        raise ValueError("results and scratch cannot overlap")
    for path in (root, out, scratch):
        prepare_private_directory(path)
    if any(p.stat().st_mode & 0o077 for p in (out, scratch)):
        raise ValueError("results and scratch directories must be private (mode 0700)")
    return out, scratch


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gui", type=Path, default=HERE / "bin/rex-gui")
    parser.add_argument("--rex", type=Path, required=True, help="path to a dedicated lab server, not the installed Rex")
    parser.add_argument("--revision", type=int, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1),
                        metavar=f"{API_MIN_REVISION}..{API_MAX_REVISION}")
    parser.add_argument("--out", type=Path, default=HERE / "results", help="private results directory; reuse it to resume")
    parser.add_argument("--scratch", type=Path, default=SCRATCH, help="private scratch subdirectory of the kit")
    parser.add_argument("--dry-run", action="store_true", help="private displays, synthetic input and theme fixture only")
    parser.add_argument("--only", choices=CHECKS, action="append", help="limit checks (repeat to select multiple)")
    parser.add_argument("--retry", choices=CHECKS, action="append", default=[], help="rerun a finished check")
    args = parser.parse_args()
    install()
    checkpoint()
    if not args.dry_run and not sys.stdin.isatty():
        raise ValueError("run the hardware kit from a terminal on the desktop being tested")
    require_socket_room(args.scratch.expanduser().resolve())
    args.gui, args.rex = executable(args.gui), executable(args.rex)
    if is_installed_rex(args.rex):
        raise ValueError("use a dedicated lab fixture, never the installed Rex executable")
    args.out, args.scratch = kit_directories(HERE, args.out, args.scratch)
    desktop = Desktop(args.dry_run, args.scratch)
    with os.fdopen(os.open(HERE / ".hardware.lock", os.O_CREAT | os.O_NOFOLLOW | os.O_WRONLY, 0o600), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        def digest(path):
            with path.open("rb") as stream:
                return hashlib.file_digest(stream, "sha256").hexdigest()

        with tempfile.TemporaryDirectory(prefix="v-", dir=args.scratch) as home:
            version_env = OwnedLab.inherited_env() | {"HOME": home, "TMPDIR": home}
            identity = {"mode": "synthetic" if args.dry_run else "physical", "desktop": desktop.identity(),
                        "gui": command(args.gui, "--version", env=version_env), "gui_sha256": digest(args.gui),
                        "rex": command(args.rex, "version", env=version_env), "rex_sha256": digest(args.rex), "api_cap": args.revision}
        results = Results(args.out / "results.json", identity)
        print("Rex Ox hardware qualification (guided checks). Seven checks: Wayland swipe, native X11 swipe, "
              "desktop theme, private terminal palette, mixed DPI, IME and keyboard layouts. Type s to skip a check. Ctrl-C stops safely; "
              "rerun the same command to resume. The theme check asks you to switch and switch back yourself.", flush=True)
        print(f"Results and screenshots: {args.out}", flush=True)
        for name in CHECKS:
            checkpoint()
            old = results.checks.get(name, {}).get("status")
            if (args.only and name not in args.only) or (old in ("pass", "fail", "skipped", "unobserved") and name not in args.retry):
                continue
            previous = results.checks.get(name, {})
            steps = previous.get("steps", {})
            if name == "theme" and not args.dry_run and steps.get("return", {}).get("status") in ("unverified", "fail"):
                original = previous["original"]
                source = Source(desktop.config, desktop.home, desktop.home / ".local/share/omarchy")
                try:
                    returned = source.name() == original and same_source(steps["source-before"], source.snapshot())
                except (OSError, ValueError):
                    returned = False
                if not returned:
                    print(f"Theme check still needs the recorded starting theme {original!r}. "
                          "Return to it using Omarchy's menu before retrying.", file=sys.stderr)
                    continue
            record = results.begin(name)
            print(f"\n== {name} ==", flush=True)
            try:
                passed = Check(args, desktop, name, results, record).run()
                missing_evidence = any("screenshot_error" in step for step in record["steps"].values())
                unobserved = any(step.get("status") == "unobserved" for step in record["steps"].values())
                record.update(status="fail" if missing_evidence or not passed else "unobserved" if unobserved else "pass")
                if missing_evidence:
                    record["reason"] = "one or more screenshots were not captured"
            except Skip as skip:
                record.update(status="skipped", reason=str(skip))
            except KeyboardInterrupt:
                if name == "theme" and not args.dry_run and record["steps"].get("return", {}).get("status") == "unverified":
                    print(f"Return to {record['original']!r} using Omarchy's theme menu.", file=sys.stderr)
                record.update(status="interrupted", reason="stopped; rerun to resume this check")
                results.flush()
                raise
            except ERRORS as error:
                record.update(status="fail", reason=str(error))
            results.flush()
            print(f"{name}: {record['status']} {record.get('reason', '')}", flush=True)
            if record.get("leftovers"):
                print("Stopping: inspect lab teardown before continuing.", file=sys.stderr)
                return 1
            checkpoint()
        return int(any(row["status"] in ("fail", "unobserved", "interrupted") for row in results.checks.values()))


if __name__ == "__main__":
    try:
        result = main()
    except KeyboardInterrupt:
        print("Stopped. Check the results directory, then rerun to resume.", file=sys.stderr)
        sys.exit(130)
    except SystemExit:
        raise
    except ERRORS as error:
        print(f"Hardware kit: {error}", file=sys.stderr)
        sys.exit(1)
    else:
        sys.exit(result)
