#!/usr/bin/env -S python3 -I
"""Summarize paired terminal_bench.py JSONL reports offline. Each file is a separate series."""

import argparse
import itertools
import json
import math
import re
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from terminal_keys import PROBES  # noqa: E402
from terminal_metrics import summary  # noqa: E402
from terminal_tabs import route  # noqa: E402
from terminal_workload import BURST_CASES, CASES  # noqa: E402

KEY_CASES = ("key-idle", "key-busy")
ROLES = ("baseline", "candidate")
INVALID = (KeyError, TypeError, IndexError, AttributeError, ValueError, OverflowError)


class Invalid(ValueError):
    """Only fixed diagnostic text is safe to share."""


def check(condition, message="missing or invalid metadata"):
    if not condition:
        raise Invalid(message)


def count(n):
    check(type(n) is int and n > 0)
    return n


def number(n):
    check(type(n) in (int, float) and math.isfinite(n) and n >= 0, "invalid measurement")
    return n


def grid(cells, n):
    check(len(cells) == n, "wrong pane grid count")
    return ",".join(f"{count(c)}x{count(r)}" for c, r in cells)


def settings(run, trial):
    case, panes = trial["case"], trial["panes"]
    config = []
    if run["vulkan"] == "system-selection":
        proofs = [s.get("gpu_proof") for s in trial["samples"]] if case == "startup" else [trial.get("gpu_proof")]
        for proof in proofs:
            check(proof and proof.get("driver") == "amdgpu" and number(proof.get("gfx_delta_ns", 0)) > 0
                  and re.fullmatch(r"/dev/dri/renderD[0-9]+", proof.get("render_node", ""))
                  and re.fullmatch(r"(libvulkan_radeon|(?:lib)?amdvlk(?:32|64))\.so(?:\.[0-9.]+)?",
                                   proof.get("vulkan_icd", "")), "missing or invalid GPU proof")
        # Compare the device and ICD privately, even for startup's multiple launches.
        check(all((p["render_node"], p["vulkan_icd"]) == (proofs[0]["render_node"], proofs[0]["vulkan_icd"])
                  for p in proofs), "mixed GPU proofs")
        device = proofs[0]["render_node"], proofs[0]["vulkan_icd"]
    else:
        device = None

    if case == "large-session":
        receipts = [r["grid"] for r in trial["receipts"]]
        config.append("grids=" + grid(receipts, trial["tabs"]))
        revisions = {count(c["api_revision"]) for c in trial["checkpoints"].values()}
        check(len(revisions) == 1, "missing or mixed negotiated API")
        config.append(f"API=r{revisions.pop()}")
        check(trial["tab_cache"] in ("shared", "fresh") and trial["busy_tabs"] in ("last", "all"))
        config.extend([f"cache={trial['tab_cache']}", f"busy={trial['busy_tabs']}",
                       f"pre_switch_ms={number(trial['pre_switch_pause_ms'])}",
                       f"post_chord_ms={number(trial['post_chord_pause_ms'])}"])
    elif "pane_grids" not in trial:
        check(case in ("startup", "tab-switch", "session-switch"), "missing pane grids")
        config.append("grids=unrecorded")
    else:
        def dimensions(items):
            return grid([(p["cols"], p["rows"]) for p in items], panes)

        config.append("grids=" + dimensions(trial["pane_grids"]))
        if case == "key-busy":
            config.append("redraw=" + dimensions(trial["redraw_grids_per_pane"]))
            changes = trial["redraw_grid_changes_per_pane"]
            check(len(changes) == panes and all(type(n) is int and n >= 0 for n in changes),
                  "invalid redraw grid change counts")
            config.append("grid_changes=" + ",".join(map(str, changes)))
        if case == "resize":
            for direction in ("smaller", "full"):
                actual = {dimensions(s["pane_grids"]) for s in trial["samples"] if s["direction"] == direction}
                check(len(actual) == 1, "missing or varying resize grids")
                config.append(direction + "=" + actual.pop())
    return " ".join(config), device


def measurements(run, trial):
    case = trial["case"]
    values = {}

    def add(name, samples):
        values[name] = [number(v) for v in samples]
        check(values[name], "empty samples")

    def phases(samples):
        for phase in ("feed", "refresh", "paint"):
            add(f"{phase}_ms_per_frame_p50", (s["phase_ms_per_frame"][phase]["p50"] for s in samples))

    if case in KEY_CASES:
        keys = trial["key_samples"]
        check(len(keys) == run["key_samples"], "incomplete key samples")
        check(all(("condition" in k) == bool(run.get("key_controls")) for k in keys),
              "missing or unexpected key control metadata")
        groups = (("all", keys), ("first", keys[:1]), ("later", keys[1:]))
        if run.get("key_controls"):
            check(tuple(s["condition"] for s in keys) == PROBES, "wrong key control order")
            check(all(number(s["read_to_write_ms"]) <= number(s["pty_to_paint_ms"]) for s in keys),
                  "worker write follows matching paint")
            groups = [(s["condition"], [s]) for s in keys]
        for group, samples in groups:
            if run.get("key_controls"):
                for name in ("pre_handler_frames", "read_to_write_ms"):
                    add(f"{group} {name}", (s[name] for s in samples))
            for name in ("inject_to_paint_ms", "inject_to_handler_ms", "handler_to_pty_ms", "pty_to_paint_ms",
                         "inject_to_frame_ms", "frame_to_paint_ms"):
                add(f"{group} {name}", (s[name] for s in samples))
        if "target_rtt_ms" in trial:
            add("relay_rtt_ms", (s["relay_rtt_ms"] for s in keys))
    elif case == "startup":
        check(len(trial["samples"]) == 2 * run["startup_pairs"], "incomplete startup launches")
        for cache in ("cold", "warm"):
            launches = [s for s in trial["samples"] if s["cache"] == cache]
            check([s["pair"] for s in launches] == list(range(1, len(launches) + 1))
                  and len(launches) == run["startup_pairs"],
                  "incomplete startup launches")
            for name in ("launch_to_content_ms", "launch_to_frame_ms"):
                add(f"{cache} {name}", (s[name] for s in launches))
            add(f"{cache} frame_to_content_ms", (s["launch_to_content_ms"] - s["launch_to_frame_ms"] for s in launches))
            if any("frames_through_content" in s for s in launches):
                add(f"{cache} frames_through_content", (s["frames_through_content"] for s in launches))
            if any("through_content_ms" in s for s in launches):
                for phase in ("feed", "refresh", "paint"):
                    add(f"{cache} {phase}_through_content_ms", (s["through_content_ms"][phase] for s in launches))
    elif case == "large-session":
        for name in ("launch_to_reply_ms", "launch_to_content_ms", "first_key_ms"):
            add(name, [trial[name]])
        for load in (("idle", "busy") if trial["tabs"] > 1 else ("idle",)):
            samples = trial[load + "_samples_ms"]
            check(len(samples) == run["key_samples"], "incomplete tab key samples")
            add(f"{load} key_ms", samples)
        seen = {0}
        current = 0
        expected = []
        for tab, _ in route(trial["tabs"]):
            expected.append((tab + 1, "revisit" if tab in seen else "first", abs(current - tab)))
            seen.add(tab)
            current = tab
        actual = [(count(s["tab"]), s["visit"], count(s["distance"])) for s in trial["switches"]]
        check(actual == expected, "invalid tab switch route")
        for visit, distance in itertools.product(("first", "revisit"), ("adjacent", "distant")):
            samples = [s["ms"] for s in trial["switches"] if s["visit"] == visit
                       and (s["distance"] == 1) == (distance == "adjacent")]
            if samples:
                add(f"{visit} {distance} switch_ms", samples)
    elif case in ("resize", "tab-switch", "session-switch", "reconnect", *BURST_CASES):
        samples = trial["samples"]
        check(len(samples) == run["action_samples"], "incomplete action samples")
        if case == "resize":
            for direction in ("smaller", "full"):
                add(f"{direction} latency_ms", (s["latency_ms"] for s in samples if s["direction"] == direction))
        else:
            add("latency_ms", (s["latency_ms"] for s in samples))
        if case == "reconnect":
            add("cut_to_restart_ms", (s["cut_to_restart_ms"] for s in samples))
        if case in BURST_CASES:
            phases(samples)
    else:
        if case in ("redraw", "seq", "ansi"):
            check(len(trial["pane_complete_ms"]) == trial["panes"], "incomplete pane samples")
            add("release_to_last_paint_ms", [max(map(number, trial["pane_complete_ms"]))])
        if case == "idle":
            add("rss_kib", (s["rss_kib"] for s in trial["idle_samples"]))
        add("seconds", [trial["seconds"]])
        add("stage_paints_per_s", [trial["fps"]])
        add("gui_cpu_pct", [trial["gui_cpu_pct"]])
        if trial.get("frames") != 0:
            phases([trial])
    return values


def describe(runs):
    samples = list(itertools.chain.from_iterable(runs))
    stats = summary(samples)
    centers = list(map(median, runs))
    return (f"n={len(samples)} p50={stats['p50']:.2f} p95={stats['p95']:.2f} max={stats['max']:.2f} "
            f"run range={min(centers):.2f}..{max(centers):.2f}")


def report(pairs):
    pairs.sort()
    print("  Repeat and order:", " ".join(f"{rep}={order}" for rep, order, _, _ in pairs))
    metrics = dict.fromkeys(name for _, _, b, c in pairs for name in (*b, *c))
    for name in metrics:
        if any(name not in b or name not in c for _, _, b, c in pairs):
            print(f"  {name} unavailable across all pairs (no stage paints in at least one trial).")
            continue
        base = [b[name] for _, _, b, _ in pairs]
        candidate = [c[name] for _, _, _, c in pairs]
        delta = [median(c) - median(b) for b, c in zip(base, candidate)]
        print(f"  {name}")
        for role, runs in zip(ROLES, (base, candidate)):
            print(f"    {role:9} {describe(runs)}")
        print("    Run medians B/C (C-B):", " ".join(
            f"{median(b):.2f}/{median(c):.2f} ({d:+.2f})" for b, c, d in zip(base, candidate, delta)))
        print(f"    Pairs={len(delta)} lower={sum(d < 0 for d in delta)} equal={delta.count(0)} "
              f"higher={sum(d > 0 for d in delta)} median difference={median(delta):+.2f}")
        for order in ("BC", "CB"):
            subset = [d for d, pair in zip(delta, pairs) if pair[1] == order]
            if subset:
                print(f"    {order} pairs={len(subset)} median difference={median(subset):+.2f}")
        if name.endswith(" inject_to_paint_ms"):
            print("    Keys above 20 ms per run B/C:", " ".join(
                f"{sum(k > 20 for k in b)}/{sum(k > 20 for k in c)}" for b, c in zip(base, candidate)))


def header(run):
    check(run["kind"] == "run" and run["backend"] in ("x11", "gnome")
          and re.fullmatch(r"[1-9][0-9]{0,3}x[1-9][0-9]{0,3}", run["size"])
          and run["vulkan"] in ("system-selection", "lavapipe")
          and type(run["quick"]) is bool and type(run["smooth_scrolling"]) is bool
          and run["cases"] and all(c in CASES for c in run["cases"]))
    for key in ("seq_lines", "ansi_rows", "redraw_hz", "idle_seconds", "key_samples",
                "startup_pairs", "action_samples", "burst_updates"):
        count(run[key])
    number(run["redraw_seconds"])
    for rtt in run["link_rtts_ms"] or []:
        check(type(rtt) is int and rtt >= 0 and rtt % 2 == 0)
    cap = "default" if run["api_revision_cap"] is None else f"r{count(run['api_revision_cap'])}"
    renderer = "AMD Vulkan" if run["vulkan"] == "system-selection" else "lavapipe"
    print("Quick check" if run["quick"] else "Full workload",
          f"on {run['backend']} {renderer} {run['size']} API cap={cap} smooth={run['smooth_scrolling']}")
    print(f"Lines={run['seq_lines']} ANSI rows={run['ansi_rows']} redraw={run['redraw_hz']} Hz "
          f"for {run['redraw_seconds']} s idle={run['idle_seconds']} s keys={run['key_samples']} "
          f"startup pairs={run['startup_pairs']} actions={run['action_samples']} burst updates={run['burst_updates']}")
    if run.get("key_controls"):
        check(run["key_controls"] in ("shell", "mutter"))
        print(f"Key controls via {run['key_controls']}, idle pause=3 s.")
    print("Only large-session records negotiated API. Paint excludes physical presentation.")
    print("B=baseline C=candidate. Pooled p50=median, p95=nearest rank. Differences pair run medians.")
    if "repeat" not in run:
        print("Expected repeat count unrecorded. A missing final pair cannot be detected.")


def summarize(lines):
    lines = iter(lines)
    try:
        run = json.loads(next(lines, ""))
        header(run)
        expected = count(run["repeat"]) if "repeat" in run else None
        panes = list(map(count, run.get("pane_counts", [])))
        tabs = list(map(count, run.get("tabs") or []))
    except INVALID:
        print("Missing or invalid run metadata.")
        return False

    valid = True
    series = defaultdict(lambda: defaultdict(list))
    for n, line in enumerate(lines, 2):
        try:
            trial = json.loads(line)
            case = trial["case"]
            check(trial["kind"] == "trial" and case in run["cases"] and trial["role"] in ROLES)
            repeat = count(trial["repeat"])
            check(not expected or repeat <= expected)
            size = count(trial["panes"])
            tab_count = count(trial["tabs"]) if case == "large-session" else None
            check((not panes or size in panes) and (not tabs or tab_count in tabs))
            rtt = trial.get("target_rtt_ms")
            if case in KEY_CASES and run["link_rtts_ms"]:
                check(type(rtt) is int and rtt in run["link_rtts_ms"] and trial["relay_one_way_ms"] == rtt // 2)
            else:
                check(rtt is None)
            series[case, size, tab_count, rtt][repeat].append(trial)
        except INVALID:
            print(f"Line {n} excluded, malformed or missing trial metadata.")
            valid = False

    # All cases in one invocation use the same pane counts and repeat count.
    # Older headers omit both, but each observed pane count must cover every requested RTT.
    panes = panes or sorted({size for _, size, _, _ in series})
    tabs = tabs or sorted({n for _, _, n, _ in series if n is not None})
    planned = expected or max((n for repeats in series.values() for n in repeats), default=1)
    for case in run["cases"]:
        rtts = run["link_rtts_ms"] if case in KEY_CASES else None
        for size, tab_count, rtt in itertools.product(panes, tabs or [None], rtts or [None]):
            series.setdefault((case, size, tab_count, rtt), {})
        if not any(key[0] == case for key in series):
            print(f"Missing case {case}.")
            valid = False

    for (case, size, tab_count, rtt), repeats in series.items():
        link = "direct" if rtt is None else f"relay RTT={rtt} ms"
        label = f"{case} panes={size}"
        if tab_count:
            label += f" tabs={tab_count}"
        if case in KEY_CASES:
            label += " " + link
        print(label)
        groups = defaultdict(list)
        if len(repeats) != planned:
            print(f"  Missing complete repeats, observed {len(repeats)} of {planned}.")
            valid = False
        for rep, rows in repeats.items():
            roles = [t["role"] for t in rows]
            try:
                for role in ROLES:
                    check(role in roles, f"missing {role}")
                    check(roles.count(role) == 1, f"duplicate {role}")
                b, c = sorted(rows, key=lambda t: t["role"])
                config = settings(run, b)
                check(config == settings(run, c),
                      "different grids, grid change counts, renderer or workload settings")
                baseline, candidate = measurements(run, b), measurements(run, c)
                if 0 in (b.get("frames"), c.get("frames")):
                    print(f"  Repeat {rep} recorded zero frames in at least one trial. Frame phases unavailable.")
                else:
                    check(baseline.keys() == candidate.keys(), "different measured stages")
                if case in ("large-session", "startup") and groups.get(config):
                    check(groups[config][0][2].keys() == baseline.keys(), "different measured groups across repeats")
                check(all(len(baseline[k]) == len(candidate[k]) for k in baseline.keys() & candidate.keys()),
                      "different sample counts")
                order = "BC" if roles[0] == "baseline" else "CB"
                groups[config].append((rep, order, baseline, candidate))
            except INVALID as error:
                reason = str(error) if isinstance(error, Invalid) else "missing or invalid samples or metadata"
                print(f"  Repeat {rep} excluded, {reason}.")
                valid = False
        for (config, _), pairs in groups.items():
            print(" ", config)
            report(pairs)
    return valid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", type=Path, nargs="+", metavar="RESULTS.jsonl")
    valid = True
    for i, path in enumerate(parser.parse_args().reports, 1):
        print(f"Series {i}")
        try:
            with path.open("rb") as stream:
                valid &= summarize(stream)
        except OSError:
            print("Cannot read report.")
            valid = False
    return 0 if valid else 1


if __name__ == "__main__":
    sys.exit(main())
