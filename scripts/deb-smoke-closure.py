"""Audit a GUI prompt's mapped files against the app-only apt state."""

import hashlib
import os
from pathlib import Path
import re
import sys

import apt_pkg


def installed_closure(status):
    apt_pkg.init_config()
    apt_pkg.config.set("Dir::State::status", str(status))
    apt_pkg.config.set("Dir::Etc::sourcelist", "/dev/null")
    apt_pkg.config.set("Dir::Etc::sourceparts", "-")
    for key in ("pkgcache", "srcpkgcache"):
        apt_pkg.config.set(f"Dir::Cache::{key}", "")
    apt_pkg.init_system()
    cache = apt_pkg.Cache(None)
    pending = [cache["rex-ox"].current_ver]
    closure = {}
    while pending:
        version = pending.pop()
        if version is None:
            raise ValueError("rex-ox was not installed in the app-only state")
        package = version.parent_pkg
        name = package.get_fullname(pretty=True)
        if name in closure:
            continue
        closure[name] = version.ver_str
        for kind in ("PreDepends", "Depends"):
            for alternatives in version.depends_list.get(kind, []):
                # APT supplies the version/architecture checks and resolves virtual Provides.
                targets = [target for dep in alternatives for target in dep.all_targets()
                           if target == target.parent_pkg.current_ver]
                if not targets:
                    raise ValueError(f"no installed {kind} satisfier for {name}: {alternatives}")
                pending.append(targets[0])
    return closure


def audit(maps, owners, closure):
    mapped = {}
    seen = set()
    for line in maps.read_text().splitlines():
        fields = line.split(maxsplit=5)
        if len(fields) != 6 or not fields[5].startswith("/"):
            continue  # Anonymous mappings and kernel pseudo-mappings are not package files.
        _, mode, _, device, inode, name = fields
        if "x" not in mode and not re.search(r"\.so(?:\.|$| \(deleted\)$)", Path(name).name):
            continue
        if name.endswith(" (deleted)"):
            raise ValueError(f"the GUI mapped a deleted file: {name}")
        key = device, inode, name
        if key in seen:
            continue
        seen.add(key)
        path = Path(name).resolve(strict=True)
        if "x" not in mode:
            with path.open("rb") as stream:
                if stream.read(4) != b"\x7fELF":
                    continue  # The loader also maps data files such as ld.so.cache.
        if not (approved := [entry for entry in owners.get(path, []) if entry[0] in closure]):
            raise ValueError(f"mapped file is outside the declared app dependency closure: {path}")
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if not (matches := sorted(owner for owner, expected in approved if expected == digest)):
            raise ValueError(f"mapped file changed after smoke tools were installed: {path}")
        # The path must still refer to the same object that was mapped.
        info = path.stat()
        if (int(inode), *[int(part, 16) for part in device.split(":")]) != (
                info.st_ino, os.major(info.st_dev), os.minor(info.st_dev)):
            raise ValueError(f"mapped file was replaced: {path}")
        mapped[path] = (matches[0], digest)
    if Path("/usr/bin/rex-gui").resolve() not in mapped or len(mapped) <= 1:
        raise ValueError("no installed GUI and library mappings were captured")
    return mapped


def main(status, inventory, maps, evidence):
    closure = installed_closure(status)
    evidence.joinpath("gui-closure.tsv").write_text("".join(
        f"{package}\t{version}\n" for package, version in sorted(closure.items())))
    owners = {}
    for line in inventory.read_text().splitlines():
        owner, digest, path = line.split("\t")
        owners.setdefault(Path(path), []).append((owner, digest))
    mapped = audit(maps, owners, closure)
    evidence.joinpath("gui-mapped-libraries.tsv").write_text("".join(
        f"{owner}\t{digest}\t{path}\n" for path, (owner, digest) in sorted(mapped.items())))
    print(f"PASS: {len(mapped) - 1} GUI shared objects came from the app-only apt dependency closure.")


if __name__ == "__main__":
    try:
        main(*(Path(arg) for arg in sys.argv[1:]))
    except (ValueError, OSError, KeyError) as error:
        sys.exit(f"FAIL: {error}")
