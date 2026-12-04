"""An inert test foreground: paint once, then answer only the lab's input byte."""

import json
import os
import sys
import time
import tty
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
from terminal_workload import marker_line, publish, write


def run(directory, prompt, responses):
    tty.setraw(0)
    write(marker_line(prompt))
    publish(directory / "ready", True)
    for number, response in enumerate(responses, 1):
        data = os.read(0, 1)
        if data != b"x":
            return
        publish(directory / f"receipt-{number}", [len(data), time.monotonic_ns()])
        write(marker_line(response))
    # Keep the PTY and its last visible frame alive until the session closes.
    while os.read(0, 4096):
        pass


if __name__ == "__main__":
    if sys.argv[1] == "--next":
        job = Path(sys.argv[2])
        # Claim this seed once; a second shell cannot masquerade as this pane.
        claimed = job / "claimed"
        (job / "next").rename(claimed)
        directory, prompt, *responses = json.loads(claimed.read_text())
        run(Path(directory), prompt, responses)
    else:
        run(Path(sys.argv[1]), int(sys.argv[2]), map(int, sys.argv[3:]))
