"""Shared samples and worker receipts for the terminal benchmark."""

import json
import math
import os
import statistics
import time
from pathlib import Path

TICKS_PER_SECOND = os.sysconf("SC_CLK_TCK")


class BenchError(RuntimeError):
    pass


def idle_process_sample(pid):
    start = time.monotonic_ns()
    proc = Path(f"/proc/{pid}")
    stat = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    rss = next((int(line.split()[1]) for line in (proc / "status").read_text().splitlines()
                if line.startswith("VmRSS:")), None)
    if rss is None:
        raise BenchError("rex-gui VmRSS is unavailable")
    return (start + time.monotonic_ns()) // 2, int(stat[11]) + int(stat[12]), rss


def summary(values):
    ordered = sorted(values)
    return {"p50": statistics.median(ordered), "p95": ordered[math.ceil(len(ordered) * 0.95) - 1],
            "max": ordered[-1]}


def read_worker_reports(lab, job, kind, panes, child):
    paths = [job / f"{kind}-{i}" for i in range(panes)]
    lab.wait(lambda: all(p.is_file() for p in paths), 10, f"{kind} reports from all {panes} panes", child)
    return [json.loads(p.read_text()) for p in paths]
