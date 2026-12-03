"""Stop at checkpoints, never by unwinding a spawn or mandatory cleanup."""

import select
import signal
import sys
import time

SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
_pending = None


def request(signum, _frame):
    global _pending
    if _pending is None:
        _pending = signum


def install():
    for sig in SIGNALS:
        signal.signal(sig, request)


def checkpoint():
    if _pending is not None:
        raise KeyboardInterrupt


def pause(seconds):
    deadline = time.monotonic() + seconds
    while True:
        checkpoint()
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return
        time.sleep(min(remaining, 0.15))


def answer(prompt):
    # A terminal in canonical mode is readable when the operator submits a line.
    print(prompt, end="", flush=True)
    while True:
        checkpoint()
        if select.select([sys.stdin], [], [], 0.15)[0]:
            checkpoint()
            line = sys.stdin.readline()
            if not line:
                raise KeyboardInterrupt
            return line.strip()
