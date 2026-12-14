"""Keep Xlib in a helper: a fatal X I/O error must not exit the lab owner."""

import ctypes
import json
import os
import select
import subprocess
import sys
import time
from pathlib import Path


class Image(ctypes.Structure):
    _fields_ = [("width", ctypes.c_int), ("height", ctypes.c_int), ("xoffset", ctypes.c_int),
                ("format", ctypes.c_int), ("data", ctypes.c_void_p), ("byte_order", ctypes.c_int),
                ("bitmap_unit", ctypes.c_int), ("bitmap_bit_order", ctypes.c_int), ("bitmap_pad", ctypes.c_int),
                ("depth", ctypes.c_int), ("bytes_per_line", ctypes.c_int)]


def first_pixels(display, width, y):
    x, dpy = display.x, display.dpy
    ulong, integer = ctypes.c_ulong, ctypes.c_int
    image_ptr = ctypes.POINTER(Image)
    x.XGetImage.argtypes = [ctypes.c_void_p, ulong, integer, integer, ctypes.c_uint, ctypes.c_uint, ulong, integer]
    x.XGetImage.restype = image_ptr
    x.XDestroyImage.argtypes = [image_ptr]
    root = x.XDefaultRootWindow(dpy)

    def changed():
        image = x.XGetImage(dpy, root, 0, y, width, 1, ulong(-1).value, 2)  # ZPixmap
        if not image:
            raise OSError("Could not read the private display.")
        try:
            return any(ctypes.string_at(image.contents.data, image.contents.bytes_per_line))
        finally:
            x.XDestroyImage(image)

    if changed():
        return False
    print("true", flush=True)
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if changed():
            return time.monotonic_ns()
        time.sleep(.002)
    return None


def focus_pid(display, pid, width, height):
    windows = display.windows(pid=pid)
    return len(windows) == 1 and display._focus(windows[0][0], size=(width, height))


class BenchX11:
    def __init__(self, env):
        self.child = subprocess.Popen([sys.executable, "-I", "-B", __file__], env=env, text=True,
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def request(self, *args):
        self.child.stdin.write(json.dumps(args) + "\n")
        self.child.stdin.flush()
        return self.reply()

    def reply(self, timeout=5):
        if not select.select([self.child.stdout], [], [], timeout)[0]:
            raise TimeoutError("Xvfb input helper did not reply")
        reply = self.child.stdout.readline()
        if not reply:
            raise OSError("Xvfb input helper exited")
        return json.loads(reply)

    def focus_fullscreen(self, title, width, height):
        return self.request("focus", title, width, height)

    def focus_pid(self, pid, width, height):
        return self.request("focus-pid", pid, width, height)

    def window_owners(self):
        return self.request("window-owners")

    def focus_window(self, wid, size):
        return self.request("focus-window", wid, size)

    def open_window(self):
        return self.request("open-window")

    def watch_pixels(self, width, y):
        if not self.request("pixels", width, y):
            raise OSError("The private display was not blank before launch.")

    def tap(self, key):
        return self.request("key", key)

    def timed_chord(self, *names):
        return self.request("chord", names)

    def move(self, x, y):
        self.request("move", x, y)

    def timed_click(self):
        return self.request("click")

    def resize_pid(self, pid, width, height):
        return self.request("resize-pid", pid, width, height)

    def close(self):
        try:
            self.child.stdin.close()
            self.child.wait(timeout=3)
        finally:
            if self.child.poll() is None:
                self.child.kill()
                self.child.wait()
            self.child.stdout.close()


def serve():
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from xtest import X11
    display = X11(os.environ["DISPLAY"])

    def chord(names):
        at = time.monotonic_ns()
        display.chord(names)
        return at

    def click():
        display.button(1, True)
        at = time.monotonic_ns()
        display.button(1, False)
        return at

    def resize(pid, width, height):
        windows = display.windows(pid=pid)
        if len(windows) != 1:
            raise OSError(f"expected one X11 window for pid {pid}")
        window, _ = windows[0]
        at = time.monotonic_ns()
        if not display._focus(window, size=(width, height)):
            raise OSError(f"cannot resize X11 window {window}")
        return at

    def open_window():
        display.run(["ctrl+shift+p", "text:New Window"])
        return display.tap("Return")

    try:
        display.require_xtest()
        operations = {"focus": display.focus_fullscreen, "key": display.tap, "chord": chord, "move": display.move,
                      "click": click, "resize-pid": resize, "focus-pid": lambda *args: focus_pid(display, *args),
                      "pixels": lambda *args: first_pixels(display, *args),
                      "window-owners": display.named_window_owners,
                      "focus-window": lambda wid, size: display._focus(wid, size=size), "open-window": open_window}
        for line in sys.stdin:
            op, *args = json.loads(line)
            result = operations[op](*args)
            print(json.dumps(result), flush=True)
    finally:
        display.close()


if __name__ == "__main__":
    serve()
