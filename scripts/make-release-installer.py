#!/usr/bin/env python3
"""Render a standalone signed-release installer from trusted local inputs."""

import argparse
from pathlib import Path
import sys


SCRIPTS = Path(__file__).resolve().parent
MARKER = "# @EMBED_TRUSTED_FILES@\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("allowed_signers", type=Path, help="trusted OpenSSH signer list to embed")
    parser.add_argument("output", type=Path, help="path for a new standalone shell script")
    args = parser.parse_args()
    try:
        template = (SCRIPTS / "install-release.in.sh").read_text(encoding="utf-8")
        if template.count(MARKER) != 1:
            raise ValueError("The installer template must contain one trusted-files marker.")
        signers = args.allowed_signers.read_bytes()
        if not signers.strip():
            raise ValueError("Supply a nonempty trusted signer list.")
        sources = {"allowed-signers-v1": signers}
        for name in ("release_generations.py", "release_manifest.py", "release_ownership.py",
                     "release_payload.py", "release_verify.py"):
            sources[name] = (SCRIPTS / name).read_bytes()
        files = "trusted_files = {\n" + "".join(f"    {name!r}: {data!r},\n" for name, data in sources.items()) + "}\n"
        with args.output.open("x", encoding="utf-8") as output:
            output.write(template.replace(MARKER, files))
    except (OSError, ValueError) as error:
        sys.exit(f"make-release-installer: {error}")


if __name__ == "__main__":
    main()
