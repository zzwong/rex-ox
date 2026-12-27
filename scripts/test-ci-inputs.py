#!/usr/bin/env python3
"""Guard the explicit cross-directory inputs to the workspace's Rust checks."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]

# Changes to these inputs (only release headings for CHANGELOG.md) force
# a full run. List files individually so new dependencies on skipped directories
# do not inherit an existing exception.
EXTERNAL_INPUTS = {
    "Cargo.toml": {
        "crates/core", "vendor/accesskit_atspi_common", "vendor/ghostty-vt",
        "vendor/ghostty-vt-sys", "vendor/gpui", "vendor/gpui_platform_linux",
        "vendor/gpui_renderer_wgpu", "vendor/zbus",
    },
    "crates/core/src/lib.rs": {"crates/test_support/property.rs"},
    "crates/gui/build.rs": {"build/git_revision.rs", "CHANGELOG.md"},
    "crates/gui/src/badge/tests.rs": {
        "packaging/linux/io.github.zzwong.RexOx.desktop",
        "packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png",
    },
    "crates/gui/src/icons.rs": {
        "packaging/linux/icons/hicolor/128x128/apps/io.github.zzwong.RexOx.png",
        "packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png",
    },
    "crates/gui/src/main.rs": {"crates/test_support/property.rs"},
    "crates/gui/src/split.rs": {"crates/test_support/pane-resize.json"},
    "crates/gui/src/updates/listing.rs": {
        "crates/core/tests/fixtures/tls/ca/root.pem",
        "crates/core/tests/fixtures/tls/loopback.pem",
        "crates/core/tests/fixtures/tls/loopback-key.pem",
    },
    "crates/gui/src/updates/runner.rs": {"scripts/install.sh"},
    "crates/tui/build.rs": {"build/git_revision.rs"},
    "crates/tui/src/main.rs": {"crates/test_support/property.rs"},
    "crates/tui/src/app/pane_resize/tests.rs": {"crates/test_support/pane-resize.json"},
}

STRING = re.compile(r'r(?P<hashes>\#*)"(?P<raw>.*?)"(?P=hashes)|"(?:\\.|[^"\\])*"', re.S)
TOKEN = re.compile(r"//[^\n]*|/\*|" + STRING.pattern + r"|'(?:\\.|[^'\\])'|\w+|[^\s]", re.S)
BLOCK = re.compile(r"/\*|\*/")
INCLUDE = {"include", "include_str", "include_bytes"}
DELIMITERS = {"(": ")", "[": "]", "{": "}"}


def rust_tokens(text):
    pos = 0
    while match := TOKEN.search(text, pos):
        token = match[0]
        pos = match.end()
        if token == "/*":
            depth = 1
            while depth and (mark := BLOCK.search(text, pos)):
                depth += 1 if mark[0] == "/*" else -1
                pos = mark.end()
        elif not token.startswith("//"):
            yield token


def rust_paths(root, source, text):
    tokens = list(rust_tokens(text))
    count = len(tokens)
    tokens.extend([""] * 11)
    for i in range(count):
        token = tokens[i]
        if token in INCLUDE and tokens[i + 1] == "!" and tokens[i + 2] in DELIMITERS:
            start = i + 3
            end = DELIMITERS[tokens[i + 2]]
            # The glyph table selects a filename under a fixed asset directory.
            if (
                source == "crates/gui/src/glyphs.rs"
                and tokens[start:start + 7] == ["concat", "!", "(", '"../assets/glyphs/"', ",", "$", "key"]
                and tokens[start + 8] in ('"-16.svg"', '"-20.svg"')
                and tokens[start + 7] == ","
                and tokens[start + 9:start + 11] == [")", end]
            ):
                yield "../assets/glyphs/"
                continue
            # Mark keys select filenames under the GUI's own assets.
            if (
                source == "crates/gui/src/marks.rs" and token == "include_bytes"
                and tokens[start:start + 3] == ["concat", "!", "("]
                and tokens[start + 3] in ('"../assets/marks/"', '"../assets/marks/colour/"')
                and tokens[start + 4:start + 11] == [",", "$", "key", ",", '".svg"', ")", end]
            ):
                directory = json.loads(tokens[start + 3])
                yield directory
                for svg in sorted((root / Path(source).parent / directory).glob("*.svg")):
                    yield directory + svg.name
                continue
            # The build script renders only from scripts/ inputs, which take the full scope.
            if (source == "crates/gui/src/updates/install.rs"
                    and tokens[start:start + 11] == ["concat", "!", "(", "env", "!", "(", '"OUT_DIR"', ")", ",",
                                                    '"/install-status.py"', ")"]
                    and tokens[start + 11] == end):
                continue
            tail = tokens[start + 1:start + 3]
            if tail[0] != end and tail != [",", end]:
                yield None
                continue
        elif token == "path" and tokens[i + 1] == "=" and tokens[i - 1] in ("[", ","):
            # #[path = "..."] and #[cfg_attr(..., path = "...")].
            start = i + 2
        else:
            continue
        literal = STRING.fullmatch(tokens[start])
        if not literal:
            yield None
        elif literal["raw"] is not None:
            yield literal["raw"]
        else:
            try:
                yield json.loads(literal[0])
            except ValueError:
                yield None


def manifest_paths(node):
    # Covers workspace, patch, target-specific and build/dev dependencies,
    # including dotted tables, and explicit source paths for Cargo targets.
    if isinstance(node, dict):
        for key, value in node.items():
            if key == "path" and isinstance(value, str):
                yield value
            else:
                yield from manifest_paths(value)
    elif isinstance(node, list):
        for value in node:
            yield from manifest_paths(value)


def unexpected_inputs(root, source):
    file = Path(source)
    subtree = Path(*file.parts[:2]) if file.parts[0] == "crates" else Path(file.parts[0])
    if (root / file).resolve() != root / file:
        yield f"{source}: use a direct source path for CI scope checks"
        return
    text = (root / file).read_text()
    if file.name == "Cargo.toml":
        manifest = tomllib.loads(text)
        paths = list(manifest_paths(manifest))
        build = manifest.get("package", {}).get("build")
        if isinstance(build, str):
            paths.append(build)
    else:
        paths = rust_paths(root, source, text)
    for path in paths:
        if path is None:
            yield f"{source}: use a literal path or review this computed input for CI scopes"
            continue
        target = root / file.parent / path
        normalized = Path(os.path.normpath(target))
        if not Path(path).is_absolute() and normalized.is_relative_to(root) and normalized == target.resolve():
            relative = normalized.relative_to(root)
            if relative.is_relative_to(subtree) or relative.as_posix() in EXTERNAL_INPUTS.get(source, ()):
                continue
        yield f"{source}: {path!r} is outside the allowed CI inputs"


class ScopeInputs(unittest.TestCase):
    def test_workspace_test_targets(self):
        # The GUI shards and test-other name binaries explicitly. Libraries and tests use wildcards.
        workspace = json.loads(subprocess.check_output([
            "cargo", "metadata", "--locked", "--no-deps", "--format-version", "1",
        ], cwd=ROOT))
        explicit = sorted((target["kind"], target["name"])
                          for package in workspace["packages"] for target in package["targets"]
                          if target["test"] and target["kind"] not in (["lib"], ["test"]))
        self.assertEqual(explicit, [(["bin"], "rex-gui"), (["bin"], "rex-tui")])

    def test_workspace_inputs(self):
        files = subprocess.check_output([
            "git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
            "Cargo.toml", "crates", "build",
        ], cwd=ROOT).decode().split("\0")
        problems = []
        for source in sorted(set(files)):
            if source.endswith((".rs", "Cargo.toml")) and (ROOT / source).is_file():
                problems.extend(unexpected_inputs(ROOT, source))
        self.assertEqual([], problems, "\n".join(problems))

    def test_new_external_inputs_fail_the_guard(self):
        cases = (
            ("crates/gui/src/test.rs", 'include_str!( /* fixture */ r#"../../tui/src/test.rs"# );'),
            ("crates/core/src/test.rs", 'include_bytes!{ "../../../tools/lab/fixture" };'),
            ("crates/tui/src/test.rs", 'include!("../../gui/src/test.rs");'),
            ("crates/tui/src/test.rs", '#[cfg_attr(test, path = "../../../tools/lab/fixture.rs")] mod fixture;'),
            ("crates/tui/src/test.rs", 'include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../gui/fixture"));'),
            ("crates/tui/src/test.rs", 'include_bytes!(concat!("../assets/marks/", $key, ".svg"));'),
            ("crates/tui/src/test.rs", 'include_bytes!(concat!("../assets/marks/colour/", $key, ".svg"));'),
            ("crates/gui/src/marks.rs", 'include_bytes!(concat!("../../core/", $key, ".svg"));'),
            ("crates/gui/src/marks.rs", 'include_bytes!(concat!("../assets/marks/colour/other/", $key, ".svg"));'),
            ("crates/tui/Cargo.toml", '[target."cfg(unix)".dev-dependencies.extra]\npath = "../gui"'),
            ("crates/tui/Cargo.toml", '[package]\nbuild = "../../tools/lab/build.rs"'),
            ("Cargo.toml", '[workspace.dependencies]\nextra = { path = "crates/tui" }'),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            for source, text in cases:
                with self.subTest(source=source, text=text):
                    file = root / source
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_text(text)
                    self.assertEqual(1, len(list(unexpected_inputs(root, source))))

    def test_computed_mark_include_checks_svg_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = "crates/gui/src/marks.rs"
            (root / source).parent.mkdir(parents=True)
            external = root / "tools/lab/fixture.svg"
            external.parent.mkdir(parents=True)
            external.touch()
            for assets in ("../assets/marks/", "../assets/marks/colour/"):
                with self.subTest(assets=assets):
                    (root / source).write_text(f'include_bytes!(concat!("{assets}", $key, ".svg"));')
                    mark = root / Path(source).parent / assets / "fixture.svg"
                    mark.parent.mkdir(parents=True, exist_ok=True)
                    mark.touch()
                    self.assertEqual([], list(unexpected_inputs(root, source)))

                    mark.unlink()
                    mark.symlink_to(external)
                    self.assertEqual(
                        [f"{source}: '{assets}fixture.svg' is outside the allowed CI inputs"],
                        list(unexpected_inputs(root, source)),
                    )

    def test_local_inputs_and_comments_are_allowed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            source = "crates/tui/src/test.rs"
            file = root / source
            file.parent.mkdir(parents=True)
            file.write_text('include_str!("../fixtures/example",); /* /* ... */ include!("../outside.rs") */')
            self.assertEqual([], list(unexpected_inputs(root, source)))


if __name__ == "__main__":
    unittest.main()
