"""Capability selection for FFmpeg encoder time bases."""

import subprocess
import unittest
from unittest.mock import patch

import ffmpeg_time_base


class TimeBaseTests(unittest.TestCase):
    def test_selects_supported_spelling(self):
        for status, expected in ((0, "demux"), (1, "-1")):
            with (self.subTest(status=status),
                  patch("ffmpeg_time_base.subprocess.run", return_value=subprocess.CompletedProcess([], status)) as run):
                self.assertEqual(ffmpeg_time_base.input_time_base(), expected)
                self.assertIn("demux", run.call_args.args[0])
                self.assertIsNone(run.call_args.kwargs["timeout"])

    def test_opt_in_timeout_reports_a_plain_error(self):
        with (patch("ffmpeg_time_base.subprocess.run", side_effect=subprocess.TimeoutExpired("ffmpeg", 5)) as run,
              self.assertRaisesRegex(SystemExit, "FFmpeg encoder time-base probe did not finish")):
            ffmpeg_time_base.input_time_base(timeout=5)
        self.assertEqual(run.call_args.kwargs["timeout"], 5)

    def test_missing_ffmpeg_propagates(self):
        with (patch("ffmpeg_time_base.subprocess.run", side_effect=FileNotFoundError),
              self.assertRaises(FileNotFoundError)):
            ffmpeg_time_base.input_time_base()
