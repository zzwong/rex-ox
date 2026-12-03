"""Draws a test image with the kitty graphics protocol, for checking a client
that shows a pane's images. Run it in a lab pane; it writes to stdout.

  kitty_image.py draw [--at COL,ROW] [--cells W,H] [--px N] [--format F]
                      [--chunk BYTES] [--id N] [--z Z] [--crop X,Y,W,H]
                      [--offset X,Y] [--below N] [--unicode-placeholder]
  kitty_image.py replace --times N [--interval S] [same options as draw]
  kitty_image.py delete [--id N]        deletes the image and its placements
  kitty_image.py clear                  deletes every image on the screen

`draw` paints a square of N pixels in four quadrants, red top left, green
top right, blue bottom left and yellow bottom right, so a screenshot shows
both where the image landed and whether it is the right way up. With
`--cells` it is stretched over exactly that many cells, whatever the cell
size in pixels; `--cells 0,0` leaves it at its size in pixels, which the
terminal turns into cells with its own cell size. `--at` is zero-based.
The cursor then goes to the first column, `--below` rows under the image
(under its first row with `--cells 0,0`), so a shell's prompt doesn't
cover it.

With `--unicode-placeholder`, the image is fit to the rectangle instead of
stretched. Each row starts with explicit coordinates and the high image ID
byte; the remaining cells inherit from their left neighbour.

`replace` sends the same image id again and again, each time with the
quadrants rotated one step, as a program that redraws its picture does.

F is rgba (f=32), rgb (f=24) or png (f=100, built with zlib). `--chunk`
splits the base64 payload into chunks of at most that many bytes (m=1).
"""

import argparse
import base64
import struct
import sys
import time
import zlib

QUADRANTS = [(0xE0, 0x20, 0x20), (0x20, 0xC0, 0x20), (0x20, 0x40, 0xE0), (0xF0, 0xD0, 0x10)]

# First 16 entries of kitty's rowcolumn-diacritics.txt, enough for a lab grid.
MARKS = "\u0305\u030d\u030e\u0310\u0312\u033d\u033e\u033f\u0346\u034a\u034b\u034c\u0350\u0351\u0352\u0357"
VIRTUAL_PLACEMENT = 17


def placeholder_rows(args) -> bytes:
    col, row = args.at
    width, height = args.cells
    low = args.id & 0xFFFFFF
    fg = f"38;5;{low}" if low < 256 else f"38;2;{low >> 16};{low >> 8 & 255};{low & 255}"
    cell = "\U0010eeee"
    tail = cell * (width - 1)
    out = f"\x1b[{fg};58;5;{VIRTUAL_PLACEMENT}m"
    for y in range(height):
        first = cell + MARKS[y] + MARKS[0] + MARKS[args.id >> 24]
        out += f"\x1b[{row + y + 1};{col + 1}H{first}{tail}"
    return (out + "\x1b[0m").encode()


def pixels(px: int, turn: int = 0, alpha: bool = True) -> bytes:
    colors = QUADRANTS[turn % 4 :] + QUADRANTS[: turn % 4]
    half = px // 2
    rows = []
    for y in range(px):
        left, right = (colors[0], colors[1]) if y < half else (colors[2], colors[3])
        one = lambda c: bytes(c) + (b"\xff" if alpha else b"")
        rows.append(one(left) * half + one(right) * (px - half))
    return b"".join(rows)


def png(px: int, turn: int) -> bytes:
    raw = pixels(px, turn, alpha=True)
    stride = px * 4
    scan = b"".join(b"\x00" + raw[y * stride : (y + 1) * stride] for y in range(px))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", px, px, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(scan)) + chunk(b"IEND", b"")


def apc(keys: str, payload: bytes = b"") -> bytes:
    return b"\x1b_G" + keys.encode() + (b";" + payload if payload else b"") + b"\x1b\\"


def transmit(args, turn: int) -> bytes:
    if args.format == "png":
        data, keys = png(args.px, turn), "f=100"
    elif args.format == "rgb":
        data, keys = pixels(args.px, turn, alpha=False), f"f=24,s={args.px},v={args.px}"
    else:
        data, keys = pixels(args.px, turn), f"f=32,s={args.px},v={args.px}"
    keys += f",a=T,i={args.id},q=2,C=1"
    if args.unicode_placeholder:
        keys += f",U=1,p={VIRTUAL_PLACEMENT}"
    else:
        keys += f",z={args.z or 0}"
    if any(args.cells):
        keys += ",c={},r={}".format(*args.cells)
    if args.crop:
        keys += ",x={},y={},w={},h={}".format(*args.crop)
    if args.offset:
        keys += ",X={},Y={}".format(*args.offset)
    b64 = base64.standard_b64encode(data)
    if not args.chunk or len(b64) <= args.chunk:
        return apc(keys, b64)
    size = args.chunk - args.chunk % 4
    parts = [b64[i : i + size] for i in range(0, len(b64), size)]
    out = apc(keys + ",m=1", parts[0])
    for p in parts[1:-1]:
        out += apc("m=1", p)
    return out + apc("m=0", parts[-1])


def pair(s: str) -> tuple[int, ...]:
    return tuple(int(v) for v in s.split(","))


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("action", choices=["draw", "replace", "delete", "clear"])
    p.add_argument("--at", type=pair, default=(2, 1))
    p.add_argument("--cells", type=pair, default=(16, 8))
    p.add_argument("--px", type=int, default=64)
    p.add_argument("--format", choices=["rgba", "rgb", "png"], default="rgba")
    p.add_argument("--chunk", type=int, default=0)
    p.add_argument("--id", type=int, default=7)
    p.add_argument("--z", type=int, help="z-index for direct placements (default: 0)")
    p.add_argument("--crop", type=pair)
    p.add_argument("--offset", type=pair)
    p.add_argument("--unicode-placeholder", action="store_true", help="display a virtual placement using text cells")
    p.add_argument("--below", type=int, default=1)
    p.add_argument("--times", type=int, default=300)
    p.add_argument("--interval", type=float, default=0.0)
    args = p.parse_args()
    if args.unicode_placeholder and args.z is not None:
        p.error("--z applies only to direct placements")
    if args.unicode_placeholder and (
        not 0 < args.id < (len(MARKS) << 24)
        or len(args.cells) != 2
        or args.cells[0] < 1
        or not 1 <= args.cells[1] <= len(MARKS)
    ):
        p.error("placeholder fixture requires positive cells, at most 16 rows, and an image ID from 1 to 0x0fffffff")
    out = sys.stdout.buffer
    if args.action == "delete":
        out.write(apc(f"a=d,d=I,i={args.id},q=2"))
    elif args.action == "clear":
        out.write(apc("a=d,d=A,q=2"))
    else:
        col, row = args.at
        go = f"\x1b[{row + 1};{col + 1}H".encode()
        times = args.times if args.action == "replace" else 1
        rows = placeholder_rows(args) if args.unicode_placeholder else b""
        for turn in range(times):
            out.write(b"\x1b7" + go + transmit(args, turn) + rows + b"\x1b8")
            out.flush()
            if args.interval:
                time.sleep(args.interval)
        out.write(f"\x1b[{row + max(args.cells[1], 1) + args.below};1H".encode())
    out.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
