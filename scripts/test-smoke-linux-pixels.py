#!/usr/bin/env python3
"""Check that the package smoke recognizes a terminal repaint, not just chrome."""

import runpy
import struct
import unittest
from pathlib import Path


signature = runpy.run_path(str(Path(__file__).with_name("smoke-linux-pixels.py")))["signature"]
COLORS = (bytes((37, 211, 157)), bytes((233, 93, 39)), bytes((171, 61, 219)))


def frame(*stripes, order=0):
    width, height = 128, 50
    stride = 4 * width + 4
    name = b"Rex\0"
    colormap = bytes(12)
    header = struct.pack(">25I", 100 + len(name), 7, 2, 24, width, height, 0, order, 32,
                         order, 32, 32, stride, 4, 0xff0000, 0xff00, 0xff, 8, 256, 1,
                         width, height, 0, 0, 0)
    raster = bytearray(stride * height)
    for x, y, colors, stripes_height in stripes:
        # Deliberately vary the unused byte. Test that only RGB matters.
        for row in range(y, y + stripes_height):
            start = row * stride + x * 4
            extra = bytes([row])
            run = b"".join((extra + rgb if order else rgb[::-1] + extra) * 23 for rgb in colors)
            raster[start:start + len(run)] = run
    return header + name + colormap + raster


class PixelSmoke(unittest.TestCase):
    def test_marker_flips_the_baseline_at_the_same_geometry(self):
        for order in (0, 1):
            with self.subTest(order=order):
                before = frame((12, 21, COLORS, 9), order=order)
                after = frame((12, 21, COLORS[::-1], 9), order=order)
                baseline = signature(before, COLORS)
                self.assertEqual(baseline, (128, 50, 21, 12, 23, 23, 23))
                self.assertIsNone(signature(before, COLORS[::-1]))
                self.assertEqual(signature(after, COLORS[::-1]), baseline)

    def test_rejects_flat_chrome_and_thin_stripes(self):
        self.assertIsNone(signature(frame(), COLORS))
        self.assertIsNone(signature(frame((12, 2, COLORS[:1] * 3, 12)), COLORS))
        self.assertIsNone(signature(frame((12, 2, COLORS, 3)), COLORS))

    def test_shifted_or_late_frame_does_not_match_baseline_geometry(self):
        baseline = signature(frame((12, 21, COLORS, 9)), COLORS)
        late_frame = frame((12, 21, COLORS, 9), (12, 3, COLORS[::-1], 9))
        elsewhere = signature(late_frame, COLORS[::-1])
        self.assertIsNotNone(elsewhere)
        self.assertNotEqual(elsewhere, baseline)

    def test_rejects_truncated_xwd(self):
        xwd = frame((12, 21, COLORS, 9))
        self.assertIsNone(signature(xwd[:96], COLORS))
        self.assertIsNone(signature(xwd[:-1], COLORS))


if __name__ == "__main__":
    unittest.main()
