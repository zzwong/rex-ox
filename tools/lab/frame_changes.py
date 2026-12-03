#!/usr/bin/env -S python3 -I
"""Report the frame index and elapsed seconds when a video crop changes."""

import argparse
import re
import subprocess
import sys
from fractions import Fraction
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from ffmpeg_time_base import input_time_base  # noqa: E402


def parse_crop(value: str) -> tuple[int, int, int, int]:
    match = re.fullmatch(r"([0-9]+)x([0-9]+)\+([0-9]+)\+([0-9]+)", value)
    if match:
        w, h, x, y = map(int, match.groups())
        if w and h:
            return w, h, x, y
    raise argparse.ArgumentTypeError("crop must be WxH+X+Y with positive width and height")


def framehash(video: Path, crop: tuple[int, int, int, int]) -> str:
    w, h, x, y = crop
    # crop clamps offsets by default. Make the filter fail instead when the
    # requested rectangle does not fit the decoded frame.
    width = f"'if(gte(iw,{w + x})*gte(ih,{h + y}),{w},0)'"
    # Expand subsampled chroma without blending across the crop boundary.
    region = f"scale=flags=neighbor,format=yuv444p16le,crop=w={width}:h={h}:x={x}:y={y}:exact=1"
    try:
        time_base = input_time_base()
    except FileNotFoundError:
        raise SystemExit("frame_changes needs ffmpeg on PATH") from None
    argv = ["ffmpeg", "-nostdin", "-hide_banner", "-v", "error", "-xerror", "-copyts",
            "-i", str(video.resolve()), "-map", "0:v:0", "-vf", region, "-c:v", "rawvideo", "-threads:v", "1",
            "-fps_mode", "passthrough", "-enc_time_base", time_base, "-f", "framehash", "-"]
    try:
        return subprocess.run(argv, capture_output=True, text=True, check=True).stdout
    except FileNotFoundError:
        raise SystemExit("frame_changes needs ffmpeg on PATH") from None
    except subprocess.CalledProcessError as error:
        lines = error.stderr.strip().splitlines()
        reason = lines[0] if lines else f"ffmpeg exited with status {error.returncode}"
        raise SystemExit(f"cannot compare frames in {video}: {reason}") from None


def changes(framehash_output: str):
    time_base = None
    first_pts = None
    previous = None
    index = 0
    for line in framehash_output.splitlines():
        if line.startswith("#tb 0:"):
            time_base = Fraction(line.split(":", 1)[1].strip())
        elif line and not line.startswith("#"):
            if time_base is None:
                raise ValueError("framehash has no video time base")
            _, _, pts, _, _, digest, *_ = (field.strip() for field in line.split(","))
            pts = int(pts)
            if first_pts is None:
                first_pts = pts
            elif digest != previous:
                yield index, (pts - first_pts) * time_base
            previous = digest
            index += 1
    if first_pts is None:
        raise ValueError("no decoded video frames")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("video", type=Path)
    parser.add_argument("--crop", required=True, type=parse_crop)
    args = parser.parse_args()
    try:
        for index, seconds in changes(framehash(args.video, args.crop)):
            print(f"{index} {float(seconds):.9f}")
    except ValueError as error:
        raise SystemExit(f"cannot compare frames in {args.video}: {error}") from None


if __name__ == "__main__":
    main()
