"""Print the geometry of three adjacent truecolor terminal backgrounds in an XWD frame."""

import re
import struct
import sys


HEADER = struct.Struct(">25I")
# The shell paints six cells per color. Require a rectangle, not a row of
# glyph pixels, without pinning the terminal font or cell size.
MIN_WIDTH = 18
MIN_HEIGHT = 6


def signature(frame, colors):
    if len(frame) < HEADER.size:
        return None
    (size, version, layout, depth, width, height, xoffset, order, _, _, _,
     bits, stride, visual, red, green, blue, _, _, ncolors, *_) = HEADER.unpack_from(frame)
    # Support either byte order of the Xvfb TrueColor ZPixmap and ignore its
    # unused byte (or alpha for a depth-32 visual).
    if (version, layout, xoffset, bits, visual, red, green, blue) != (
        7, 2, 0, 32, 4, 0xff0000, 0xff00, 0xff
    ) or depth not in (24, 32) or order not in (0, 1):
        return None
    start = size + 12 * ncolors
    if not (size >= HEADER.size and 0 < width * 4 <= stride and 0 < height
            and start + height * stride <= len(frame)):
        return None

    pattern = []
    for rgb in colors:
        triplet = re.escape(rgb if order else rgb[::-1])
        pixel = b"." + triplet if order else triplet + b"."
        pattern.append(b"((?:%s){%d,})" % (pixel, MIN_WIDTH))
    stripes = re.compile(b"".join(pattern), re.DOTALL)
    last = None
    count = 0
    for y in range(height):
        pos = start + y * stride
        match = stripes.search(frame, pos, pos + 4 * width)
        if match is not None and (match.start() - pos) % 4 == 0:
            widths = tuple((match.end(i) - match.start(i)) // 4 for i in range(1, 4))
            if max(widths) - min(widths) <= 2:
                row = ((match.start() - pos) // 4, *widths)
                count = count + 1 if row == last else 1
                last = row
                if count >= MIN_HEIGHT:
                    return (width, height, y + 1 - count, *row)
                continue
        last, count = None, 0
    return None


if __name__ == "__main__":
    colors = [bytes(map(int, rgb.split(";"))) for rgb in sys.argv[1:]]
    if len(colors) != 3 or any(len(rgb) != 3 for rgb in colors) or len(set(colors)) != 3:
        sys.exit("expected three distinct R;G;B colors")
    found = signature(sys.stdin.buffer.read(), colors)
    if found is None:
        sys.exit(1)
    print(*found)
