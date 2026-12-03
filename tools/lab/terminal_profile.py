"""Sample one client process, separately from the unprofiled timing runs."""

import signal
import socket
import subprocess
from contextlib import contextmanager


@contextmanager
def profile_process(pid, output, *, env=None):
    if output is None:
        yield
        return

    # The short seq/cat trials can finish before perf has even opened the
    # events. Wait for an acknowledgement before releasing the PTY workers.
    parent, control = socket.socketpair()
    with parent, control:
        fd = control.fileno()
        args = ["perf", "record", "-e", "cpu-clock:u", "-F", "997", "-D", "-1", "--control", f"fd:{fd},{fd}",
                "-p", str(pid), "-o", str(output)]
        with output.with_suffix(".log").open("w") as log:
            perf = subprocess.Popen(args, pass_fds=(fd,), stdout=log, stderr=log, env=env)
            control.close()
            try:
                parent.settimeout(10)
                with parent.makefile("rb") as replies:
                    parent.sendall(b"enable\n")
                    if replies.readline() != b"ack\n":
                        raise OSError(f"perf did not enable sampling; see {log.name}")
                    yield
                    parent.sendall(b"disable\n")
                    # Some perf versions terminate each acknowledgement with
                    # a NUL after the newline read above.
                    if replies.readline().lstrip(b"\x00") != b"ack\n":
                        raise OSError(f"perf did not finish sampling; see {log.name}")
            finally:
                if perf.poll() is None:
                    perf.send_signal(signal.SIGINT)
                try:
                    rc = perf.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    perf.kill()
                    perf.wait()
                    raise
            if rc not in (0, -signal.SIGINT):
                raise OSError(f"perf record exited {rc}; see {log.name}")
