"""Select FFmpeg's spelling for the input time base."""

import subprocess


def input_time_base(*, timeout: float | None = None) -> str:
    # Probe the actual encoder option: some FFmpeg builds advertise -1 in
    # help even though they only accept the newer demux spelling.
    try:
        result = subprocess.run(
            ["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo", "-pixel_format", "gray",
             "-video_size", "2x2", "-framerate", "1", "-i", "pipe:0", "-frames:v", "1",
             "-c:v", "rawvideo", "-enc_time_base", "demux", "-f", "null", "-"],
            input=b"\0" * 4, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False, timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        raise SystemExit("FFmpeg encoder time-base probe did not finish before its deadline.") from None
    return "demux" if result.returncode == 0 else "-1"
