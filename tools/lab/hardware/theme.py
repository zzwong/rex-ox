"""Inspect an operator-controlled theme switch without writing desktop files."""

import hashlib
import os
import re
import stat
from collections import deque
from pathlib import Path

NAME = re.compile(r"[a-z0-9][a-z0-9-]{0,79}\Z")


def trace(path):
    parts = deque(path.absolute().parts[1:])
    cursor = Path("/")
    hops = []
    while parts:
        part = parts.popleft()
        if part == "..":
            cursor = cursor.parent
            continue
        p = cursor / part
        if not p.is_symlink():
            cursor = p
            continue
        target = p.readlink()
        hops.append([str(p), str(target)])
        if len(hops) > 32:
            raise ValueError(f"too many symlinks in {path}")
        if target.is_absolute():
            cursor = Path("/")
        parts.extendleft(reversed(target.parts[1:] if target.is_absolute() else target.parts))
    return cursor, hops


def read_source(path, allowed):
    resolved, links = trace(path)
    if not any(resolved.is_relative_to(root) for root in allowed):
        raise ValueError(f"theme source leaves the approved Ghostty/Omarchy paths: {path}")
    row = {"path": str(path), "resolved": str(resolved), "links": links}
    try:
        fd = os.open(resolved, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    except FileNotFoundError:
        return row, None
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size > 128 * 1024:
            raise ValueError(f"not a small regular theme file: {path}")
        data = stream.read(128 * 1024 + 1)
    if len(data) > 128 * 1024:
        raise ValueError(f"theme file grew while reading: {path}")
    row.update(dev=info.st_dev, inode=info.st_ino, sha256=hashlib.sha256(data).hexdigest())
    return row, data.decode("utf-8")


class Source:
    def __init__(self, config, home, omarchy):
        self.ghostty = config / "ghostty"
        self.home = home
        self.current = home / ".config/omarchy/current/theme"
        self.allowed = (self.ghostty, self.current.parent, self.current.parent.parent / "themes", omarchy / "themes")

    def mounts(self):
        for root in self.allowed:
            resolved, links = trace(root)
            if links or resolved != root or (root.exists() and not root.is_dir()):
                raise ValueError(f"cannot safely expose theme directory read-only: {root}")
            if root.is_dir():
                yield root

    def name(self):
        _, value = read_source(self.current.with_name("theme.name"), self.allowed)
        if value is not None:
            name = slug(value)
        else:
            resolved, links = trace(self.current)
            if not links or not self.current.is_symlink() or not any(resolved.is_relative_to(root) for root in self.allowed):
                raise ValueError("cannot identify the starting Omarchy theme")
            name = resolved.name
        if not NAME.fullmatch(name):
            raise ValueError("invalid Omarchy theme name")
        return name

    def snapshot(self):
        files, seen, palette, notes = {}, set(), {}, []
        current, links = trace(self.current)
        if not any(current.is_relative_to(root) for root in self.allowed):
            raise ValueError("Omarchy current theme resolves outside its known theme directories")
        theme_dir = {"path": str(self.current), "resolved": str(current), "links": links}
        if current.is_dir():
            info = current.stat()
            theme_dir.update(dev=info.st_dev, inode=info.st_ino)
        queue = deque()
        for name in ("config.ghostty", "config"):
            root = self.ghostty / name
            row, text = read_source(root, self.allowed)
            files[str(root)] = row
            if text is not None:
                queue.append((root, True))
                break
        else:
            raise ValueError("no Ghostty config root is readable")
        while queue:
            path, required = queue.popleft()
            if len(files) > 64:
                raise ValueError("too many Ghostty source files")
            row, text = read_source(path, self.allowed)
            files[str(path)] = row
            if text is None:
                if required:
                    raise ValueError(f"required Ghostty source is missing: {path}")
                continue
            identity = (row["dev"], row["inode"])
            if identity in seen:
                continue
            seen.add(identity)
            for line in text.splitlines():
                key, sep, value = line.partition("=")
                key, value = key.strip(), value.strip()
                if not sep or key.startswith("#"):
                    continue
                if key == "config-file":
                    optional = value.startswith("?")
                    include = value.removeprefix("?").lstrip().removeprefix('"').removesuffix('"')
                    if include.startswith("~/"):
                        notes.append(f"{path}: Rex may not expand ~ in config-file ({include})")
                        target = self.home / include[2:]
                    else:
                        target = path.parent / include
                    if not include or len(queue) > 128:
                        raise ValueError("unsupported Ghostty include list")
                    queue.append((target, not optional))
                elif key == "theme" and value.strip('"'):
                    raise ValueError("named/path Ghostty themes are outside this direct-colour check")
                elif key in ("foreground", "background"):
                    color = value.strip('"').removeprefix("#").lower()
                    if not re.fullmatch(r"[0-9a-f]{6}", color):
                        raise ValueError(f"unsupported {key} color in {path}")
                    palette[key] = "#" + color
        if len(palette) != 2:
            raise ValueError("Ghostty source does not declare two direct colors")
        name_file, _ = read_source(self.current.with_name("theme.name"), self.allowed)
        return {"root": str(root), "theme_directory": theme_dir, "files": list(files.values()), "palette": palette,
                "notes": notes, "theme_name_file": name_file}

    @staticmethod
    def connect(lab_config, snapshot):
        # Use the real root as a read-only include. Preserve the source's
        # own relative includes without exposing the host's theme catalog.
        root = snapshot["root"]
        if any(c in root for c in '\n\r"'):
            raise ValueError("unsupported Ghostty root spelling")
        private = lab_config / "ghostty"
        private.mkdir()
        (private / "config.ghostty").write_text(f'config-file = "{root}"\n')


def changes(before, after):
    def files(snapshot):
        return {row["path"]: row for row in [snapshot["theme_directory"], snapshot["theme_name_file"], *snapshot["files"]]}

    old, new = files(before), files(after)
    output = {}
    for path in sorted(old.keys() | new.keys()):
        a, b = old.get(path), new.get(path)
        if a == b:
            continue
        if not a or not b:
            how = "source set changed"
        elif a["links"] != b["links"]:
            how = "symlink changed"
        elif (a.get("dev"), a.get("inode")) != (b.get("dev"), b.get("inode")):
            how = "file or directory replaced (inode changed)"
        else:
            how = "contents changed in place"
        output[path] = how
    return output


def same_source(before, after):
    def signature(sample):
        return [(row["path"], row["resolved"], row["links"], row.get("sha256"))
                for row in [sample["theme_directory"], sample["theme_name_file"], *sample["files"]]]
    return signature(before) == signature(after)


def slug(value):
    return "-".join(value.strip().lower().split())
