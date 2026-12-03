"""OSC 7577 fixture for a disposable Rex lab; see docs/lab.md."""

import base64
import hashlib
import os
import sys
import time
from pathlib import Path


def report(token, field):
    body = f"pid={os.getpid()}:time={int(time.time())}:{field}"
    digest = hashlib.sha256(f"{body}:{token}".encode()).hexdigest()
    sys.stdout.write(f"\x1b]7577;{body}:mac={digest}\x1b\\")
    sys.stdout.flush()


def b64(value):
    return base64.b64encode(os.fsencode(value)).decode("ascii")


def main():
    work = Path.cwd()
    if not (work / ".resume-demo-workspace").is_file():
        sys.exit("run only in a prepared, disposable resume-demo workspace")
    if sys.argv[1:] == ["--restored"]:
        # A second launch adds a second line rather than masking a retry.
        with (work / "restored.count").open("a") as out:
            out.write("1\n")
        return
    if sys.argv[1:]:
        sys.exit("unexpected resume-demo arguments")
    token = os.environ.pop("OSC7577_TOKEN", None)
    argv = ",".join(map(b64, ("resume-demo", "-I", "fixture.py", "--restored")))
    field = f"argv={argv}:cwd={b64(work)}"
    if token:
        report(token, field)
    (work / "reporter.pid").write_text(f"{os.getpid()}\n")
    (work / "osc-supported").write_text(f"{int(bool(token))}\n")
    while True:
        for signal, body in (("report", field), ("clear", "clear=1")):
            trigger = work / signal
            if trigger.is_file():
                if token:
                    report(token, body)
                trigger.unlink()
        time.sleep(0.05)


if __name__ == "__main__":
    main()
