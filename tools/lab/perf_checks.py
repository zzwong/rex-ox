"""Proof and count-only reporting for the lab performance trials."""

import os
import re
import statistics
from pathlib import Path

from terminal_workload import marker
from tui import grid_text


class PerfError(RuntimeError):
    """A safe diagnostic; never include a client log, grid or server reply."""


def require(ok, message):
    if not ok:
        raise PerfError(message)


def elapsed(start, end):
    require(end is not None and end > start, "No fresh result appeared after the action.")
    return (end - start) / 1e6


def markers_visible(grid, tokens):
    text = "\n".join(grid_text(grid))
    return all(re.search(rf"(?<![A-Za-z0-9]){marker(t).decode()}(?![A-Za-z0-9])", text) for t in tokens)


def committed(grid):
    return grid.get("alternate") is True and "sync" not in grid.get("modes", ())


def fresh_grid(grid, tokens, observed, after):
    return observed if observed > after and committed(grid) and markers_visible(grid, tokens) else None


def scene_with_markers(events, tokens, after):
    events.read()
    frames = {t for t in events.frames if t > after}
    for token in tokens:
        frames.intersection_update(events.marker_history.get(marker(token), ()))
    return min(frames, default=None) if tokens else None


def input_proof(sent, token, receipt, after, painted):
    require(marker(token) not in sent and len(sent) == 1, "The input could be mistaken for the test response.")
    require(receipt is not None and receipt[0] == len(sent) and after < receipt[1] <= painted,
            "The test pane did not confirm fresh input.")


def same_process(pid, binary):
    try:
        return (Path("/proc") / str(pid) / "exe").samefile(binary)
    except FileNotFoundError:
        return False


def residency(pid, binary):
    require(same_process(pid, binary), "The process was not the selected client. Check the executable path.")
    proc = Path("/proc") / str(pid)

    def numbers(name):
        return {cells[0].rstrip(":"): int(cells[1]) for line in (proc / name).read_text().splitlines()
                if len(cells := line.split()) > 1 and cells[1].isdigit()}

    smaps, status = numbers("smaps_rollup"), numbers("status")
    stat = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    return {"rss_kib": smaps["Rss"], "pss_kib": smaps["Pss"], "anonymous_kib": smaps["Anonymous"],
            "hwm_kib": status["VmHWM"], "threads": status["Threads"], "minor_faults": int(stat[7]),
            "major_faults": int(stat[9])}


def load():
    return {"load_average": os.getloadavg(), "uptime_s": float(Path("/proc/uptime").read_text().split()[0])}


def quartiles(values):
    values = list(values)
    q1, _, q3 = statistics.quantiles(values, n=4, method="inclusive") if len(values) > 1 else values * 3
    return {"n": len(values), "median": statistics.median(values), "q1": q1, "q3": q3, "iqr": q3 - q1}


def validate_run(expected, observed, clean):
    require(clean, "Could not confirm teardown. Inspect the test directory before trying again.")
    require(observed == expected, "The comparison is incomplete. Do not use these results.")
