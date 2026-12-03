"""Install both clients from a source checkout."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib


HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import release_ownership as ownership


def install(bin_dir, data_dir):
    ownership.require_install("source", bin_dir, data_dir)
    repo = HERE.parent
    package = repo / "packaging/linux"
    version = tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    ownership.validate_identity("source", version, None)
    desktop = package / Path(ownership.DESKTOP).name
    launcher = ownership.launcher_text(desktop.read_text(encoding="utf-8"), bin_dir)

    # Both Cargo installs share the cached Zig build of libghostty-vt.
    for client in ("gui", "tui"):
        subprocess.run(
            [HERE / "build-cache.sh", "run", "--ensure", "--", "cargo", "install", "--locked",
             "--path", repo / "crates" / client, "--root", bin_dir.parent],
            check=True,
        )
    for name in ownership.ICONS:
        subprocess.run(["install", "-DTm644", "--", package / name, data_dir / name], check=True)
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", prefix="rex-ox-launcher-",
                                     dir=os.environ.get("TMPDIR") or "/var/tmp") as entry:
        entry.write(launcher)
        entry.flush()
        subprocess.run(["install", "-DTm644", "--", entry.name, data_dir / ownership.DESKTOP], check=True)
    ownership.finish_desktop(data_dir, ownership.APP_ID, ownership.OLD_APP_ID)
    ownership.record("source", bin_dir, data_dir, version)
    print("installed rex-gui and rex-tui")


def main(args):
    roots = ownership.install_roots("source")
    if args == ["--status"]:
        ownership.print_status(*roots, source=True)
    elif not args:
        with ownership.install_lock():
            install(*roots)
    else:
        raise ValueError("usage: install-local.sh [--status]")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"install-local: {error}")
