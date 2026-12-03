"""Fontconfig access to host fonts with lab-local settings and caches."""

import os
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path


def write_config(directory: Path, *, cache: Path | None = None) -> Path:
    home = Path.home()
    pinned = os.environ.get("REX_LAB_FONT_DIR")
    if pinned:
        font_dir = Path(pinned).expanduser().resolve()
        if not font_dir.is_dir():
            raise SystemExit("REX_LAB_FONT_DIR must name an existing font directory")
        dirs = [font_dir]
    else:
        data = Path(os.environ.get("XDG_DATA_HOME") or home / ".local/share")
        # XDG paths must be absolute; a relative value has the same meaning as unset.
        if not data.is_absolute():
            data = home / ".local/share"
        dirs = [home / ".local/share/fonts", home / ".fonts", data / "fonts"]
    if cache is None:
        cache = directory / "cache" / "fontconfig"
    cache.mkdir(parents=True, exist_ok=True)
    root = ET.Element("fontconfig")
    # Fontconfig tries caches in order; prefer the lab over system fallbacks.
    ET.SubElement(root, "cachedir").text = str(cache)
    ET.SubElement(root, "include").text = "/etc/fonts/fonts.conf"
    for path in dict.fromkeys(dirs):
        ET.SubElement(root, "dir").text = str(path)
    ET.indent(root)
    config = directory / "fonts.conf"
    text = ('<?xml version="1.0"?>\n<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">\n'
            + ET.tostring(root, encoding="unicode") + "\n")
    if not config.exists() or config.read_text() != text:
        config.write_text(text)
    return config


def default_family() -> str:
    source = Path(__file__).resolve().parents[2] / "crates/gui/src/stage.rs"
    text = source.read_text()
    match = re.search(r'pub const FONT_FAMILY: &str = "([^"]+)";', text)
    if not match:
        raise SystemExit("cannot read rex-gui's default terminal font from stage.rs")
    return match[1]


def warn_default(env: dict, *, timeout: float | None = None):
    family = default_family()
    try:
        result = subprocess.run(["fc-match", "-f", "%{family}", family], env=env,
                                capture_output=True, text=True, check=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        raise SystemExit("fc-match did not finish before its deadline.") from None
    except (OSError, subprocess.CalledProcessError):
        print(f"warning: cannot check the default terminal font ({family}); fc-match is unavailable or failed",
              file=sys.stderr)
        return
    families = [name.strip().casefold() for name in result.stdout.split(",")]
    if family.casefold() not in families:
        resolved = " ".join(result.stdout.split()) or "no font"
        print(f"warning: default terminal font {family} resolves to {resolved} in this lab", file=sys.stderr)
