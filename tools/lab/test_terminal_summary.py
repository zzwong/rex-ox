"""Synthetic terminal benchmark reports. No server or display."""

import contextlib
import io
import json
import unittest

from terminal_summary import summarize


def run(**changes):
    return {"kind": "run", "backend": "gnome", "size": "1400x900", "vulkan": "system-selection",
            "quick": False, "smooth_scrolling": True, "seq_lines": 2000000, "ansi_rows": 120000,
            "redraw_hz": 60, "redraw_seconds": 8, "idle_seconds": 8, "key_samples": 3, "startup_pairs": 1,
            "action_samples": 10, "burst_updates": 60, "cases": ["key-idle"], "link_rtts_ms": None,
            "api_revision_cap": None, "repeat": 1, "pane_counts": [1], "rex": "/private/rex", **changes}


def proof():
    return {"driver": "amdgpu", "render_node": "/dev/dri/renderD128",
            "vulkan_icd": "libvulkan_radeon.so", "gfx_delta_ns": 123}


def trial(role, repeat, later=5, **changes):
    def key(ms):
        return {"inject_to_paint_ms": ms, "inject_to_handler_ms": 1, "handler_to_pty_ms": 1,
                "pty_to_paint_ms": ms - 2, "inject_to_frame_ms": 3, "frame_to_paint_ms": ms - 3,
                "relay_rtt_ms": 0.7}

    return {"kind": "trial", "case": "key-idle", "role": role, "repeat": repeat,
            "panes": 1, "pane_grids": [{"cols": 170, "rows": 40}], "gpu_proof": proof(),
            "binary": "/private/gui", "output": "private data", "host": "private.example.invalid",
            "key_samples": [key(23), key(later), key(later)], **changes}


class SummaryTests(unittest.TestCase):
    def render(self, *rows, valid=True):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            ok = summarize(s if isinstance(s, str) else json.dumps(s) for s in rows)
        text = output.getvalue()
        self.assertEqual(ok, valid, text)
        for secret in ("private", "/dev/dri", "libvulkan"):
            self.assertNotIn(secret, text)
        return text

    def test_alternating_order_counts_pairs_not_keystrokes(self):
        text = self.render(run(repeat=3), trial("baseline", 1), trial("candidate", 1, 4),
                           trial("candidate", 2, 32), trial("baseline", 2),
                           trial("baseline", 3), trial("candidate", 3))
        self.assertIn("1=BC 2=CB 3=BC", text)
        self.assertIn("first inject_to_paint_ms\n    baseline  n=3 p50=23.00", text)
        later = text.split("later inject_to_paint_ms")[1].split("later inject_to_handler_ms")[0]
        self.assertIn("candidate n=6 p50=5.00 p95=32.00 max=32.00 run range=4.00..32.00", later)
        self.assertIn("5.00/4.00 (-1.00) 5.00/32.00 (+27.00) 5.00/5.00 (+0.00)", later)
        self.assertIn("Pairs=3 lower=1 equal=1 higher=1 median difference=+0.00", later)
        self.assertIn("CB pairs=1 median difference=+27.00", later)
        self.assertIn("Keys above 20 ms per run B/C: 0/0 0/2 0/0", later)
        self.assertIn("later pty_to_paint_ms", text)

    def test_excludes_mismatched_grids_and_missing_gpu_evidence(self):
        text = self.render(run(repeat=3), trial("baseline", 1), trial("candidate", 1, pane_grids=[dict(cols=1, rows=1)]),
                           trial("candidate", 2, gpu_proof=None), trial("baseline", 2),
                           trial("baseline", 3), trial("candidate", 3, gpu_proof=proof() | {"gfx_delta_ns": 0}),
                           valid=False)
        self.assertIn("different grids", text)
        self.assertEqual(text.count("missing or invalid GPU proof"), 2)
        self.assertNotIn("Pairs=", text)

    def test_truncated_file_preserves_complete_pairs_and_detects_missing_tail(self):
        text = self.render(run(repeat=3), trial("baseline", 1), trial("candidate", 1), trial("candidate", 2),
                           '{"private":', valid=False)
        self.assertIn("Line 5 excluded", text)
        self.assertIn("Repeat 2 excluded, missing baseline", text)
        self.assertIn("Missing complete repeats, observed 2 of 3", text)
        self.assertIn("Pairs=1", text)

    def test_truncated_header_only_report_without_planned_repeats(self):
        header = run()
        del header["repeat"]
        self.assertIn("Missing complete repeats", self.render(header, valid=False))

    def test_duplicate_and_unknown_metadata(self):
        self.assertIn("duplicate baseline", self.render(run(), trial("baseline", 1), trial("baseline", 1),
                                                       trial("candidate", 1), valid=False))
        self.assertIn("invalid run metadata", self.render(run(backend="private"), valid=False))
        self.assertIn("invalid measurement", self.render(run(), trial("baseline", 1),
                                                        trial("candidate", 1, float("nan")), valid=False))

    def test_quick_software_zero_delay_relay_is_distinct_from_direct(self):
        rows = [trial(role, 1, gpu_proof=None, target_rtt_ms=0, relay_one_way_ms=0) for role in ("baseline", "candidate")]
        text = self.render(run(quick=True, vulkan="lavapipe", link_rtts_ms=[0], api_revision_cap=25), *rows)
        for field in ("Quick check", "lavapipe", "API cap=r25", "relay RTT=0 ms", "relay_rtt_ms"):
            self.assertIn(field, text)
        self.assertNotIn("direct", text)
        self.assertIn("excluded", self.render(run(), *rows, valid=False))

    def test_legacy_link_plan_uses_observed_panes_and_repeat_count(self):
        header = run(link_rtts_ms=[0, 40])
        del header["pane_counts"], header["repeat"]
        rows = [trial(role, rep, target_rtt_ms=0, relay_one_way_ms=0)
                for rep in (1, 2) for role in ("baseline", "candidate")]
        text = self.render(header, *rows, valid=False)
        self.assertIn("relay RTT=40 ms", text)
        self.assertIn("Missing complete repeats, observed 0 of 2", text)
        self.assertIn("Pairs=2", text)
        rows += [trial(role, 1, target_rtt_ms=40, relay_one_way_ms=20) for role in ("baseline", "candidate")]
        self.assertIn("observed 1 of 2", self.render(header, *rows, valid=False))

    def test_busy_trials_must_match_grid_change_counts_per_pane(self):
        header = run(cases=["key-busy"], pane_counts=[2])
        rows = [trial(role, 1, case="key-busy", panes=2, pane_grids=[dict(cols=80, rows=24)] * 2,
                      redraw_grids_per_pane=[dict(cols=80, rows=24)] * 2, redraw_grid_changes_per_pane=[0, 1])
                for role in ("baseline", "candidate")]
        self.assertIn("grid_changes=0,1", self.render(header, *rows))
        for counts in ([1, 0], [0], [-1, 1], [False, 1]):
            rows[1]["redraw_grid_changes_per_pane"] = counts
            self.assertNotIn("Pairs=", self.render(header, *rows, valid=False))

    def test_startup_separates_cache_and_checks_each_launch(self):
        rows = []
        for role in ("baseline", "candidate"):
            launches = [{"pair": 1, "cache": cache, "launch_to_frame_ms": frame, "launch_to_content_ms": frame + 5,
                         "gpu_proof": proof()} for cache, frame in (("cold", 100), ("warm", 70))]
            rows.append({"kind": "trial", "role": role, "case": "startup", "panes": 1, "repeat": 1, "samples": launches})
        header = run(cases=["startup"])
        del header["repeat"]
        text = self.render(header, *rows)
        self.assertIn("Expected repeat count unrecorded", text)
        self.assertIn("grids=unrecorded", text)
        self.assertIn("cold launch_to_content_ms\n    baseline  n=1 p50=105.00", text)
        self.assertIn("warm launch_to_frame_ms\n    baseline  n=1 p50=70.00", text)
        self.assertIn("warm frame_to_content_ms\n    baseline  n=1 p50=5.00", text)
        for row in rows:
            for sample in row["samples"]:
                sample.update(frames_through_content=3, through_content_ms={"feed": 1, "refresh": 2, "paint": 3})
        self.assertIn("warm paint_through_content_ms", self.render(header, *rows))
        del rows[1]["samples"][1]["gpu_proof"]
        self.assertIn("GPU proof", self.render(header, *rows, valid=False))

    def test_last_pane_defines_output_completion(self):
        rows = [trial(role, 1, panes=2, pane_grids=[dict(cols=85, rows=40)] * 2, case="seq",
                      seconds=1, fps=20, gui_cpu_pct=10, pane_complete_ms=[200, 1000],
                      phase_ms_per_frame={k: {"p50": 0.1} for k in ("feed", "refresh", "paint")})
                for role in ("baseline", "candidate")]
        text = self.render(run(cases=["seq"], pane_counts=[2]), *rows)
        self.assertIn("release_to_last_paint_ms\n    baseline  n=1 p50=1000.00", text)
        self.assertIn("paint_ms_per_frame_p50", text)

        rows[0]["pane_complete_ms"].pop()
        self.assertIn("incomplete pane samples",
                      self.render(run(cases=["seq"], pane_counts=[2]), *rows, valid=False))

    def test_idle_without_paints_keeps_cpu_and_rss(self):
        rows = [trial(role, 1, case="idle", idle_samples=[{"rss_kib": 100}], seconds=8, fps=0, gui_cpu_pct=0.1,
                      frames=0, phase_ms_per_frame={}) for role in ("baseline", "candidate")]
        text = self.render(run(cases=["idle"]), *rows)
        self.assertIn("Frame phases unavailable", text)
        self.assertIn("gui_cpu_pct", text)
        self.assertIn("rss_kib", text)

    def test_resize_rejects_different_counts_by_direction(self):
        rows = [trial(role, 1, case="resize", samples=[
            {"direction": "full" if i < limit else "smaller", "latency_ms": 10,
             "pane_grids": [{"cols": 80, "rows": 24}]} for i in range(10)])
                for role, limit in (("baseline", 5), ("candidate", 6))]
        self.assertIn("different sample counts", self.render(run(cases=["resize"]), *rows, valid=False))

    def test_large_session_requires_the_complete_route_on_both_roles(self):
        switches = [{"tab": tab, "visit": "first" if i == 0 else "revisit", "distance": 1, "ms": 1}
                    for i, tab in enumerate((2, 1, 2, 1))]
        rows = [trial(role, rep, case="large-session", tabs=2, receipts=[{"grid": [80, 24]}] * 2,
                      checkpoints={"startup": {"api_revision": 31}}, tab_cache="fresh", busy_tabs="all",
                      pre_switch_pause_ms=120, post_chord_pause_ms=0, launch_to_reply_ms=25,
                      launch_to_content_ms=20, first_key_ms=5, idle_samples_ms=[1] * 3, busy_samples_ms=[2] * 3,
                      switches=switches if rep == 1 else [])
                for rep in (1, 2) for role in ("baseline", "candidate")]
        header = run(cases=["large-session"], tabs=[2], repeat=2)
        text = self.render(header, *rows, valid=False)
        self.assertIn("invalid tab switch route", text)
        self.assertIn("Pairs=1", text)
        for bad in ([], switches[:-1], [dict(switches[0], tab=1)] + switches[1:],
                    [dict(switches[0], distance=2)] + switches[1:], [dict(switches[0], visit="revisit")] + switches[1:]):
            for row in rows[:2]:
                row["switches"] = bad
            text = self.render(header, *rows, valid=False)
            self.assertNotIn("Pairs=", text)
            self.assertIn("invalid tab switch route", text)

    def test_first_key_controls_show_conditions_individually(self):
        labels = ("fresh", "next", "after_idle", "after_motion", "after_motion_next", "after_focus", "after_focus_next")
        rows = [trial(role, 1) for role in ("baseline", "candidate")]
        for row in rows:
            row["key_samples"] = [dict(row["key_samples"][0], condition=condition, pre_handler_frames=1,
                                       read_to_write_ms=0.02) for condition in labels]
        text = self.render(run(key_controls="mutter", key_samples=7), *rows)
        self.assertIn("Key controls via mutter", text)
        self.assertIn("after_motion pre_handler_frames", text)
        self.assertIn("after_focus inject_to_paint_ms", text)
        self.assertNotIn("later inject_to_paint_ms", text)
        self.assertIn("key control metadata", self.render(run(key_samples=7), *rows, valid=False))
        rows[0]["key_samples"][0]["read_to_write_ms"] = 22
        self.assertIn("worker write", self.render(run(key_controls="mutter", key_samples=7), *rows, valid=False))
