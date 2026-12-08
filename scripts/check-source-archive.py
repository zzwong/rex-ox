#!/usr/bin/env python3
"""Check licences, artwork and fixtures in a Git tar stream."""

import hashlib
import sys
import tarfile


ROOT_LICENCE = "aa58ae6a55b67dc57ca01826601c8018097d85a93493eb3073b605c94435322b"
ZED_APACHE = "752daf2fb234ca4a1fa372c073fe127f44b7b90fd2529ae44273a64f9d53da7a"
TERMINAL_MIT = "ad0cf28f3381ca9bb0bf101d127402d44c17bfa0991e1a00bff7ae6679e9dada"
TEXTS = {
    ".github/rust-matcher.LICENSE": "98f373e8b4aa486373ca3832e3095a9823d39a36bd3bad8051b916a5ddbffe5d",
    "crates/gui/assets/glyphs/SOURCES.md": "a415d7644dd27c9012bdd717b4282893ac9cfd13315382f3a54ee1af221a8505",
    "crates/gui/assets/marks/SOURCES.md": "3ce0289b403bbc6631c8623accbfd5c57af3fc160c64526dd6facf4e5e5ead80",
    "packaging/linux/notices/taffy-0.15.1-LICENSE.txt": "f97daf1a0124413dccf399a4e6626b4b74acd05282f80b6d64ac82225650b77a",
    "packaging/linux/notices/x11-rgb.txt": "eb3b0a2c9810a0a364cd813377713a223651c17ae8be97c62c2e5d680f71f843",
    "vendor/accesskit_atspi_common/LICENSE-APACHE": "62c7a1e35f56406896d7aa7ca52d0cc0d272ac022b5d2796e7d6905db8a3636a",
    "vendor/accesskit_atspi_common/LICENSE.chromium": "845022e0c1db1abb41a6ba4cd3c4b674ec290f3359d9d3c78ae558d4c0ed9308",
    "vendor/gpui-pre/LICENSE-APACHE": ZED_APACHE,
    "vendor/gpui-pre/LICENSE-MIT-Microsoft-terminal": TERMINAL_MIT,
    "vendor/gpui-pre/LICENSE-MIT-Taffy": "a7083ef3dd41a65eeb2162c2c091b0082e2724fb4c6ed029b363c7840d244ecd",
    "vendor/gpui-pre-linux/LICENSE-APACHE": ZED_APACHE,
    "vendor/gpui-pre-linux/LICENSE-APACHE-winit": "6dc0e068dcf3a5bc8e054205b85b7720e1d49265bbc64bf515d2cf79197df69a",
    "vendor/gpui-pre-wgpu/LICENSE-APACHE": ZED_APACHE,
    "vendor/gpui-pre-wgpu/LICENSE-MIT-Microsoft-terminal": TERMINAL_MIT,
    "vendor/gpui-pre-wgpu/LICENSE-MIT-Oklab": "3929a10fc5ae2932be781b4c076fb806b62ccab45a6991c0ebc151d06e8c5888",
    "vendor/gpui-pre-wgpu/LICENSE-MIT-Slug": "8b284b866415649e107444b72f35f6931ba2adcddef2febb83b25ed99b10f0f0",
}
OMITTED = {f"vendor/gpui-pre/examples/{name}" for name in (
    "image/app-icon.png", "image/arrow_circle.svg", "image/black-cat-typing.gif",
    "image/color.svg", "svg/dragon.svg",
)}
FIXTURES = {
    "vendor/gpui-pre/examples/image/exif-orientation-rotate-180.jpg": "cb6c28e3e6065d62790ba38662d14f3f1510180375cacba18547720e8b48d9d5",
    "crates/gui/tests/fixtures/mac-setting-args.json": "5b1d8f21ee2a7985fd957fa399c21df49001500516427745ef6d6543948c31eb",
    "crates/gui/tests/fixtures/mac-setting-enums.json": "e3118155f3cfdbe2a2cf1d09a4fb5dd47c5bcf3acc4bd684d353e8022e0dfc87",
    "scripts/fixtures/legacy-rex-ox.svg": "f2fd368807931aa7e9e85b8b4a54a1e5f6bf81d859be1ed7d779f086f3389b4e",
}
ARTWORK = {
    "crates/gui/assets/marks/colour/lua.svg": "ee0458195f4beb771c9da896e32b177f9457bd036bf15fb9ef1954ef521034c4",
}
PINNED = {"LICENSE": ROOT_LICENCE} | TEXTS | FIXTURES | ARTWORK
REQUIRED = PINNED.keys() | {"docs/source-licences.md"}


def check(stream):
    seen = set()
    errors = []
    with tarfile.open(fileobj=stream, mode="r|*") as archive:
        for item in archive:
            path = item.name
            if path in OMITTED:
                errors.append(f"source archive includes omitted example media: {path}")
            if path not in REQUIRED:
                continue
            if not item.isfile():
                errors.append(f"source archive entry is not a regular file: {path}")
                continue
            if path in seen:
                errors.append(f"source archive includes duplicate entries: {path}")
            seen.add(path)
            if path in PINNED and hashlib.file_digest(archive.extractfile(item), "sha256").hexdigest() != PINNED[path]:
                errors.append(f"source archive differs from the reviewed file: {path}")
    for path in sorted(REQUIRED - seen):
        errors.append(f"source archive lacks {path}")
    return sorted(set(errors))


if __name__ == "__main__":
    failures = check(sys.stdin.buffer)
    if failures:
        print(*failures, sep="\n", file=sys.stderr)
        raise SystemExit(1)
    print(f"Source archive includes the pinned root licence, {len(TEXTS)} third-party notice files, "
          "and the reviewed artwork and fixtures.")
