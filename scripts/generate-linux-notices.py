#!/usr/bin/env python3
"""Write notices for the two clients in one Linux release archive to stdout."""

import argparse
from collections import defaultdict
from hashlib import sha256
from html import unescape
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]
INPUTS = ROOT / "packaging/linux/notices"
TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
LEGAL_FILE = re.compile(r"(licen[cs]e[s]?|copying|copyright|notice|unlicense|authors)([-._].*)?", re.I)
COPYRIGHT_LINE = re.compile(
    r"^[ \t]*(?://[/!]?|/\*+|\*)[ \t]*(Copyright (?:(?:\(c\)|©)[ \t]*|(?=\d))\S[^\n]*)",
    re.I | re.M,
)


def output(*command):
    return subprocess.check_output(command, cwd=ROOT, text=True)


def crate_key(package):
    return f"{package['name']} {package['version']}"


def release_crates(target):
    # Cargo resolves the actual target feature set for both client roots. The
    # workspace-wide resolve graph from metadata also contains dev dependencies.
    tree = output("cargo", "tree", "--locked", "--target", target, "-p", "rex-gui", "-p", "rex-tui",
                  "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}")
    keys = set()
    for line in filter(None, tree.splitlines()):
        if not (entry := re.match(r"^(\S+) v(\S+)(?: |$)", line)):
            raise ValueError(f"unexpected Cargo tree entry: {line!r}")
        keys.add(" ".join(entry.groups()))
    metadata = json.loads(output("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target))
    packages = {}
    for package in metadata["packages"]:
        key = crate_key(package)
        if key in keys:
            if key in packages:
                raise ValueError(f"ambiguous Cargo package: {key}")
            packages[key] = package
    if missing := keys - packages.keys():
        raise ValueError(f"missing Cargo metadata: {', '.join(sorted(missing))}")
    return {key: p for key, p in packages.items() if p["id"] not in metadata["workspace_members"]}


def section(title):
    print(f"\n{title}\n{'=' * len(title)}\n")


def read(path):
    return path.read_text(encoding="utf-8").strip()


def gpui_icons(packages, review):
    crate = next(p for p in packages.values() if p["name"] == "gpui-kit-assets")
    if crate["version"] != review["gpui_kit_assets"]:
        raise ValueError("review the Lucide and retained icons in the new gpui-kit-assets")
    directory = Path(crate["manifest_path"]).parent
    variants = {
        "".join(part.capitalize() for part in re.split(r"[-_.]", path.stem) if part): path.name
        for path in (directory / "assets/icons").glob("*.svg")
    }
    icons = read(ROOT / "crates/gui/src/icons.rs")
    names = re.search(r"icon_assets!\(\s*RexIcons,\s*\[([^\]]+)\]", icons).group(1)
    selected = {variants[name] for name in re.findall(r"\w+", names)}
    defaults = {Path(path).name for path in read(directory / "default-icons.txt").splitlines()}
    return directory, selected, defaults


def file_set_digest(directory, paths):
    # Bind both the file names and bytes, independent of mtimes and cache paths.
    records = (f"{path.relative_to(directory).as_posix()}\0{sha256(path.read_bytes()).hexdigest()}\n"
               for path in sorted(paths))
    return sha256("".join(records).encode()).hexdigest()


def embedded_svgs(directory):
    yield from directory.glob("*.svg")
    if directory.name == "marks":
        yield from (directory / "colour").glob("*.svg")


def embedded_assets(directory):
    # Theme files carry Ghostty's theme names, which have no extension.
    if directory.name == "themes":
        return [path for path in directory.iterdir() if path.is_file() and path.name != "SOURCES.md"]
    if directory.name == "fonts":
        return list(directory.glob("*.ttf"))
    return list(embedded_svgs(directory))


ASSET_KINDS = ("marks", "glyphs", "themes", "fonts")


def reviewed_file_sets(packages, kit, icons):
    assets = ROOT / "crates/gui/assets"
    sets = {
        kind: (assets / kind, embedded_assets(assets / kind) + [assets / kind / "SOURCES.md"])
        for kind in ASSET_KINDS
    }
    sets["fonts"][1].append(assets / "fonts/NOTICES.txt")
    masks = assets / "settings"
    launcher = ROOT / "packaging/linux/icons/hicolor"
    sets.update({
        "settings masks": (masks, list(masks.glob("*.svg"))),
        "launcher": (launcher, list(launcher.rglob("*.png"))),
        "opening": (assets / "opening", [path for path in (assets / "opening").iterdir() if path.is_file()]),
        "GPUI Kit icons": (kit, [kit / "assets/icons" / name for name in icons]
                           + [kit / "default-icons.txt", kit / "LICENSE-LUCIDE"]),
        "notice snapshots": (INPUTS, list(INPUTS.glob("*.txt"))),
    })
    for key, package in packages.items():
        directory = Path(package["manifest_path"]).parent
        if directory.parent == ROOT / "vendor" or package["name"] == "gpui-base":
            # Cargo adds its own cache and Git bookkeeping to fork checkouts.
            paths = [p for p in directory.rglob("*") if p.is_file()
                     and not set(p.relative_to(directory).parts) & {".git", ".cargo-ok", "target"}]
            sets[key] = (directory, paths)
    return sets


def verify_file_sets(sets, reviewed):
    if sets.keys() != reviewed.keys():
        raise ValueError(f"review the changed notice input groups: {', '.join(sorted(sets.keys() ^ reviewed.keys()))}")
    for name, (directory, paths) in sets.items():
        if file_set_digest(directory, paths) != reviewed[name]:
            raise ValueError(f"review changed {name} files before updating their digest in review.toml")


def asset_notices(selected, defaults):
    section("Assets and vendored code")
    print(read(INPUTS / "assets.txt"))
    print("\nX.Org rgb.txt (embedded named colors, from Ghostty v1.2.0):\n")
    print(read(INPUTS / "x11-rgb.txt"))
    print(f"\nGPUI icon inventory ({len(selected)} selected + {len(defaults)} defaults, "
          f"{len(selected | defaults)} unique):")
    print("\n".join(sorted(selected | defaults)))
    for kind in ASSET_KINDS:
        directory = ROOT / "crates/gui/assets" / kind
        source = read(directory / "SOURCES.md")
        pattern = {"themes": r"[^`]+", "fonts": r"[^`]+\.ttf"}.get(kind, r"[^`]+\.svg")
        row = rf"^\| `({pattern})` \|"
        listed = set(re.findall(row, source, re.M))
        present = {path.relative_to(directory).as_posix() for path in embedded_assets(directory)}
        if listed != present:
            raise ValueError(f"{kind}/SOURCES.md does not cover the embedded files")
        print(f"\n{source}")
        if kind == "fonts":
            print(f"\n{read(directory / 'NOTICES.txt')}")
        if kind == "marks":
            mit = re.search(r"```\n(MIT License\n.*?)\n```", source, re.S).group(1)
            print("\nPrimer Octicons (copilot.svg), full MIT notice:\n")
            print(mit.replace("Copyright (c) 2023 LobeHub", "Copyright (c) 2026 GitHub Inc."))


def native_notices(packages, review):
    section("Native code and toolchain runtime")
    ghostty = next(p for p in packages.values() if p["name"] == "ghostty-vt-sys")
    lock = Path(ghostty["manifest_path"]).with_name("GHOSTTY.lock")
    zig = tomllib.loads(read(ROOT / "mise.toml"))["tools"]["zig"]
    if sha256(lock.read_bytes()).hexdigest() != review["ghostty_lock"] or zig != review["zig"]:
        raise ValueError("refresh packaging/linux/notices/native.txt for the new Ghostty or Zig pin")
    print(read(INPUTS / "native.txt"))
    print("\nuucode 0.2.0 subcomponent licences\n"
          "The linked texts below come from uucode commit 1fb73433bba5d93366c57f23ff2e9d7939746500.\n"
          "LICENSE.md and src/utf8.zig in that checkout match the Zig dependency archive.\n"
          "The pinned Unicode Character Database files (18.0.0) also credit © 2026 Unicode®, Inc.\n")
    for filename in ("LICENSE_Bjoern_Hoehrmann", "LICENSE_unicode"):
        print(f"uucode: licenses/{filename}\n")
        print(read(INPUTS / f"uucode-0.2.0-{filename}.txt"), end="\n\n")


def crate_texts(package, review, rust_docs):
    key = crate_key(package)
    directory = Path(package["manifest_path"]).parent
    files = {path for path in directory.iterdir() if path.is_file() and LEGAL_FILE.fullmatch(path.name)}
    if package["license_file"]:
        files.add(directory / package["license_file"])
    extra = review["extra"]
    if any(entry.split()[0] == package["name"] for entry in extra) and key not in extra:
        raise ValueError(f"{key}: review non-root licence files for this version")
    files.update(directory / path for path in extra.get(key, []))
    texts = {str(path.relative_to(directory)): read(path) for path in sorted(files)}
    for filename in review["upstream"].get(key, []):
        texts[f"upstream {filename}"] = read(INPUTS / filename)
    if fallback := review["fallback"].get(key):
        texts[f"Rust toolchain standard {fallback} text"] = read(rust_docs / "licenses" / f"{fallback}.txt")
    elif key not in review["upstream"] and not any(
        re.match(r"licen[cs]e|copying|unlicense", name, re.I) for name in texts
    ):
        raise ValueError(f"{key}: no licence text; review the exact version and update review.toml")
    if package["name"] in ("wayland-backend", "wayland-client", "wayland-protocols", "wayland-protocols-wlr"):
        for path in sorted(directory.rglob("*.xml")):
            notice = ET.parse(path).getroot().findtext("copyright")
            if notice and notice.strip():
                texts[str(path.relative_to(directory))] = notice.strip()
    # Some archives put attributions in source headers instead of the licence
    # file. Preserve the wording, but don't invent a copyright from Cargo authors.
    lines = set()
    for path in sorted(directory.rglob("*.rs")):
        if any(part in {"test", "tests", "benches", "examples"} for part in path.relative_to(directory).parts):
            continue
        lines.update(line.rstrip() for line in COPYRIGHT_LINE.findall(read(path)))
    if lines:
        texts["Rust source copyright lines"] = "\n".join(sorted(lines))
    return texts


def cargo_notices(packages, review, rust_docs):
    section("Rust release dependency inventory")
    print(f"{len(packages)} third-party Cargo package versions in the two clients' normal target graph.\n"
          "This is a conservative inventory before dead-code elimination. It excludes host-only\n"
          "build tools, procedural macros and dev dependencies; embedded/generated inputs\n"
          "with separate terms are called out in the asset and native sections.\n"
          "Expressions below are upstream declarations, not a claim that all alternatives apply.\n"
          "The accompanying texts retain upstream terms and attributions.\n")
    section("Licence obligations")
    print(read(INPUTS / "obligations.txt"))
    for key, package in sorted(packages.items()):
        licence = package["license"]
        tokens = set(re.findall(r"[\w.-]+", licence or "")) - {"AND", "OR", "WITH"}
        if not tokens or tokens - set(review["reviewed_licences"]):
            raise ValueError(f"{key}: unreviewed licence expression {licence!r}")
        if "MPL-2.0" in tokens and (key, licence) != ("option-ext 0.2.0", "MPL-2.0"):
            raise ValueError(f"{key}: add verified Corresponding Source information")
        if "GPL-2.0-only" in tokens and (key, licence) != ("self_cell 1.3.0", "Apache-2.0 OR GPL-2.0-only"):
            raise ValueError(f"{key}: review GPL-2.0-only applicability")
        print(f"{key}: {licence}")
    section("Rust dependency licence texts and notices")
    # Identical texts still list every crate and file to which they apply.
    by_text = defaultdict(list)
    for key, package in sorted(packages.items()):
        for origin, text in crate_texts(package, review, rust_docs).items():
            by_text[text].append(f"{key} ({origin})")
    for text, sources in by_text.items():
        print("\n".join(sources), text, sep="\n\n", end="\n\n---\n\n")


def rust_runtime(rust_docs):
    section("Rust standard library and runtime")
    print(output("rustc", "--version").strip())
    notice = rust_docs / "COPYRIGHT-library.html"
    if not notice.is_file():
        raise ValueError("the packaging toolchain needs the rust-docs component")
    # Keep the toolchain's full copyright inventory, without requiring an HTML
    # reader or treating arbitrary markup as executable package content.
    text = unescape(re.sub(r"<[^>]*>", "", read(notice)))
    print(re.sub(r"\n(?:[ \t]*\n){2,}", "\n\n", text).strip())
    for path in sorted((rust_docs / "licenses").glob("*.txt")):
        print(f"\nRust toolchain licence: {path.stem}\n\n{read(path)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    args = parser.parse_args()
    packages = release_crates(args.target)
    review = tomllib.loads(read(INPUTS / "review.toml"))
    rust_docs = Path(output("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
    kit, selected, defaults = gpui_icons(packages, review)
    verify_file_sets(reviewed_file_sets(packages, kit, selected | defaults), review["file_set_sha256"])
    print(f"rex-ox third-party notices\nTarget: {args.target}\n"
          "Generated from the locked release dependency graph and reviewed packaging inputs.\n"
          "The same text applies to the two clients in this archive.")
    asset_notices(selected, defaults)
    native_notices(packages, review)
    cargo_notices(packages, review, rust_docs)
    rust_runtime(rust_docs)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"generate-linux-notices: {error}")
