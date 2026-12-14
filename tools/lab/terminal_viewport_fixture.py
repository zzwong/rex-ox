"""Paint fixed non-secret screens in a Rex lab PTY."""

import os
from pathlib import Path
import sys
import time


PRIMARY = "Viewport fixture\n\nA 界 e\u0301 Z\n"
UPDATED = PRIMARY.replace("fixture", "updated", 1)
ALTERNATE = "Alternate fixture\n"
UNLISTED = "Unlisted synthetic fixture\n"
HISTORY = "Offscreen synthetic fixture\n"


def child(directory):
    command = directory / "command"
    previous = None
    while True:
        state = command.read_text()
        if state != previous:
            if previous == "alternate":
                os.write(1, b"\x1b[?1049l")
            if state == "alternate":
                os.write(1, b"\x1b[?1049h")
            if state == "history":
                os.write(1, (HISTORY * 160).encode())
            text = {"primary": PRIMARY, "updated": UPDATED, "alternate": ALTERNATE,
                    "unlisted": UNLISTED, "history": PRIMARY}[state]
            output = b"\x1b[2J\x1b[H\x1b[?25l" + text.encode()
            position = {"primary": "3;3", "history": "3;3", "updated": "3;6", "alternate": "1;1"}.get(state)
            if position:
                output += f"\x1b[{position}H\x1b[?25h".encode()
            os.write(1, output)
            previous = state
        time.sleep(0.025)


if __name__ == "__main__":
    child(Path(sys.argv[1]))
