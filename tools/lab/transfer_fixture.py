"""Bounded file fixtures and observations shared by the transfer labs."""

from collections import Counter
import hashlib
import re
import time

MIB = 1 << 20
BYTE_CAP = 100 * MIB
ENTRY_CAP = 4096
TRANSFER_TIMEOUT = 90
UPLOAD = "com.superlogical.fs.upload_begin"
DOWNLOAD = "com.superlogical.fs.download_begin"


def sparse_file(path, size):
    with path.open("wb") as stream:
        stream.write(b"fixture start\n")
        tail = b"fixture end\n"
        stream.seek(size - len(tail))
        stream.write(tail)
    return path


def entry_tree(path, entries):
    path.mkdir()
    (path / "empty").mkdir()
    for n in range(entries - 2):
        (path / f"entry-{n:04}").write_bytes(f"fixture {n}\n".encode())
    return path


def contents(path):
    """Map every entry, including the root and empty directories, to its type or hash."""
    manifest = {}
    for entry in [path, *path.rglob("*")]:
        relative = entry.relative_to(path)
        if entry.is_symlink():
            raise AssertionError(f"unexpected symlink in transfer output: {entry.name}")
        if entry.is_dir():
            manifest[relative] = None
        elif entry.is_file():
            with entry.open("rb") as stream:
                manifest[relative] = hashlib.file_digest(stream, "sha256").digest()
        else:
            raise AssertionError(f"unexpected entry type: {entry}")
    return manifest


def names(directory):
    return {entry.name for entry in directory.iterdir()}


def wait_until(read, timeout, description):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := read():
            return result
        time.sleep(0.01)
    raise AssertionError(f"did not observe {description} within {timeout:g} s")


class TransferAudit:
    def __init__(self, lab_dir):
        self.log = lab_dir / "logs/relay.log"
        self.offset = self.log.stat().st_size

    def read(self):
        with self.log.open("rb") as stream:
            stream.seek(self.offset)
            return stream.read().decode()

    def requests(self):
        return Counter(re.findall(r" control up request (com\.superlogical\.fs\.(?:upload|download)_begin) ",
                                  self.read()))

    def revisions(self):
        return set(map(int, re.findall(r" control down welcome r(\d+)$", self.read(), re.M)))

    def arm_receipt_hold(self, lab):
        from lab import relay_settings

        relay_settings(lab, hold_bytes_close=True)
        wait_until(lambda: "hold bytes close armed\n" in self.read(), 5, "the receipt hold arming")

    def wait_held_receipt(self, published):
        wait_until(published.is_file, 20, "the server publishing the receipt fixture")
        wait_until(lambda: re.search(r" data down held bytes close$", self.read(), re.M), 10,
                   "the relay holding the normal close")
