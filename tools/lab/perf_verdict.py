"""Apply a predeclared performance gate to complete, comparable pin reports."""

import argparse
import itertools
import json
import math
from decimal import Decimal, InvalidOperation
from pathlib import Path

from perf_checks import PerfError, quartiles, require


WORKLOAD = ("client_sha256", "grid_sha256", "link", "one_way_delay_ms", "fault", "switch", "cache",
            "repeat", "panes", "host", "grid_size", "display")


def percent(text):
    try:
        value = Decimal(text)
        if value.is_finite() and 0 <= value <= 100:
            return value
    except InvalidOperation:
        pass
    raise argparse.ArgumentTypeError("expected a percentage from 0 to 100")


def primary(text):
    parts = text.split("/")
    if len(parts) == 4:
        client, panes, cache, metric = parts
        if (client in ("gui", "tui") and panes in ("1", "5", "20") and cache in ("cold", "warm")
                and (metric.endswith("_ms") or metric.startswith("idle_"))):
            return client, int(panes), cache, metric
    raise argparse.ArgumentTypeError("expected CLIENT/PANES/CACHE/METRIC (a time or an idle_ metric)")


def add_arguments(parser):
    parser.add_argument("--primary", required=True, type=primary)
    parser.add_argument("--keep-threshold", required=True, type=percent, metavar="PERCENT")
    parser.add_argument("reports", nargs="+", type=Path, metavar="RESULTS.jsonl")


def order(run):
    modes = ("cold", "warm") if run["cache"] == "both" else (run["cache"],)
    for pair, client, panes in itertools.product(range(1, run["repeat"] + 1), ("gui", "tui"), run["panes"]):
        roles = [role for role in ("baseline", "candidate") if role in run["client_sha256"].get(client, {})]
        for role, cache in itertools.product(roles if pair % 2 else reversed(roles), modes):
            yield pair, client, panes, role, cache


def evaluate(reports, endpoint, threshold):
    client, panes, cache, metric = endpoint
    matrix = []
    workload = None
    seen = set()
    identical = False
    for rows in reports:
        run, *rest = rows
        require(run["kind"] == "run" and run.get("proof_version") == 1 and not run["profile"],
                "Use verified perf timing reports, not profiles or older reports.")
        require(len(rest) >= 2 and [r["kind"] for r in rest[-2:]] == ["teardown", "summary"],
                "A pin report is incomplete.")
        launches, teardown = rest[:-2], rest[-2]
        expected = list(order(run))
        actual = [(r["pair"], r["client"], r["panes"], r["role"], r["cache"]) for r in launches]
        revision = run["api_revision"]
        require(teardown["clean"] and teardown["samples"] == teardown["expected_samples"] == len(expected)
                and actual == expected and all(r["kind"] == "launch" and r["verified_inputs"] == 1
                                               and r["link_proof"]["api_revision"] == revision
                                               and r["link_proof"]["welcomes"] == 1 and r["link_proof"]["data_streams"] > 0
                                               for r in launches),
                "A pin report is incomplete, out of order or unverified.")
        require(revision not in seen, "Provide one report per API revision for the comparison.")
        seen.add(revision)
        settings = {key: run[key] for key in WORKLOAD}
        require(workload is None or workload == settings, "The pin reports use different workloads or binaries.")
        workload = settings
        hashes = run["client_sha256"].get(client, {})
        require(hashes.keys() == {"baseline", "candidate"}, "The primary endpoint needs both roles.")
        identical = hashes["baseline"] == hashes["candidate"]
        values = {"baseline": [], "candidate": []}
        for row in launches:
            if (row["client"], row["panes"], row["cache"]) == (client, panes, cache):
                value = row["idle"][metric[5:]] if metric.startswith("idle_") else row[metric]
                require(type(value) in (int, float) and math.isfinite(value) and value >= 0,
                        "The primary endpoint is missing a valid sample.")
                values[row["role"]].append(value)
        require(len(values["baseline"]) == len(values["candidate"]) == run["repeat"] and run["repeat"] >= 2,
                "The primary endpoint needs at least two complete pairs on each pin.")
        base, candidate = (quartiles(values[role]) for role in ("baseline", "candidate"))
        a, b = (Decimal(str(stats["median"])) for stats in (base, candidate))
        lower = a > 0 and (a - b) * 100 >= threshold * a
        separated = candidate["q3"] < base["q1"]
        matrix.append({"api_revision": revision, "server_sha256": run["server_sha256"], "baseline": base,
                       "candidate": candidate, "median_reduction_pct": float((a - b) * 100 / a) if a else None,
                       "median_clears_threshold": lower, "quartiles_separate": separated})
    require(matrix, "Provide at least one pin report.")
    keep = not identical and all(pin["median_clears_threshold"] and pin["quartiles_separate"] for pin in matrix)
    return {"kind": "verdict", "verdict": "keep" if keep else "discard", "primary": endpoint,
            "median_threshold_pct": float(threshold), "identical_binaries": identical, "pins": matrix}


def command(args):
    try:
        reports = [(json.loads(line) for line in path.read_text().splitlines()) for path in args.reports]
        result = evaluate(reports, args.primary, args.keep_threshold)
    except (OSError, ValueError, TypeError, KeyError, PerfError) as error:
        result = {"kind": "verdict", "verdict": "discard", "reason": str(error) if isinstance(error, PerfError)
                  else "Could not read the required samples from the pin reports."}
        print(json.dumps(result))
        return 1
    print(json.dumps(result))
    return 0
