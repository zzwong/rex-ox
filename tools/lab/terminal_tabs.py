"""Large-session workloads for terminal_bench.py, one terminal per tab."""

import json
import os
import re
import signal
import time
from dataclasses import dataclass
from pathlib import Path

from ownership_probe import View
from terminal_metrics import TICKS_PER_SECOND, idle_process_sample, read_worker_reports, summary
from terminal_workload import KEY, marker
from xtest import CHORD_PAUSE_MS


def owner_map(lab, sid):
    reply = lab.rex("api", "call", "session.view", json.dumps({"session_id": sid}))
    return View.from_reply(json.loads(reply), sid).owners


def route(count):
    # Exercise a numbered jump first, then visit every tab in order.
    if count >= 8:
        yield 7, ("ctrl", "shift", "8")
        yield 0, ("ctrl", "shift", "1")
    for tab in range(1, count):
        yield tab, ("ctrl", "pagedown")
    if count > 1:
        yield 0, ("ctrl", "shift", "1")
        yield 1, ("ctrl", "pagedown")
        yield 0, ("ctrl", "pageup")


def wire_stats(log, pid):
    # A stream can open or close between the sample and the driver reading it.
    counters = list(re.finditer(r" traffic (\d+) (\d+) (\d+)$", log, re.M))
    if not counters:
        raise ValueError("missing relay traffic counters")
    stamp, up, down = map(int, counters[-1].groups())
    log = log[:counters[-1].start()]
    closed = set(re.findall(r" conn (\d+) data closed$", log, re.M))
    live = set(re.findall(rf" conn (\d+) data down perf data welcome peer=pid:{pid}$", log, re.M)) - closed
    pins = re.findall(rf" control down perf welcome r(\d+) client=\w+ peer=pid:{pid}$", log, re.M)
    if len(pins) != 1 or not live:
        raise ValueError("expected one GUI control welcome and live terminal data")
    return {"at_ns": stamp, "api_revision": int(pins[0]), "streams": len(live), "up": up, "down": down}


def sample(lab, child, offset):
    log = lab.dir / "logs/relay.log"
    relay = lab.children["relay"]
    with log.open() as stream:
        stream.seek(0, 2)
        lab.check_process(relay, "relay byte counters")
        os.kill(relay.pid, signal.SIGUSR1)
        lab.wait(lambda: any(" traffic " in line for line in stream), 5, "relay byte counters", relay)
        stream.seek(offset)
        return wire_stats(stream.read(), child.pid)


@dataclass
class Fixture:
    job: Path
    sid: str
    blocks: list
    owners: dict
    ready: list
    done: list
    replies: list
    offset: int

    def check_hidden(self, lab):
        now = owner_map(lab, self.sid)
        if set(self.blocks) != now.keys() or self.owners.keys() != now.keys():
            raise ValueError("session pane identities changed")
        if any(now[b] != self.owners[b] for b in self.blocks[1:]):
            raise ValueError("hidden terminal ownership changed")


def interval(before, after):
    seconds = (after["at_ns"] - before["at_ns"]) / 1e9
    return {"seconds": seconds, "cpu_pct": (after["cpu_s"] - before["cpu_s"]) * 100 / seconds,
            "bytes": sum(after[k] - before[k] for k in ("up", "down"))}


def destination_paint(events, tab, ready, done, start):
    final = events.painted_after([done], start)
    history = events.marker_history.get(marker(ready), ())
    if any(ts >= start and (not final or ts <= final[0]) for ts in history):
        raise ValueError(f"stale destination paint in tab {tab + 1}")
    return final[0] if final else None


def switch_summary(samples):
    groups = {}
    for sample in samples:
        distance = "adjacent" if sample["distance"] == 1 else "distant"
        name = f"{sample['visit']}_{distance}"
        groups.setdefault(name, []).append(sample["ms"])
    return {name: {"count": len(times), **summary(times)} for name, times in groups.items()}


def measure_tabs(lab, args, fixture, child, display, events, launch):
    job, ready, done = fixture.job, fixture.ready, fixture.done
    count = len(fixture.blocks)
    keys = [0] * count
    checkpoints = {}

    def checkpoint(name):
        wire = sample(lab, child, fixture.offset)
        _, ticks, rss = idle_process_sample(child.pid)
        checkpoints[name] = {**wire, "cpu_s": ticks / TICKS_PER_SECOND, "rss_kib": rss}

    def paint(token, since, description):
        return lab.wait(lambda: events.painted_after([token], since), min(10, args.timeout), description, child)[0]

    def key(tab):
        token = fixture.replies[tab] + keys[tab]
        keys[tab] += 1
        start = display.tap(KEY)
        lab.wait(lambda: events.read().keys and events.keys[-1] >= start, min(10, args.timeout),
                 f"GUI key handler in tab {tab + 1}", child)
        end = paint(token, start, f"key reply in tab {tab + 1}")
        if events.keys[-1] > end:
            raise ValueError(f"reply preceded GUI key handler in tab {tab + 1}")
        return start, end

    initial = paint(ready[0], launch, "first visible tab marker")
    injected, reply = key(0)
    checkpoint("startup")
    time.sleep(0.5)
    checkpoint("settled")
    for _ in range(args.idle_seconds):
        time.sleep(1)
        lab.check_process(child, "idle sample")
    checkpoint("idle")
    fixture.check_hidden(lab)

    def probes():
        values = []
        for _ in range(args.key_samples):
            time.sleep(0.12)
            start, end = key(0)
            values.append((end - start) / 1e6)
        return values

    idle = probes()
    checkpoint("before_load")
    hidden = range(1, count)
    if args.busy_tabs == "last":
        hidden = hidden[-1:]
        (job / f"start-{count - 1}").touch()
    else:
        (job / "start").touch()
    time.sleep(0.25)
    busy = probes() if count > 1 else []
    (job / "stop").touch()
    reports = read_worker_reports(lab, job, "done", count, child)
    paint(done[0], reply, "final foreground output")
    checkpoint("after_load")
    if [i for i, r in enumerate(reports) if r["bytes"]] != list(hidden):
        raise ValueError("unexpected set of terminals generating background output")
    fixture.check_hidden(lab)

    pre_switch_ms = 0 if args.rapid_switches else 120
    samples = []
    seen = {0}
    current = 0
    for tab, chord in route(count):
        # Separate the previous probe from the next measured shortcut.
        if pre_switch_ms:
            time.sleep(pre_switch_ms / 1000)
        start = display.timed_chord(*chord)
        end = lab.wait(lambda: destination_paint(events, tab, ready[tab], done[tab], start),
                       min(10, args.timeout), f"final output in tab {tab + 1}", child)
        samples.append({"tab": tab + 1, "visit": "revisit" if tab in seen else "first",
                        "distance": abs(current - tab), "ms": (end - start) / 1e6})
        if tab not in seen:
            key(tab)
        seen.add(tab)
        current = tab
    checkpoint("sweep")
    time.sleep(0.5)
    checkpoint("final")
    (job / "finish").touch()
    receipts = read_worker_reports(lab, job, "keys", count, child)
    if keys != [r["keys"] for r in receipts] or len(seen) != count:
        raise ValueError("wrong input counts or unvisited tabs")
    changes = {"idle": interval(checkpoints["settled"], checkpoints["idle"]),
               "background": interval(checkpoints["before_load"], checkpoints["after_load"]),
               "sweep": interval(checkpoints["after_load"], checkpoints["sweep"])}
    return {"tabs": count, "tab_cache": args.tab_cache, "intervals": changes,
            "idle_samples_ms": idle, "busy_samples_ms": busy,
            "launch_to_content_ms": (initial - launch) / 1e6,
            "launch_to_reply_ms": (reply - launch) / 1e6, "first_key_ms": (reply - injected) / 1e6,
            "key_idle_ms": summary(idle), "key_busy_ms": summary(busy) if busy else None,
            "busy_tabs": args.busy_tabs, "background_writers": len(hidden),
            "pre_switch_pause_ms": pre_switch_ms,
            "post_chord_pause_ms": CHORD_PAUSE_MS if args.backend == "x11" else 0,
            "background_bytes_per_s": sum(reports[i]["bytes"] / reports[i]["seconds"] for i in hidden),
            "checkpoints": checkpoints, "switches": samples, "switch_ms": switch_summary(samples),
            "receipts": receipts}
