#!/usr/bin/env python3
"""Generate original test faces with fonttools==4.59.2; no external font data."""
from build_color_fonts import HERE, face


for family, filename, cmap, ink in (
    ('Lab Icon Primary', 'lab-icon-primary.ttf', 'm1文→✓│\uf07c', (50, 0, 450, 550)),
    ('Lab Icon First', 'lab-icon-first.ttf', 'm\uf07b\uf07c', (50, 0, 800, 350)),
    ('Lab Icon Second', 'lab-icon-second.ttf', 'm\uf07b\uf07c', (50, 0, 600, 700)),
):
    mapping = {ord(c): f'g{i}' for i, c in enumerate(cmap)}
    glyphs = {name: ink for name in mapping.values()}
    glyphs['.notdef'] = (50, 0, 450, 550)
    face(family, family.replace(' ', ''), mapping, {'.notdef': glyphs.pop('.notdef'), **glyphs}).save(HERE / filename)
