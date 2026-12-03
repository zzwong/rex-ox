"""Private socket roots for unit-test peers, not real lab launches."""

import os
import tempfile
from contextlib import contextmanager
from pathlib import Path


@contextmanager
def socket_directory(*paths, parent=None):
    """Reserve a directory where every relative socket path fits in sun_path."""
    if parent is None:
        parent = os.environ.get("TMPDIR") or "/var/tmp"
    # Resolve the candidate as Lab does; a short symlink isn't a short lab root.
    for base in dict.fromkeys((Path(parent).resolve(), Path("/var/tmp"))):
        with tempfile.TemporaryDirectory(prefix="rex-test-", dir=base) as directory:
            root = Path(directory)
            if all(len(os.fsencode(root / name)) <= 107 for name in paths):
                yield root
                return
    raise ValueError("Fixture socket paths do not fit under /var/tmp")
