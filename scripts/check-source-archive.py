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
    "crates/gui/assets/marks/SOURCES.md": "2d332d0f4db78af129b1d9503ceee3f3a98d1cdc25d5d143e106fc8431152ea9",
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
    "crates/gui/assets/marks/colour/argocd.svg": "e926e477a7912364ea2f582f9cb08b04c3adf92a7b67c39693095960ed50b46a",
    "crates/gui/assets/marks/colour/asciinema.svg": "976f0504537a25e73aaef858d78b4d13c3c25bd10d3a51d65c20aa9bd3fa01a5",
    "crates/gui/assets/marks/colour/btop.svg": "fdd88bf17cf042d96a786427d1ac2bf1641510f34aee57e80508a0a781c2425d",
    "crates/gui/assets/marks/colour/cmake.svg": "1e35e5c48316e9c1139265fc76109724fe900bfd1ce5fd52efb4f5a8b4637323",
    "crates/gui/assets/marks/colour/fastlane.svg": "96c9338b42041eec42b35a6ad985c6c3d9587fcbcc4bf9e9badffdc1643cf9af",
    "crates/gui/assets/marks/colour/flux.svg": "510f51528a81ae0e317ce0634af369dad864667162707618712f2c1ad92d3165",
    "crates/gui/assets/marks/colour/git.svg": "1080a5430edb6278dc03e4b04efc16c8bed5b943408d648ad721a28836814220",
    "crates/gui/assets/marks/colour/hf.svg": "942cad1ccda905ac5a659dfd2d78b344fccfb84a8a3ac3721e08f488205638a0",
    "crates/gui/assets/marks/colour/htop.svg": "91bd25b2d2717993f6989e49bbedcadd0c9583f9b5b58a28f6d2d5e5c5e28703",
    "crates/gui/assets/marks/colour/hx.svg": "88e1cc4119b9fff7cb4b5d7e926a72360731eab365c8d4e2b5e1efd74966f0dd",
    "crates/gui/assets/marks/colour/kubectl.svg": "ff5427cfeeff39e82834ab1b4fe3ed61fc08596225a17eed56adc04f7cc1f712",
    "crates/gui/assets/marks/colour/lua.svg": "ee0458195f4beb771c9da896e32b177f9457bd036bf15fb9ef1954ef521034c4",
    "crates/gui/assets/marks/colour/mpv.svg": "bf6082c81dcc8b8c6351326b53530f461258af9ca71c4642372654eba29c598f",
    "crates/gui/assets/marks/colour/nvim.svg": "4d63e1b4de99e936dd8b3c94d5a6ce2b1e7892790030e4e2f47f8ccf9d56d27a",
    "crates/gui/assets/marks/colour/perl.svg": "22fc547bac7683a3a24a46ef5a870d97bbeeeebfd4f2bbe06f4f40b54fd333c1",
    "crates/gui/assets/marks/colour/php.svg": "2132ce6951ad588f001d6e17d7b8d6389de2f64d659c5eeb2615551ade79a9aa",
    "crates/gui/assets/marks/colour/pi.svg": "6d88e263d766447efcdb9b21ed64725310f72e79dca009b49859e2c7a0161de1",
    "crates/gui/assets/marks/colour/poetry.svg": "2026941fe675c44d5678fb0bff68c4b448bcc4909fba8a924dea71781e2b6408",
    "crates/gui/assets/marks/colour/pre-commit.svg": "a5f9a693f88bfb5125668bae14fe834b6f5dcaa9bf1d08f8d7be1483d93bf635",
    "crates/gui/assets/marks/colour/prettier.svg": "f3b954ed2c8badf6d7342f9e4e412dc0b7c4157b5f8fc83d71d99a750ac1775c",
    "crates/gui/assets/marks/colour/prometheus.svg": "a96d48cc7f1c91de940dacbf30581850fd2c0ed4afaf1b0b94fb86eb1d0aef6e",
    "crates/gui/assets/marks/colour/qwen-code.svg": "24156c849c9124505e13b38c6583a9d5d85a1f57d996c324d967f480a4d88696",
    "crates/gui/assets/marks/colour/rclone.svg": "bfc8f1b25ada3a31cf3c25eb818d46c11c78717c0ca0d3d42c00f25af69b3eb5",
    "crates/gui/assets/marks/colour/ruby.svg": "128ab0befae77abb5b74f6082b9b9185a0d99558d04c98b1e56de1fa65c28ce6",
    "crates/gui/assets/marks/colour/ruff.svg": "532673cb8e47499aa06c6eee2ddb5c6212e26cf31afcea6d93443af34371edd3",
    "crates/gui/assets/marks/colour/starship.svg": "5d6a0c4b91ce00cd54c6e58d613e67fb926375fcaf46a739c7788ed6adea8bc9",
    "crates/gui/assets/marks/colour/syncthing.svg": "32a59ba5e16eea315c533d38358107984049d54c8130122cd0a63480fffa80dd",
    "crates/gui/assets/marks/colour/task.svg": "31bbfbd9df5d3c426b567ee3fc71f3a345dd8d6716a3220cdc5a18447acb3008",
    "crates/gui/assets/marks/colour/tilt.svg": "9c731cbd4dba77fbe9de69261a12ec226d261e94c09d1b315a1e34aad8b7adae",
    "crates/gui/assets/marks/colour/uv.svg": "fc5aeabf925cbdaba99f4e86635eeef2d47a5ecd715d7994490ef9082fd12bfb",
    "crates/gui/assets/marks/colour/yarn.svg": "683406caba9c47fb2ea29e6ffe7fc951da41e6678e40100acb7d62073a7c64a3",
    "crates/gui/assets/marks/colour/zig.svg": "c76f258549bdb645552a745ad70e3809b45c4285a5e085334ff5ed4196b2995d",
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
