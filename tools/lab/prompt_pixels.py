"""Check the two marked shell rows in a full-display RGB screenshot."""

from dataclasses import dataclass

READY = bytes((37, 211, 157))
READY_CELLS = len(" Ready ")


@dataclass(frozen=True)
class Screen:
    width: int
    height: int
    pixels: bytes

    def span(self, x, y, width):
        start = 3 * (y * self.width + x)
        return self.pixels[start:start + 3 * width]

    def has_strip(self, color):
        return color * 8 in self.pixels

    def terminal_origin(self):
        # The first shell line is padded with a colored space on either side.
        # Its top scanline identifies the terminal origin and the cell width.
        offset = self.pixels.find(READY * 8)
        if offset < 0 or offset % 3:
            return None
        y, x = divmod(offset // 3, self.width)
        end = offset
        row_end = 3 * (y + 1) * self.width
        while end < row_end and self.pixels[end:end + 3] == READY:
            end += 3
        cell, extra = divmod((end - offset) // 3, READY_CELLS)
        if cell < 3 or extra:
            return None
        bottom = y
        while bottom < self.height and self.span(x, bottom, cell) == READY * cell:
            bottom += 1
        if bottom - y < 3:
            return None
        return x, y, cell, bottom - y

    def marked_row(self, x, y, cell, height, color, glyphs):
        # The focused cursor can tint pixels at the right edge of the prompt.
        # Match the flat color through the middle of the last glyph's cell.
        width = cell * glyphs + cell // 2
        if x + cell * (glyphs + 1) > self.width or self.span(x, y, width) != color * width:
            return False
        # Sample inside the glyph cells, not in the padding or cursor cell.
        cutoff = max(color) - 30
        for col in range(1, glyphs + 1):
            ink = 0
            for row in range(y + 1, y + height - 1):
                rgb = self.span(x + col * cell + 1, row, cell - 2)
                ink += sum(max(rgb[i:i + 3]) < cutoff for i in range(0, len(rgb), 3))
                if ink >= 2:
                    break
            else:
                return False
        return True

    def shows_prompt(self, origin, result, prompt):
        x, top, cell, height = origin
        # A fresh result and prompt must be consecutive terminal rows in the
        # same image, not colors from the sidebar or a decoration.
        return any(self.marked_row(x, y, cell, height, *result)
                   and self.marked_row(x, y + height, cell, height, *prompt)
                   for y in range(top + height, self.height - 2 * height + 1, height))
