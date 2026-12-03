"""Drive a program on a controlling PTY. The command and token reference is in docs/lab.md."""

import base64
from contextlib import suppress
import errno
import fcntl
import json
import math
import os
from pathlib import Path
import re
import select
import signal
import stat
import struct
import subprocess
import termios
import time

from core import stop_owned_group


KEYS = {
    "enter": b"\r", "esc": b"\x1b", "tab": b"\t", "backspace": b"\x7f",
    "up": b"\x1b[A", "down": b"\x1b[B", "right": b"\x1b[C", "left": b"\x1b[D",
    "ctrl+]": b"\x1d",
}
ESCAPES = re.compile(r"\\(x[0-9a-fA-F]{2}|[rnte\\])")
ANSI = re.compile(rb"\x1b(\[[0-9;:<=>?]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\|$)|"
                  rb"[PX^_][^\x1b]*(\x1b\\|$)|[()][0-9A-Za-z]|[=>78DEHMNOcZ])")
TAIL_LIMIT = 256 * 1024
CHUNK = 16 * 1024
PASTE_LIMIT = 16 * 1024 * 1024
GRID_LIMIT = 4 * 1024 * 1024


class TuiError(Exception):
    pass


class ExitMismatch(TuiError):
    def __init__(self, actual, expected):
        super().__init__(f"the program exited with {actual}; expected {expected}")
        self.code = (128 - actual if actual < 0 else actual) or 1


def unescape(s: str) -> bytes:
    def one(m):
        e = m.group(1)
        return {"r": "\r", "n": "\n", "t": "\t", "e": "\x1b", "\\": "\\"}.get(e) or chr(int(e[1:], 16))
    return ESCAPES.sub(one, s).encode()


def key(name: str) -> bytes:
    if name in KEYS:
        return KEYS[name]
    if re.fullmatch(r"ctrl\+[a-zA-Z]", name):
        return bytes([ord(name[5].lower()) - 96])
    raise TuiError("use a supported key")


def plain(raw: bytes) -> str:
    text = ANSI.sub(b"", raw).replace(b"\r", b"").decode("utf-8", "replace")
    return "".join(c for c in text if c.isprintable() or c in "\n\t")


def seconds(text: str) -> float:
    value = float(text)
    if not math.isfinite(value) or not 0 <= value <= 300:
        raise ValueError
    return value


def dimensions(text: str) -> tuple[int, int]:
    cols, rows = map(int, text.split("x"))
    if cols <= 0 or rows <= 0 or cols * rows > 40_000:
        raise ValueError
    return cols, rows


def left(deadline: float) -> float:
    return max(0, deadline - time.monotonic())


class Mirror:
    def __init__(self, binary, env, profile, cols, rows):
        try:
            self.proc = subprocess.Popen([str(binary), profile, str(cols), str(rows)], env=env,
                                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        except OSError:
            raise TuiError("build lab_grid and check the path passed to --grid-bin") from None
        os.set_blocking(self.proc.stdin.fileno(), False)

    def close(self):
        # Closing stdin normally ends the helper. It cannot outlive a failed
        # or interrupted driver, even if it got stuck decoding output.
        self.proc.stdin.close()
        self.proc.stdout.close()
        try:
            self.proc.wait(timeout=0.25)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()

    def call(self, command: bytes, deadline: float):
        source, dest = self.proc.stdout.fileno(), self.proc.stdin.fileno()
        data = memoryview(command + b"\n")
        while data and left(deadline) and select.select([], [dest], [], left(deadline))[1]:
            try:
                data = data[os.write(dest, data):]
            except BlockingIOError:
                pass
            except BrokenPipeError:
                raise TuiError("the grid helper stopped; rebuild lab_grid and try again") from None
        if data:
            raise TuiError("the grid helper did not accept output in time")
        buf = bytearray()
        while left(deadline) and select.select([source], [], [], left(deadline))[0]:
            chunk = os.read(source, CHUNK)
            buf.extend(chunk)
            if len(buf) > GRID_LIMIT or not chunk:
                break
            if buf.endswith(b"\n"):
                return json.loads(buf)
        raise TuiError("the grid helper did not report a usable grid in time")


class Pty:
    """Own one foreground child. Read and write the master without blocking."""

    def __init__(self, argv, env, cols, rows, mirror, *, on_read=None, checkpoint=None, own_group=False):
        self.own_group = own_group
        self.mirror = mirror
        self.on_read = on_read
        self.checkpoint = checkpoint
        self.tail = bytearray()
        self.bytes_read = 0
        self.bytes_sent = 0
        self.last_write_at = None
        self.status = None
        self.after = None
        self.eof = False
        self.rate = 0
        self.next_read = 0.0
        self.pending_reply = bytearray()
        self.cached_grids = {}
        self.fd, slave = os.openpty()
        try:
            self.before = termios.tcgetattr(slave)
            self.set_size(cols, rows)
            os.set_blocking(self.fd, False)
            ready, notify = os.pipe() if own_group else (-1, -1)
            try:
                self.pid = os.fork()
                if self.pid == 0:
                    try:
                        os.close(self.fd)
                        if own_group:
                            os.close(ready)
                        os.login_tty(slave)
                        if own_group:
                            os.close(notify)
                        os.execvpe(argv[0], argv, env)
                    except BaseException:
                        os._exit(127)
                if own_group:
                    os.close(notify)
                    notify = -1
                    # EOF means login_tty created the group or the child exited.
                    os.read(ready, 1)
            finally:
                for fd in (ready, notify):
                    if fd >= 0:
                        os.close(fd)
        except BaseException:
            os.close(self.fd)
            raise
        finally:
            os.close(slave)

    def set_size(self, cols, rows):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def resize(self, cols, rows, deadline):
        if self.mirror:
            self.mirror.call(f"size {cols} {rows}".encode(), deadline)
        self.cached_grids.clear()
        self.set_size(cols, rows)

    def poll(self):
        if self.status is None:
            if self.own_group:
                info = os.waitid(os.P_PID, self.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
                if info:
                    self.status = info.si_status if info.si_code == os.CLD_EXITED else -info.si_status
                return self.status
            done, status = os.waitpid(self.pid, os.WNOHANG)
            if done:
                self.status = os.waitstatus_to_exitcode(status)
        return self.status

    def stopped(self):
        if self.status is not None:
            return False
        if self.own_group:
            info = os.waitid(os.P_PID, self.pid, os.WSTOPPED | os.WNOHANG)
            return info is not None
        done, status = os.waitpid(self.pid, os.WNOHANG | os.WUNTRACED)
        if not done:
            return False
        if os.WIFSTOPPED(status):
            return True
        self.status = os.waitstatus_to_exitcode(status)
        return False

    def signal(self, sig):
        if self.poll() is not None:
            raise TuiError("the program already exited")
        os.kill(self.pid, sig)

    def close(self):
        try:
            if self.own_group:
                stop_owned_group(self.pid)
                _, status = os.waitpid(self.pid, 0)
                self.status = os.waitstatus_to_exitcode(status)
            elif self.poll() is None:
                for sig in (signal.SIGTERM, signal.SIGCONT):
                    with suppress(ProcessLookupError):
                        os.kill(self.pid, sig)
                deadline = time.monotonic() + 0.25
                while self.poll() is None and left(deadline):
                    time.sleep(0.01)
                if self.status is None:
                    with suppress(ProcessLookupError):
                        os.kill(self.pid, signal.SIGKILL)
                    _, status = os.waitpid(self.pid, 0)
                    self.status = os.waitstatus_to_exitcode(status)
            with suppress(termios.error):
                self.after = termios.tcgetattr(self.fd)
        finally:
            os.close(self.fd)

    def pump(self, delay, deadline, writing=False):
        """Read a paced chunk and flush replies before the next scripted write."""
        if self.checkpoint:
            self.checkpoint()
        gap = left(self.next_read)
        readers = [] if self.eof or gap else [self.fd]
        writers = [] if self.eof or not (writing or self.pending_reply) else [self.fd]
        delay = min(delay, left(deadline), gap if gap and not self.eof else math.inf)
        readable, writable, _ = select.select(readers, writers, [], delay)
        if readable:
            limit = min(CHUNK, max(1, self.rate // 20)) if self.rate else CHUNK
            try:
                data = os.read(self.fd, limit)
            except BlockingIOError:
                data = None
            except OSError as e:
                if e.errno != errno.EIO:
                    raise
                data = b""  # Linux returns EIO after the last slave closes.
            if data == b"":
                self.eof = True
            if data:
                if self.on_read:
                    self.on_read(data, time.monotonic_ns())
                self.bytes_read += len(data)
                self.tail.extend(data)
                del self.tail[:-TAIL_LIMIT]
                self.cached_grids.clear()
                if self.rate:
                    self.next_read = time.monotonic() + len(data) / self.rate
                if self.mirror:
                    answer = self.mirror.call(b"feed " + base64.b64encode(data), deadline)
                    self.pending_reply.extend(base64.b64decode(answer))
                    if len(self.pending_reply) > TAIL_LIMIT:
                        raise TuiError("the program did not read the host replies")
            if self.eof:
                self.pending_reply.clear()
                return True, False
        if writable and self.pending_reply:
            try:
                del self.pending_reply[:os.write(self.fd, self.pending_reply)]
            except BlockingIOError:
                pass
        return bool(readable), bool(writable and not self.pending_reply)

    def drain(self, deadline):
        while left(deadline) and self.pump(0, deadline)[0]:
            pass

    def send(self, data, deadline):
        data = memoryview(data)
        while data and left(deadline) and not self.eof:
            _, writable = self.pump(0.05, deadline, writing=True)
            if writable and left(deadline):
                try:
                    if self.own_group:
                        self.last_write_at = time.monotonic_ns()
                    count = os.write(self.fd, data[:4096])
                    self.bytes_sent += count
                    data = data[count:]
                except BlockingIOError:
                    pass
        if data:
            raise TuiError("the program did not accept input in time")

    def settle(self, duration, deadline):
        end = min(time.monotonic() + duration, deadline)
        while left(end) and not self.eof:
            self.pump(0.05, end)

    def grid(self, deadline, *, visible_only=False):
        if not self.mirror:
            raise TuiError("build lab_grid and pass its path with --grid-bin")
        if visible_only not in self.cached_grids:
            command = b"visible-grid" if visible_only else b"grid"
            self.cached_grids[visible_only] = self.mirror.call(command, deadline)
        return self.cached_grids[visible_only]

    def wait(self, predicate, deadline, *, after_exit=False):
        while left(deadline):
            self.drain(deadline)
            if left(deadline) and predicate(deadline) and left(deadline):
                return
            if self.eof and self.poll() is not None and not after_exit:
                raise TuiError("the program exited before the check passed")
            self.pump(0.05, deadline)
        raise TuiError("the check did not pass in time")

    def expect_exit(self, expected, deadline):
        # Child exit alone is not enough: the final mode resets can still be
        # waiting in the PTY's output queue.
        self.wait(lambda _: self.poll() is not None and self.eof, deadline, after_exit=True)
        if self.status != expected:
            raise ExitMismatch(self.status, expected)


def grid_text(grid):
    return ["".join(row).rstrip() for row in grid["cells"]]


def host_modes(grid):
    return {k: grid[k] for k in ("modes", "alternate", "kitty")}


def write_private(path: Path, data: bytes):
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as out:
        out.write(data)


class Script:
    def __init__(self, pty, *, legacy, server, capture):
        self.pty = pty
        self.legacy = legacy
        self.server = server
        self.capture = capture
        self.grids = {}
        self.last_grid = None
        self.expected_exit = 0
        self.initial_modes = None
        self.final_modes = None
        self.termios_restored = None

    def execute(self, kind, arg, deadline):
        pty = self.pty
        if kind == "text":
            pty.send(unescape(arg), deadline)
        elif kind == "key":
            pty.send(key(arg), deadline)
        elif kind == "bytes":
            pty.send(bytes.fromhex(arg), deadline)
        elif kind == "focus":
            try:
                data = {"in": b"\x1b[I", "out": b"\x1b[O"}[arg]
            except KeyError:
                raise ValueError from None
            pty.send(data, deadline)
        elif kind == "paste":
            with os.fdopen(os.open(arg, os.O_RDONLY | os.O_NONBLOCK), "rb") as f:
                if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
                    raise TuiError("use a regular file for the paste")
                data = f.read(PASTE_LIMIT + 1)
            if len(data) > PASTE_LIMIT:
                raise TuiError("the paste is larger than 16 MiB")
            pty.send(b"\x1b[200~" + data + b"\x1b[201~", deadline)
        elif kind in ("wait", "wait-bytes"):
            if kind == "wait":
                if not arg:
                    raise ValueError
                pty.wait(lambda _: arg in plain(pty.tail), deadline)
            else:
                marker = bytes.fromhex(arg)
                if not marker:
                    raise ValueError
                pty.wait(lambda _: marker in pty.tail, deadline)
        elif kind in ("wait-grid", "wait-grid-absent", "wait-grid-lines", "wait-cell", "wait-cursor"):
            self.wait_grid(kind, arg, deadline)
        elif kind == "grid":
            if not re.fullmatch(r"[\w-]{1,64}", arg, re.ASCII) or len(self.grids) >= 16:
                raise TuiError("use up to 16 grid names with letters, digits, hyphens or underscores")
            pty.drain(deadline)
            grid = pty.grid(deadline)
            if self.capture:
                self.grids[arg] = grid
        elif kind in ("sleep", "pause"):
            duration = seconds(arg)
            if duration > left(deadline):
                raise TuiError("increase --timeout or shorten the pause")
            if kind == "pause":
                time.sleep(duration)
            else:
                pty.settle(duration, deadline)
        elif kind == "rate":
            rate = int(arg)
            if rate < 0:
                raise ValueError
            pty.rate, pty.next_read = rate, 0.0
        elif kind == "resize":
            pty.drain(deadline)
            pty.resize(*dimensions(arg), deadline)
        elif kind == "signal":
            name = arg.removeprefix("SIG")
            if name not in {"HUP", "INT", "QUIT", "TERM", "TSTP", "STOP", "CONT", "WINCH", "USR1", "USR2"}:
                raise TuiError("use a supported signal")
            pty.signal(signal.Signals[f"SIG{name}"])
        elif kind == "detach" and not arg:
            if self.legacy:
                pty.send(b"\x1d", deadline)
                pty.settle(0.3, deadline)
                pty.send(b"d", deadline)
            else:
                pty.send(b"\x1dd", deadline)
        elif kind == "wait-exit":
            self.expected_exit = int(arg)
            pty.expect_exit(self.expected_exit, deadline)
        elif kind in ("restored", "suspended") and not arg:
            if kind == "suspended":
                pty.wait(lambda _: pty.stopped(), deadline)
                pty.drain(deadline)
            else:
                pty.expect_exit(self.expected_exit, deadline)
            self.measure_restoration(deadline)
            if not self.termios_restored:
                raise TuiError("the program did not restore the PTY settings")
            if not pty.mirror:
                raise TuiError("pass --grid-bin to check the host modes as well as the PTY settings")
            if self.final_modes != self.initial_modes:
                raise TuiError("the program did not restore the host modes")
        elif kind in ("wait-session", "wait-target", "wait-split", "wait-capture", "relay-drop", "wait-relay"):
            if self.server is None:
                raise TuiError("run the server checks with lab tui")
            pty.wait(self.server.check(kind, arg), deadline, after_exit=True)
        else:
            raise TuiError("use a token listed in docs/lab.md")

    def measure_restoration(self, deadline):
        self.termios_restored = self.pty.before == termios.tcgetattr(self.pty.fd)
        if self.pty.mirror:
            self.final_modes = host_modes(self.pty.grid(deadline))

    def wait_grid(self, kind, arg, deadline):
        expected = None
        if kind in ("wait-grid", "wait-grid-absent"):
            if not arg:
                raise ValueError
        elif kind == "wait-grid-lines":
            expected = unescape(arg).decode().split("\n")
            if len(expected) < 2 or not all(expected):
                raise ValueError
        elif kind == "wait-cell" or arg != "hidden":
            pos, _, marker = arg.partition(":") if kind == "wait-cell" else (arg, "", "")
            x, y = map(int, pos.split(","))
            if min(x, y) < 0 or (kind == "wait-cell" and not marker):
                raise ValueError
            expected = [x, y]

        def matches(end):
            grid = self.pty.grid(end, visible_only=kind == "wait-grid-lines")
            if kind in ("wait-grid", "wait-grid-absent"):
                present = any(arg in row for row in grid_text(grid))
                ok = present == (kind == "wait-grid")
            elif kind == "wait-grid-lines":
                rows = [row.strip() for row in grid_text(grid)]
                ok = any(rows[i:i + len(expected)] == expected for i in range(len(rows) - len(expected) + 1))
            elif kind == "wait-cursor":
                ok = grid["cursor"] == expected
            else:
                x, y = expected
                cells = grid["cells"]
                ok = y < len(cells) and x < len(cells[y]) and bool(cells[y][x]) and "".join(cells[y][x:]).startswith(marker)
            if ok and self.capture:
                self.last_grid = grid
            return ok

        self.pty.wait(matches, deadline)


def drive(argv, env, tokens, out, cols=120, rows=40, *, grid_bin=None, profile="silent", timeout=15,
          capture=True, synthetic=False, seed=0, server=None, checkpoint=None):
    """Run one script. Failure never saves raw output or prints token values."""
    legacy = grid_bin is None and all(t.partition(":")[0] in {"text", "key", "paste", "wait", "sleep", "detach"}
                                      for t in tokens)
    out = Path(out)
    for path in out.parent.iterdir():
        if path.name.startswith(out.name + ".grid-") and path.suffix == ".json":
            path.unlink()
    for suffix in (".txt", ".raw", ".result.json", ".last-grid.json"):
        out.with_name(out.name + suffix).unlink(missing_ok=True)

    mirror = pty = script = None
    step = 0
    completed = False
    problem = None
    failure_code = 1
    try:
        if grid_bin:
            mirror = Mirror(grid_bin, env, profile, cols, rows)
            initial_modes = host_modes(mirror.call(b"grid", time.monotonic() + timeout))
        if checkpoint:
            checkpoint()
        pty = Pty(argv, env, cols, rows, mirror, checkpoint=checkpoint)
        script = Script(pty, legacy=legacy, server=server, capture=capture)
        if mirror:
            script.initial_modes = initial_modes
        if legacy:
            pty.settle(2, time.monotonic() + timeout)
        for step, token in enumerate(tokens, start=1):
            kind, _, arg = token.partition(":")
            due = time.monotonic() + timeout
            script.execute(kind, arg, due)
            if legacy:
                pty.settle(0.3, due)
        step = len(tokens) + 1
        due = time.monotonic() + timeout
        pty.expect_exit(script.expected_exit, due)
        script.measure_restoration(due)
        completed = True
    except ExitMismatch as e:
        problem, failure_code = str(e), e.code
    except TuiError as e:
        problem = str(e)
    except (OSError, ValueError, KeyError, TypeError, termios.error):
        problem = "check the token arguments and the lab's files, then try again"
    finally:
        try:
            if pty:
                pty.close()
        finally:
            if mirror:
                mirror.close()
        if problem is not None:
            print(f"PTY step {step} failed: {problem}.")
        show_text = pty and capture and (completed or synthetic)
        if show_text:
            write_private(out.with_name(out.name + ".txt"), plain(pty.tail).encode())
        elif pty and capture:
            write_private(out.with_name(out.name + ".txt"), b"[output hidden; use --synthetic for fixtures]\n")
        if pty and capture and completed:
            write_private(out.with_name(out.name + ".raw"), pty.tail)
        if script and capture and (completed or synthetic):
            for name, grid in script.grids.items():
                write_private(out.with_name(f"{out.name}.grid-{name}.json"), json.dumps(grid, ensure_ascii=False).encode())
            if script.last_grid is not None:
                write_private(out.with_name(out.name + ".last-grid.json"),
                              json.dumps(script.last_grid, ensure_ascii=False).encode())
        result = {"seed": seed, "ok": completed, "step": step, "reason": problem, "exit": pty.status if pty else None,
                  "input_bytes": pty.bytes_sent if pty else 0, "output_bytes": pty.bytes_read if pty else 0,
                  "retained_bytes": len(pty.tail) if show_text else 0,
                  "termios_restored": pty.before == pty.after if pty and pty.after is not None else None,
                  "initial_modes": script.initial_modes if script else None, "final_modes": script.final_modes if script else None}
        write_private(out.with_name(out.name + ".result.json"), (json.dumps(result, indent=2) + "\n").encode())
    return 0 if completed else failure_code
