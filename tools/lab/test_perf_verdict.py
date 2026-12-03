import json
import subprocess
import sys
import unittest
from decimal import Decimal
from pathlib import Path

from perf_checks import PerfError
from perf_verdict import WORKLOAD, evaluate, order


def report(revision, baseline, candidate, *, identical=False):
    run = {key: None for key in WORKLOAD}
    run.update(kind="run", api_revision=revision, server_sha256=str(revision), proof_version=1, cache="cold",
               repeat=len(baseline), panes=[1], profile=False, link="local",
               client_sha256={"tui": {"baseline": "a", "candidate": "a" if identical else "b"}})
    launches = [{"kind": "launch", "pair": pair, "client": client, "panes": panes, "role": role, "cache": cache,
                 "verified_inputs": 1, "link_proof": {"api_revision": revision, "welcomes": 1, "data_streams": 1}, "idle": {
                     "anonymous_kib": (baseline if role == "baseline" else candidate)[pair - 1]}}
                for pair, client, panes, role, cache in order(run)]
    teardown = {"kind": "teardown", "clean": True, "samples": len(launches), "expected_samples": len(launches)}
    return [run, *launches, teardown, {"kind": "summary", "metrics": "not trusted"}]


class VerdictTests(unittest.TestCase):
    def decide(self, *reports):
        return evaluate(reports, ("tui", 1, "cold", "idle_anonymous_kib"), Decimal("8"))

    def test_keep_requires_threshold_and_strictly_separate_quartiles_on_every_pin(self):
        first = report(24, [100, 100], [92, 92])
        okay = report(27, [100, 100], [60, 61])
        result = self.decide(first, okay)
        self.assertEqual(result["verdict"], "keep")
        self.assertEqual(result["pins"][0]["median_reduction_pct"], 8)
        self.assertEqual(self.decide(first, report(27, [100, 100], [93, 93]))["verdict"], "discard")
        tied = self.decide(first, report(27, [100, 100], [70, 110]))
        self.assertTrue(tied["pins"][1]["median_clears_threshold"])
        self.assertFalse(tied["pins"][1]["quartiles_separate"])
        self.assertEqual(tied["verdict"], "discard")

    def test_identical_binaries_never_keep_even_if_timing_noise_separates(self):
        result = self.decide(report(27, [100, 101], [80, 81], identical=True))
        self.assertTrue(result["pins"][0]["quartiles_separate"])
        self.assertEqual(result["verdict"], "discard")

    def test_rejects_missing_pairs_unclean_reports_duplicates_and_mixed_workloads(self):
        rows = report(24, [100, 101], [80, 81])
        for changed in ([*rows[:1], *rows[2:]], [*rows[:-2], {**rows[-2], "clean": False}, rows[-1]],
                        [rows[0], rows[2], rows[1], *rows[3:]]):
            with self.assertRaises(PerfError):
                self.decide(changed)
        with self.assertRaises(PerfError):
            self.decide(rows, rows)
        other = report(27, [100, 101], [80, 81])
        other[0]["link"] = "tls"
        with self.assertRaises(PerfError):
            self.decide(rows, other)

    def test_command_discards_unreadable_reports(self):
        lab = Path(__file__).with_name("lab.py")
        result = subprocess.run([sys.executable, "-I", "-B", str(lab), "gate", "perf-verdict", "--primary",
                                 "tui/1/cold/idle_anonymous_kib", "--keep-threshold", "8", "/dev/null"],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(json.loads(result.stdout)["verdict"], "discard")
