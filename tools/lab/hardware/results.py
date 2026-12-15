"""Checkpoint format and readers for the existing lab observation hooks."""

import json
import os
import re
import tempfile
from pathlib import Path

CHECKS = ("swipe-wayland", "swipe-x11", "theme", "palette", "mixed-dpi", "ime", "keyboard")
SCHEMA = 4
SIDEBAR = "sidebar-new-session"


def save(path, value):
    stream = tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False)
    pending = Path(stream.name)
    try:
        with stream:
            json.dump(value, stream, indent=2, ensure_ascii=False)
            stream.write("\n")
        pending.replace(path)
    finally:
        pending.unlink(missing_ok=True)


class Results:
    def __init__(self, path, identity):
        self.path = path
        self.data = {"schema": SCHEMA, "run": identity, "checks": {}}
        if path.exists() or path.is_symlink():
            with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)) as stream:
                self.data = json.load(stream)
            if self.data.get("schema") != SCHEMA or self.data.get("run") != identity:
                raise ValueError("Results are from another kit or desktop. Choose a new --out directory.")
        self.checks = self.data["checks"]
        self.flush()

    def flush(self):
        save(self.path, self.data)

    def begin(self, name):
        old = self.checks.get(name, {})
        self.checks[name] = {"status": "in-progress", "attempt": old.get("attempt", 0) + 1, "steps": {}}
        self.flush()
        return self.checks[name]


def complete_lines(path):
    try:
        return path.read_bytes().split(b"\n")[:-1]
    except FileNotFoundError:
        return []


def sidebar_events(path):
    """Ignore rectangle changes while the control stays drawn, not hide/show events."""
    states = []
    for line in complete_lines(path):
        entry = json.loads(line)
        if entry.get("id") != SIDEBAR:
            continue
        present = not entry.get("gone", False)
        if present and (type(entry.get("w")) is not int or entry["w"] <= 0):
            raise ValueError("sidebar probe did not report a rectangle")
        if not states or states[-1] != present:
            states.append(present)
    return states


def workspace_surface(lines):
    surfaces = {}
    for line in lines:
        if m := re.search(rb"\.get_xdg_surface\(new id xdg_surface[@#](\d+), wl_surface[@#](\d+)\)", line):
            surfaces[m[1]] = m[2]
        if m := re.search(rb"\bxdg_surface[@#](\d+)\.get_toplevel\(", line):
            return surfaces.get(m[1])
    return None


def wayland_outputs(path):
    """Use only the fixture's own connection. A spanning surface has no unique output."""
    lines = complete_lines(path)
    surface = workspace_surface(lines)
    names, entered = {}, set()
    for line in lines:
        if m := re.search(rb'\bwl_output[@#](\d+)\.name\("([^"]+)"\)', line):
            names[int(m[1])] = m[2].decode(errors="replace")
        elif m := re.search(rb"\bwl_surface[@#](\d+)\.(enter|leave)\(wl_output[@#](\d+)\)", line):
            if m[1] == surface:
                output = int(m[3])
                if m[2] == b"enter":
                    entered.add(output)
                else:
                    entered.discard(output)
        elif m := re.search(rb"\bwl_output[@#](\d+)\.release\(", line):
            names.pop(int(m[1]), None)
            entered.discard(int(m[1]))
    return names, entered


def scale_events(path, since=0):
    lines = complete_lines(path)
    surface = workspace_surface(lines)
    if surface is None:
        return []
    fractional = next((m[1] for line in lines if (m := re.search(
        rb"\.get_fractional_scale\(new id wp_fractional_scale_v1[@#](\d+), wl_surface[@#]" + surface + rb"\)", line))), None)
    pattern = (rb"\bwp_fractional_scale_v1[@#]" + fractional + rb"\.preferred_scale\((\d+)\)" if fractional else
               rb"\bwl_surface[@#]" + surface + rb"\.set_buffer_scale\((\d+)\)")
    return [int(m[1]) / (120 if fractional else 1) for line in lines[since:] if (m := re.search(pattern, line))]


def ime_events(path, since=0, until=None):
    result = {"preedit_string": [], "commit_string": []}
    lines = complete_lines(path)
    surface = workspace_surface(lines)
    focused = set()
    for i, line in enumerate(lines[:until]):
        m = re.search(rb"\bzwp_text_input_v3[@#](\d+)\.(\w+)\((.*)\)", line)
        if not m:
            continue
        obj, kind, args = m.groups()
        kind = kind.decode()
        if kind in ("enter", "leave"):
            target = re.fullmatch(rb"wl_surface[@#](\d+)", args)
            if kind == "enter" and target and target[1] == surface:
                focused.add(obj)
            else:
                focused.discard(obj)
        elif i >= since and obj in focused and kind in result and (value := re.match(rb'"(.+)"(?:, |$)', args)):
            result[kind].append(value[1].decode(errors="replace"))
    return result


def monitor_move(monitors, window):
    enabled = [m for m in monitors if not m.get("disabled") and m.get("mirrorOf") in ("none", None, "")]
    if len(enabled) < 2:
        return "one monitor", None
    start = next((m for m in enabled if window and m["id"] == window["monitor"]), None)
    if start is None:
        return "workspace output was not found", None
    for end in enabled:
        if abs(start["scale"] - end["scale"]) > 0.001:
            return None, (start, end)
    return "no second monitor at a different scale", None


def pty_bytes(sample):
    if type(sample.get("count")) is not int or not isinstance(sample.get("hex"), str):
        raise ValueError("invalid PTY byte record")
    data = bytes.fromhex(sample["hex"])
    if len(data) != sample["count"]:
        raise ValueError("PTY fixture byte budget exceeded")
    return data


def horizontal_reports(data):
    if not data:
        return False
    reports = list(re.finditer(rb"\x1b\[<(\d+);[1-9]\d*;[1-9]\d*M", data))
    # Modifiers are flags 4, 8 and 16 in SGR mouse reports.
    return (b"".join(m[0] for m in reports) == data and
            all(int(m[1]) & ~28 in (66, 67) for m in reports))


def sample_path(directory, attempt, name):
    return Path(directory) / f"{attempt:02d}-{name}.png"
