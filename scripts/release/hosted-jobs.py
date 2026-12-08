#!/usr/bin/env python3
"""Run and collect the native release workers across hosted runner steps."""

from contextlib import suppress
import ctypes
import fcntl
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time


TIMEOUTS = dict.fromkeys(("packages", "rust", "smoke-image", "ubuntu-image", "debian-image"), 10 * 60)
# A cold Fedora build also installs RPM tooling and its dependencies from mirrors.
TIMEOUTS["rpm-image"] = 30 * 60
SIGNALS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)


def child_exited(pid):
    return os.waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)


def reap_orphans():
    children = Path(f"/proc/self/task/{os.getpid()}/children")
    while True:
        try:
            os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        except ChildProcessError:
            return
        for pid in map(int, children.read_text().split()):
            if child_exited(pid):
                os.waitpid(pid, 0)
                continue
            # The direct child's PID cannot be reused before we reap it.
            with suppress(ProcessLookupError):
                try:
                    os.kill(pid, signal.SIGKILL)
                except PermissionError:
                    # apt and its helpers can outlive the sudo process that launched them.
                    result = subprocess.run(["sudo", "-n", "/bin/kill", "-KILL", "--", str(pid)])
                    if result.returncode and not child_exited(pid):
                        result.check_returncode()
        time.sleep(0.05)


class Interrupted(Exception):
    pass


class Jobs:
    def __init__(self, directory, script):
        self.directory = Path(directory)
        self.script = script
        self.cancelled = self.directory / "cancelled"
        self.signal_status = 0
        self.owners = []
        for sig in SIGNALS:
            signal.signal(sig, self.interrupt)

    def interrupt(self, signum, _frame):
        self.signal_status = self.signal_status or 128 + signum

    def check_interrupt(self):
        if self.signal_status or self.cancelled.exists():
            raise Interrupted

    def path(self, name, suffix):
        return self.directory / f"{name}.{suffix}"

    def launch(self, name, *, lock=None, log=None):
        command = [sys.executable, "-I", "-B", __file__, str(self.directory), self.script, "supervise", name]
        fds = () if lock is None else (lock.fileno(),)
        process = subprocess.Popen(command, pass_fds=fds, start_new_session=True, stdin=subprocess.DEVNULL,
                                   stdout=log, stderr=subprocess.STDOUT if log is not None else None)
        self.owners.append(process)
        return process

    def start(self, names):
        for name in names:
            self.check_interrupt()
            with self.path(name, "lock").open("ab") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                self.path(name, "status").unlink(missing_ok=True)
                self.path(name, "reported").unlink(missing_ok=True)
                with self.path(name, "log").open("wb") as log:
                    # The supervisor inherits the lock until it publishes the status.
                    self.launch(name, lock=lock, log=log)

    def supervise(self, name):
        # Adopt even children that leave the worker's process group.
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))
        start = time.monotonic()
        timeout = TIMEOUTS.get(name)
        status = 0
        if self.signal_status or self.cancelled.exists():
            status = self.signal_status or 143
        else:
            process = subprocess.Popen(["bash", self.script, f"worker-{name}"], start_new_session=True)
            while not child_exited(process.pid):
                if self.signal_status or self.cancelled.exists():
                    status = self.signal_status or 143
                    break
                if timeout is not None and time.monotonic() - start >= timeout:
                    status = 124
                    break
                time.sleep(0.05)
            if status:
                # Keep the group leader unreaped until we finish signaling its group.
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGTERM)
                time.sleep(1)
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
            result = process.wait()
            reap_orphans()
            if result < 0:
                result = 128 - result
            status = status or result
        if name in TIMEOUTS:
            self.path(name, "status").write_text(f"{status} {int(time.monotonic() - start)}\n")
        return status

    def collect(self, names, *, cancelling=False):
        result = 0
        for name in names:
            try:
                status = self.collect_one(name, cancelling=cancelling)
            except OSError as error:
                print(f"Linux candidate: could not collect {name}: {error}.", file=sys.stderr)
                status = 1
            result = result or status
        return result

    def collect_one(self, name, *, cancelling):
        start = time.monotonic()
        try:
            lock = self.path(name, "lock").open("rb")
        except FileNotFoundError:
            print(f"Linux candidate: {name} was not started.", file=sys.stderr)
            return 1
        with lock:
            while True:
                if not cancelling:
                    self.check_interrupt()
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    time.sleep(0.05)
            sys.stdout.flush()
            with self.path(name, "log").open("rb") as log:
                shutil.copyfileobj(log, sys.stdout.buffer)
            sys.stdout.buffer.flush()
            self.path(name, "reported").touch()
            match = None
            record_path = self.path(name, "status")
            if record_path.is_file():
                with suppress(OSError), record_path.open("rb") as record:
                    match = re.fullmatch(rb"(0|[1-9][0-9]{0,2}) (0|[1-9][0-9]{0,9})\n", record.read(32))
            if match is None or int(match[1]) > 255:
                print(f"Linux candidate: {name} did not record a valid exit status.", file=sys.stderr)
                return 1
            status, elapsed = map(int, match.groups())
            print(f"Linux candidate: {name} ran for {elapsed}s; waited {int(time.monotonic() - start)}s; "
                  f"exit status {status}.", flush=True)
            return status

    def finish(self, *, cancelling=False):
        pending = [name for name in TIMEOUTS
                   if self.path(name, "lock").exists() and not self.path(name, "reported").exists()]
        return self.collect(pending, cancelling=cancelling)

    def cancel(self):
        self.cancelled.touch()
        try:
            return self.finish(cancelling=True)
        finally:
            for process in self.owners:
                process.wait()

    def run(self, action, names):
        if action == "supervise":
            return self.supervise(*names)
        self.directory.mkdir(parents=True, exist_ok=True)
        try:
            if action == "cancel":
                return self.cancel()
            self.check_interrupt()
            if action == "start":
                self.start(names)
                status = 0
            elif action == "overlap":
                foreground_name, *background = names
                self.start(background)
                self.check_interrupt()
                foreground = self.launch(foreground_name)
                while foreground.poll() is None:
                    self.check_interrupt()
                    time.sleep(0.05)
                status = foreground.returncode
                if status:
                    self.finish()
            elif action == "wait":
                status = self.collect(names)
            elif action == "finish":
                status = self.finish()
            else:
                raise ValueError(f"Unknown worker action: {action}")
            self.check_interrupt()
            return status
        except Interrupted:
            self.cancel()
            return self.signal_status or 143
        except (OSError, subprocess.SubprocessError):
            if self.owners:
                self.cancel()
            raise


if __name__ == "__main__":
    directory, script, action, *names = sys.argv[1:]
    try:
        sys.exit(Jobs(directory, script).run(action, names))
    except (OSError, subprocess.SubprocessError) as error:
        sys.exit(f"Linux candidate: {error}.")
