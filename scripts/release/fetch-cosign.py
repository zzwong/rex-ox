#!/usr/bin/env python3
"""Download the reviewed Cosign binary for this Linux architecture."""

from pathlib import Path
import platform
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from release_verify import COSIGN_VERSION, MAX_COSIGN_BYTES, _check_cosign


def fetch(output):
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine())
    if platform.system() != "Linux" or arch is None:
        raise ValueError("Use the reviewed Cosign on x86-64 or AArch64 Linux.")
    if output.name != "cosign" or output.exists() or output.is_symlink():
        raise ValueError("Choose a new path named cosign in a private directory.")
    with tempfile.TemporaryDirectory(prefix="cosign-download-", dir=output.parent) as directory:
        download = Path(directory) / "cosign"
        url = f"https://github.com/sigstore/cosign/releases/download/v{COSIGN_VERSION}/cosign-linux-{arch}"
        subprocess.run(["curl", "-q", "--fail", "--silent", "--show-error", "--location",
                        "--proto", "=https", "--proto-redir", "=https", "--max-time", "120",
                        "--max-filesize", str(MAX_COSIGN_BYTES), "--output", download, "--", url], check=True)
        # _check_cosign looks up an executable but does not run it. Keep these
        # bytes private until they match the pin used by the installer.
        download.chmod(0o500)
        _check_cosign(search_path=directory)
        output.hardlink_to(download)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: fetch-cosign.py NEW_DIRECTORY/cosign")
    try:
        fetch(Path(sys.argv[1]))
    except subprocess.CalledProcessError:
        sys.exit("Could not download the reviewed Cosign binary.")
    except (OSError, ValueError) as error:
        sys.exit(f"Fetch Cosign: {error}")
