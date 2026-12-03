"""Synthetic pane programs for the PTY review matrix."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import sys
from threading import Thread
import time
import tty


def show(text):
    os.write(1, text.encode("ascii"))


def report(state, progress=None):
    fields = f"state={state}" + (f":progress={progress}" if progress is not None else "")
    show(f"\x1b]7501;{fields}\x1b\\")


def receive(mode, mailbox=None):
    show(f"{mode.upper()}-READY\r\n")
    while data := os.read(0, 1024):
        for key in data:
            if mode == "editor" and key in b"jkx":
                mailbox.with_suffix("." + chr(key)).touch()
            if key == ord("j"):
                show(f"{mode.upper()}-INPUT\r\n")


def wait_for_key(mailbox, key):
    while not mailbox.with_suffix("." + key).exists():
        time.sleep(0.05)


def build(mailbox):
    report("working", 35)
    show("BUILD-READY\r\n")
    wait_for_key(mailbox, "j")
    report("blocked", 60)
    show("\a")
    wait_for_key(mailbox, "k")
    report("done")
    wait_for_key(mailbox, "x")


def listen(receipt):
    with socket.socket(socket.AF_INET6, socket.SOCK_STREAM) as v6, socket.socket() as v4:
        v6.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        v4.bind(("127.0.0.1", 0))
        port = v4.getsockname()[1]
        v6.bind(("::1", port))
        v4.listen()
        v6.listen()
        report("working")
        pending = receipt.with_suffix(".pending")
        pending.write_text(json.dumps(port))
        pending.replace(receipt)
        receive("listener")


class FixtureHTTP(BaseHTTPRequestHandler):
    def do_GET(self):
        family = "v4" if self.server.address_family == socket.AF_INET else "v6"
        body = f"LAB-HTTP-{family} {self.path}".encode("ascii")
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class IPv6HTTP(ThreadingHTTPServer):
    address_family = socket.AF_INET6


def forwarding(port):
    with ThreadingHTTPServer(("127.0.0.1", port), FixtureHTTP) as v4, IPv6HTTP(("::1", port), FixtureHTTP) as v6:
        for server in (v4, v6):
            Thread(target=server.serve_forever, daemon=True).start()
        report("working")
        receive("forwarding")


def main(mode, path):
    tty.setraw(0)
    mailbox = Path(path)
    if mode == "build":
        build(mailbox)
    elif mode == "listener":
        listen(mailbox)
    elif mode == "forwarding":
        forwarding(int(path))
    else:
        if mode == "picker":
            report("blocked", 60)
        elif mode == "atlas":
            report("working", 15)
        receive(mode, mailbox)


if __name__ == "__main__":
    main(*sys.argv[1:])
