#!/usr/bin/env python3
"""Run and collect the native release workers across hosted runner steps."""

from contextlib import contextmanager, ExitStack, suppress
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
import uuid


TIMEOUTS = dict.fromkeys(("packages", "rust", "smoke-image", "ubuntu-image", "debian-image"), 10 * 60)
# A cold Fedora build also installs RPM tooling and its dependencies from mirrors.
TIMEOUTS["rpm-image"] = 30 * 60
FOREGROUND = ("tar", "rpm")
WORKERS = (*FOREGROUND, *TIMEOUTS)
SIGNALS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
DOCKER_LABEL = "io.rex-ox.release-job"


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
    # Allow the helper's create timeout to elapse before killing its client.
    CREATE_LOCK_WAIT = 35
    CREATE_RECONCILE_WAIT = 10

    def __init__(self, directory, script):
        self.directory = Path(directory)
        self.script = script
        self.cancelled = self.directory / "cancelled"
        self.foreground_failed = self.directory / "foreground-failed"
        self.signal_status = 0
        self.owners = []
        for sig in SIGNALS:
            signal.signal(sig, self.interrupt)

    def interrupt(self, signum, _frame):
        self.signal_status = self.signal_status or 128 + signum

    def check_interrupt(self):
        if self.signal_status or self.cancelled.exists():
            raise Interrupted

    def stopping(self):
        return self.signal_status or self.cancelled.exists() or self.foreground_failed.exists()

    def path(self, name, suffix):
        return self.directory / f"{name}.{suffix}"

    def start(self, names):
        with self.registration_lock():
            for name in names:
                self.check_interrupt()
                with self.path(name, "lock").open("ab") as lock:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    self.path(name, "status").unlink(missing_ok=True)
                    self.path(name, "reported").unlink(missing_ok=True)
                    with self.path(name, "log").open("wb") as log:
                        # Keep the lock until the supervisor has cleaned up and recorded the result.
                        command = [sys.executable, "-I", "-B", __file__, str(self.directory), self.script,
                                   "supervise", name]
                        self.owners.append(subprocess.Popen(command, pass_fds=(lock.fileno(),),
                                                           start_new_session=True, stdin=subprocess.DEVNULL,
                                                           stdout=log, stderr=subprocess.STDOUT))

    @contextmanager
    def exclusive_lock(self, path):
        with path.open("ab") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    def registration_lock(self):
        return self.exclusive_lock(self.directory / "registration.lock")

    @contextmanager
    def docker_lock(self, owner):
        deadline = time.monotonic() + self.CREATE_LOCK_WAIT
        with owner.with_suffix(".docker.lock").open("ab") as lock:
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    if time.monotonic() >= deadline:
                        raise TimeoutError("timed out waiting for the Docker create lock") from None
                    time.sleep(0.05)
            yield

    def reconcile_docker_create(self, record):
        pending = record.suffix == ".pending"
        lookup = ["docker", "container", "ls", "--all", "--quiet", "--no-trunc", "--filter",
                  f"label={DOCKER_LABEL}={record.stem}"]
        deadline = time.monotonic() + self.CREATE_RECONCILE_WAIT
        while True:
            remaining = deadline - time.monotonic()
            if pending and remaining <= 0:
                raise TimeoutError(f"Docker create {record.stem} did not become visible within "
                                   f"{self.CREATE_RECONCILE_WAIT}s; kept pending ownership")
            try:
                ids = subprocess.check_output(lookup, text=True, timeout=remaining if pending else 30).splitlines()
            except subprocess.SubprocessError:
                if not pending:
                    raise
            else:
                if not pending or ids:
                    break
            time.sleep(max(0, min(0.25, deadline - time.monotonic())))
        if any(not re.fullmatch(r"[0-9a-f]{64}", cid) for cid in ids):
            raise ValueError("Docker returned an invalid container ID")
        if ids:
            if pending:
                # Keep the observation if cleanup is interrupted after Docker removes the container.
                record = record.rename(record.with_suffix(".created"))
            subprocess.run(["docker", "container", "rm", "--force", "--volumes", *ids], check=True, timeout=30)
        record.unlink()

    def reconcile_docker(self, name):
        def report(error):
            print(f"Linux candidate: could not reconcile {name} containers: {error}.", file=sys.stderr, flush=True)

        result = 0
        for owner in self.directory.glob(f"{name}.*.docker"):
            if not re.fullmatch(rf"{name}\.[0-9a-f]{{32}}\.docker", owner.name):
                continue
            try:
                with self.docker_lock(owner):
                    if not owner.exists():
                        continue
                    # Prevent a worker from issuing another create after cleanup begins.
                    owner.write_bytes(b"closed\n")
                    records_ok = True
                    for record in self.directory.glob(f"{owner.stem}.*"):
                        if not re.fullmatch(rf"{re.escape(owner.stem)}\.[0-9a-f]{{32}}\.(?:pending|created)",
                                            record.name):
                            continue
                        try:
                            self.reconcile_docker_create(record)
                        except (OSError, ValueError, subprocess.SubprocessError) as error:
                            report(error)
                            records_ok = False
                    if records_ok:
                        owner.unlink()
                    else:
                        result = 1
            except OSError as error:
                report(error)
                result = 1
        return result

    def supervise(self, name):
        # Adopt even children that leave the worker's process group.
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))
        start = time.monotonic()
        timeout = TIMEOUTS.get(name)
        owner = self.path(f"{name}.{uuid.uuid4().hex}", "docker") if name in FOREGROUND else None
        status = 0
        if self.stopping():
            status = self.signal_status or 143
        else:
            env = None
            if owner is not None:
                owner.write_bytes(b"open\n")
                env = os.environ | {"HOSTED_DOCKER_OWNER": str(owner)}
            process = subprocess.Popen(["bash", self.script, f"worker-{name}"], start_new_session=True, env=env)
            while not child_exited(process.pid):
                if self.stopping():
                    status = self.signal_status or 143
                    break
                if timeout is not None and time.monotonic() - start >= timeout:
                    status = 124
                    break
                time.sleep(0.05)
            # Let Docker finish any in-flight create before killing its client, even
            # if the worker shell already exited. Block new creates until reaping ends.
            lock_failed = False
            with ExitStack() as locks:
                if owner is not None:
                    try:
                        locks.enter_context(self.docker_lock(owner))
                    except OSError as error:
                        print(f"Linux candidate: could not lock {name} Docker creation: {error}.", file=sys.stderr)
                        lock_failed = True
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
            if lock_failed:
                status = status or 1
            elif owner is not None:
                cleanup = self.reconcile_docker(name)
                status = status or cleanup
        if status and name in FOREGROUND:
            # Stop unused workers even if the step that launched this one died.
            self.foreground_failed.touch()
        self.path(name, "status").write_text(f"{status} {int(time.monotonic() - start)}\n")
        return status

    def collect(self, names, *, cancelling=False, pending=False):
        result = 0
        for name in names:
            try:
                status = self.collect_one(name, cancelling=cancelling, pending=pending)
            except OSError as error:
                print(f"Linux candidate: could not collect {name}: {error}.", file=sys.stderr)
                status = 1
            result = result or status
        return result

    @staticmethod
    def print_log(log):
        sys.stdout.flush()
        shutil.copyfileobj(log, sys.stdout.buffer)
        sys.stdout.buffer.flush()

    def collect_one(self, name, *, cancelling=False, pending=False, live=False):
        start = time.monotonic()
        try:
            lock = self.path(name, "lock").open("rb")
        except FileNotFoundError:
            print(f"Linux candidate: {name} was not started.", file=sys.stderr)
            return 1
        with lock, ExitStack() as logs:
            log = logs.enter_context(self.path(name, "log").open("rb")) if live else None
            while True:
                if not cancelling:
                    self.check_interrupt()
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    if log is not None:
                        self.print_log(log)
                    time.sleep(0.05)
            # A reported worker status does not prove the daemon was reachable.
            cleanup = self.reconcile_docker(name) if pending and name in FOREGROUND else 0
            if pending and self.path(name, "reported").exists():
                return cleanup
            if log is None:
                log = logs.enter_context(self.path(name, "log").open("rb"))
            self.print_log(log)
            match = None
            record_path = self.path(name, "status")
            if record_path.is_file():
                with suppress(OSError), record_path.open("rb") as record:
                    match = re.fullmatch(rb"(0|[1-9][0-9]{0,2}) (0|[1-9][0-9]{0,9})\n", record.read(32))
            if match is None or int(match[1]) > 255:
                print(f"Linux candidate: {name} did not record a valid exit status.", file=sys.stderr)
                status = 1
            else:
                status, elapsed = map(int, match.groups())
                print(f"Linux candidate: {name} ran for {elapsed}s; waited {int(time.monotonic() - start)}s; "
                      f"exit status {status}.", flush=True)
            self.path(name, "reported").touch()
            return status or cleanup

    def finish(self, *, cancelling=False):
        with self.registration_lock():
            started = [name for name in WORKERS if self.path(name, "lock").exists()]
        return self.collect(started, cancelling=cancelling, pending=True)

    def cancel(self):
        with self.registration_lock():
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
            if action == "finish":
                # Finish may have to retry cleanup after an earlier cancellation.
                status = self.finish(cancelling=self.cancelled.exists())
                return self.signal_status or status
            self.check_interrupt()
            if action == "start":
                self.start(names)
                status = 0
            elif action == "overlap":
                foreground_name, *background = names
                self.start([*background, foreground_name])
                status = self.collect_one(foreground_name, live=True)
                if status:
                    try:
                        self.cancel()
                    except OSError as error:
                        print(f"Linux candidate: could not cancel remaining workers: {error}.", file=sys.stderr)
                    return status
                self.owners[-1].wait()
            elif action in ("wait", "require"):
                status = self.collect(names)
            else:
                raise ValueError(f"Unknown worker action: {action}")
            self.check_interrupt()
            return status
        except Interrupted:
            # A worker waiting on a dependency must not try to join its own supervisor.
            if action != "require":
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
