"""Render the project page using the selected stable release's quick start."""

from html import escape
from pathlib import Path
import re
import sys

tag, release = sys.argv[1:]
if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
    sys.exit("Expected a stable release tag.")

readme = (Path(release) / "README.md").read_text(encoding="utf-8")
install = re.search(r"^## Install\n\n```sh\n([^\n]+)\n```$", readme, re.MULTILINE)
if not install or "https://zzwong.github.io/rex-ox/install.sh" not in install[1]:
    sys.exit("Review the installer example in the release README before publishing.")
for example in ("rex-tui attach work", "rex-tui ls", "Ctrl+Shift+K", "Ctrl+Shift+O"):
    if example not in readme:
        sys.exit(f"Review the first session instructions. The release README no longer mentions {example}.")

template = Path(__file__).with_name("index.html").read_text(encoding="utf-8")
print(template.replace("@TAG@", tag).replace("@INSTALL@", escape(install[1])), end="")
