"""Display and record the exact key bytes received by a private pane PTY."""

import os
from pathlib import Path
import re
import sys
import tty


CSI = re.compile(rb"\x1b\[[0-?]*[ -/]*[@-~]")


def main(label, receipt, mode):
    tty.setraw(0)
    if mode == "events":
        os.write(1, b"\x1b[>11u")
    os.write(1, f"{label} pane ready\r\n".encode("ascii"))
    pending = b""
    with Path(receipt).open("wb", buffering=0) as wire:
        while data := os.read(0, 1024):
            wire.write(data)
            pending += data
            while pending:
                if pending.startswith(b"\x1b"):
                    match = CSI.match(pending)
                    if not match and (pending == b"\x1b" or pending.startswith(b"\x1b[")):
                        break
                    if match:
                        seq = match[0]
                        os.write(1, b"CSI " + seq[2:] + b"\r\n")
                        pending = pending[len(seq):]
                        continue
                byte, pending = pending[0], pending[1:]
                os.write(1, f"Byte {byte:02x}\r\n".encode("ascii"))


if __name__ == "__main__":
    main(*sys.argv[1:])
