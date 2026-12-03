"""Keep escaped descendants attributable to the private perf run."""

import ctypes
import os
import signal
import time
from contextlib import suppress
from pathlib import Path


def adopt_orphans():
    # No cgroup or host service is needed to retain children after a launcher exits.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))


def reap_adopted(timeout=3):
    """After all registered children stop, kill only our remaining direct children."""
    children = Path(f"/proc/self/task/{os.getpid()}/children")
    deadline = time.monotonic() + timeout
    while True:
        try:
            os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        except ChildProcessError:
            return True
        # An exiting sibling can race this proc listing; only ECHILD proves emptiness.
        for pid in map(int, children.read_text().split()):
            try:
                # As sole waiter, retain the PID until after signaling it.
                dead = os.waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
            except ChildProcessError:
                continue
            if dead:
                os.waitpid(pid, 0)
            else:
                with suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGKILL)
        if time.monotonic() >= deadline:
            return False
        time.sleep(.01)
