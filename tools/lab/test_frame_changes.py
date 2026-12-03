"""Crop arguments and change detection with synthetic framehash data."""

import argparse
import contextlib
import io
import subprocess
import unittest
from fractions import Fraction
from pathlib import Path
from unittest.mock import patch

import frame_changes

FRAMEHASH = """\
#format: frame checksums
#tb 0: 1/90000
#dimensions 0: 3x5
#stream#, dts, pts, duration, size, hash
0, -45000, -45000, 3000, 15, a
0, -42000, -42000, 3000, 15, a
0, -30000, -30000, 3000, 15, b
0, 9000, 9000, 3000, 15, b
0, 45000, 45000, 3000, 15, a
"""


class FrameChangesTests(unittest.TestCase):
    def test_crop_syntax_allows_odd_sizes_and_offsets(self):
        self.assertEqual(frame_changes.parse_crop("3x5+7+9"), (3, 5, 7, 9))
        for bad in ("0x5+0+0", "3x0+0+0", "3x5", "3x5+-1+1", "3x5+1+-1", "3.5x5+0+0"):
            with self.subTest(bad=bad), self.assertRaises(argparse.ArgumentTypeError):
                frame_changes.parse_crop(bad)

    def test_changes_use_pts_relative_to_first_frame_and_compare_adjacent_hashes(self):
        self.assertEqual(list(frame_changes.changes(FRAMEHASH)), [(2, Fraction(1, 6)), (4, Fraction(1))])
        self.assertEqual(list(frame_changes.changes(FRAMEHASH.replace(", b", ", a"))), [])

    def test_no_decoded_frames_is_an_error(self):
        with self.assertRaisesRegex(ValueError, "no decoded video frames"):
            list(frame_changes.changes("#tb 0: 1/30\n"))

    def test_ffmpeg_hashes_exact_crop_at_original_timestamps(self):
        with (patch("frame_changes.input_time_base", return_value="demux"),
              patch("frame_changes.subprocess.run", return_value=subprocess.CompletedProcess([], 0, FRAMEHASH)) as run):
            self.assertEqual(frame_changes.framehash(Path("-video.mp4"), (3, 5, 7, 9)), FRAMEHASH)
        (argv,), kwargs = run.call_args
        self.assertEqual(argv[0], "ffmpeg")
        self.assertEqual(argv[argv.index("-i") + 1], str(Path("-video.mp4").resolve()))
        self.assertEqual(argv[argv.index("-vf") + 1],
                         "scale=flags=neighbor,format=yuv444p16le,crop=w='if(gte(iw,10)*gte(ih,14),3,0)':h=5:x=7:y=9:exact=1")
        self.assertIn("-copyts", argv)
        self.assertEqual(argv[argv.index("-fps_mode") + 1], "passthrough")
        self.assertEqual(argv[argv.index("-enc_time_base") + 1], "demux")
        self.assertEqual(argv[-3:], ["-f", "framehash", "-"])
        self.assertEqual(kwargs, {"capture_output": True, "text": True, "check": True})

    def test_missing_ffmpeg_and_decode_error_are_reported(self):
        for error, reason in [(FileNotFoundError(), "ffmpeg on PATH"),
                              (subprocess.CalledProcessError(1, "ffmpeg", stderr="Invalid crop size\n"),
                               "cannot compare frames.*Invalid crop size")]:
            with (self.subTest(reason=reason), patch("frame_changes.input_time_base", return_value="-1"),
                  patch("frame_changes.subprocess.run", side_effect=error),
                  self.assertRaisesRegex(SystemExit, reason)):
                frame_changes.framehash(Path("scene.mp4"), (3, 5, 7, 9))

    def test_cli_prints_only_changed_frames(self):
        with (patch("sys.argv", ["frame_changes.py", "scene.mp4", "--crop", "3x5+7+9"]),
              patch("frame_changes.framehash", return_value=FRAMEHASH) as decode,
              contextlib.redirect_stdout(io.StringIO()) as out):
            frame_changes.main()
        decode.assert_called_once_with(Path("scene.mp4"), (3, 5, 7, 9))
        self.assertEqual(out.getvalue(), "2 0.166666667\n4 1.000000000\n")


if __name__ == "__main__":
    unittest.main()
