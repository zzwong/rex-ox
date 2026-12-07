#!/usr/bin/env python3
"""Generate original test faces with fonttools==4.59.2; no external font data."""
import struct
import zlib
from pathlib import Path

from fontTools.colorLib.builder import buildCOLR, buildCPAL
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.t2CharStringPen import T2CharStringPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import newTable
from fontTools.ttLib.tables.sbixGlyph import Glyph
from fontTools.ttLib.tables.sbixStrike import Strike
from fontTools.ttLib.tables._c_m_a_p import CmapSubtable
from fontTools.ttLib.tables.otTables import CompositeMode, ExtendMode, PaintFormat as Paint

HERE = Path(__file__).resolve().parent


def draw_box(pen, box):
    if box:
        x0, y0, x1, y1 = box
        pen.moveTo((x0, y0))
        for point in ((x0, y1), (x1, y1), (x1, y0)):
            pen.lineTo(point)
        pen.closePath()


def outline(box):
    pen = TTGlyphPen(None)
    draw_box(pen, box)
    return pen.glyph()


def cff_outline(box):
    pen = T2CharStringPen(1000, None)
    draw_box(pen, box)
    return pen.getCharString()


def face(family, postscript, cmap, glyphs, *, cff=False):
    fb = FontBuilder(1000, isTTF=not cff)
    fb.setupGlyphOrder(list(glyphs))
    fb.setupCharacterMap(cmap)
    if cff:
        fb.setupCFF(postscript, {}, {name: cff_outline(box) for name, box in glyphs.items()}, {})
    else:
        fb.setupGlyf({name: outline(box) for name, box in glyphs.items()})
    fb.setupHorizontalMetrics({name: (1000, box[0] if box else 0) for name, box in glyphs.items()})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable(dict(familyName=family, styleName='Regular', psName=postscript))
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    fb.setupPost()
    fb.font['head'].created = fb.font['head'].modified = 3700000000
    fb.font.recalcTimestamp = False
    return fb


def solid(index, alpha=1.0):
    return dict(Format=Paint.PaintSolid, PaletteIndex=index, Alpha=alpha)


def clip(glyph, paint):
    return dict(Format=Paint.PaintGlyph, Glyph=glyph, Paint=paint)


def shift(paint, dx, dy):
    return dict(Format=Paint.PaintTranslate, Paint=paint, dx=dx, dy=dy)


def layers(*paints):
    return dict(Format=Paint.PaintColrLayers, Layers=paints)


def color_line(extend, *stops):
    return dict(Extend=extend, ColorStop=[
        dict(StopOffset=offset, PaletteIndex=index, Alpha=1.0) for offset, index in stops
    ])


def ref(glyph):
    return dict(Format=Paint.PaintColrGlyph, Glyph=glyph)


def png(width, height):
    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data))

    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress((b'\0' + b'\xff\0\0\xff' * width) * height)) + chunk(b'IEND', b''))


def main():
    cmap = {ord(c): g for c, g in zip('🙂❤🚀🌕🧪🧱★👩🇺🇸🏻1\u200d\u20e3©☕🐱', (
        'smile', 'heart', 'rocket', 'moon', 'flask', 'brick', 'star', 'woman',
        'regionalU', 'regionalS', 'modifier', 'one', 'joiner', 'keycap', 'copyright', 'coffee', 'cat',
    ), strict=True)}
    swatch = (0, 0, 250, 400)
    mono = (0, 0, 500, 500)
    glyphs = {'.notdef': mono, 'swatch': swatch, 'heart': mono, 'smile': None}
    glyphs.update({g: None for g in cmap.values() if g not in glyphs})
    glyphs.update(star=mono, one=mono, frame=(0, 0, 800, 800), inside=(110, 100, 450, 400),
                  astronaut=None, flag=None, skin=None, key=None)
    glyphs.update({f'node{i}': None for i in range(16)})
    cmap_mono = {code: name for code, name in cmap.items() if name not in ('joiner', 'keycap')}
    color = face('Noto Color Emoji', 'NotoColorEmoji', cmap, glyphs)
    uvs = CmapSubtable.newSubtable(14)
    uvs.platformID, uvs.platEncID, uvs.language = 0, 5, 0xFF
    uvs.cmap = {}
    uvs.uvsDict = {0xFE0F: [(ord('❤'), 'smile')]}
    color.font['cmap'].tables.append(uvs)
    addOpenTypeFeaturesFromString(color.font, '''
        feature ccmp {
            sub woman joiner rocket by astronaut;
            sub regionalU regionalS by flag;
            sub woman modifier by skin;
            sub one keycap by key;
        } ccmp;
    ''')
    palette = buildCPAL([[(1., 0., 0., 1.), (0., 0., 1., 1.), (0., 0., 1., 0.5)]])
    color.font['CPAL'] = palette
    two_colors = layers(clip('swatch', solid(0)), shift(clip('swatch', solid(1)), 400, 200))
    radial = dict(Format=Paint.PaintRadialGradient, x0=170, y0=240, r0=80,
                  x1=240, y1=250, r1=330, ColorLine=color_line(ExtendMode.PAD, (0., 0), (1., 1)))
    linear = dict(Format=Paint.PaintLinearGradient, x0=0, y0=0, x1=200, y1=0, x2=0, y2=100,
                  ColorLine=color_line(ExtendMode.REFLECT, (0., 0), (1., 2)))
    source = shift(clip('inside', solid(2, 0.5)), 100, 50)
    rotate = dict(Format=Paint.PaintRotateAroundCenter, Paint=source, angle=90, centerX=380, centerY=250)
    composite = dict(Format=Paint.PaintComposite, SourcePaint=rotate, CompositeMode=CompositeMode.SRC_IN,
                     BackdropPaint=clip('frame', solid(0)))
    over = dict(Format=Paint.PaintComposite, SourcePaint=clip('frame', solid(1, 0.5)),
                CompositeMode=CompositeMode.SRC_OVER, BackdropPaint=clip('frame', solid(0)))
    paints = {g: two_colors for g in ('smile', 'astronaut', 'skin', 'key', 'copyright')}
    paints['cat'] = over
    # The same paint graph fits at 200 ppem but exceeds the tile work budget at 400.
    paints['flag'] = shift(layers(*[clip('frame', solid(0))] * 240), -100, -100)
    paints.update(rocket=clip('frame', radial), moon=clip('inside', composite), woman=clip('frame', linear),
                  brick=clip('swatch', solid(0xFFFF)))
    # The on-disk DAG is small, but naive traversal expands every repeated reference.
    paints['node0'] = clip('swatch', solid(0))
    for i in range(1, 16):
        paints[f'node{i}'] = layers(ref(f'node{i-1}'), ref(f'node{i-1}'))
    paints['flask'] = ref('node15')
    boxes = {g: (0, 0, 650, 600) for g in ('smile', 'astronaut', 'skin', 'key')}
    boxes.update(rocket=(0, 0, 800, 800), woman=(0, 0, 800, 800))
    color.font['COLR'] = buildCOLR(paints, version=1, glyphMap=color.font.getReverseGlyphMap(), clipBoxes=boxes)
    color.save(HERE / 'lab-colrv1.ttf')

    face('Lab Text', 'LabText', {ord('m'): 'm'}, {'.notdef': mono, 'm': mono}).save(HERE / 'lab-text.ttf')
    face('Symbola', 'LabSymbols', cmap_mono | {ord('m'): 'm'},  {
        name: (0, 0, 750, 750) for name in ('.notdef', 'm', *cmap_mono.values())
    }).save(HERE / 'lab-symbols.ttf')

    other = face('Noto Color Emoji', 'LabEmojiRejected', {ord('🙂'): 'smile', ord('❤'): 'heart', ord('☕'): 'coffee'}, {
        '.notdef': None, 'smile': None, 'swatch': swatch, 'heart': None, 'coffee': None,
    })
    other.font['CPAL'] = palette
    other.font['COLR'] = buildCOLR({'smile': clip('swatch', solid(0xFFFF))}, version=1,
                                  glyphMap=other.font.getReverseGlyphMap())
    other.save(HERE / 'lab-color-rejected.ttf')
    color.font['name'].setName('LabColorAlternate', 6, 3, 1, 0x409)
    color.font['name'].setName('LabColorAlternate', 6, 1, 0, 0)
    color.save(HERE / 'lab-color-alt.ttf')

    legacy = face('Noto Color Emoji', 'LabLegacyColor', {ord('🙂'): 'smile', ord('🚀'): 'rocket'}, {
        '.notdef': mono, 'smile': None, 'rocket': None, 'swatch': swatch, 'far': (30000, 0, 30500, 400),
    })
    legacy.font['CPAL'] = palette
    legacy.font['COLR'] = buildCOLR({'smile': [('swatch', 0)], 'rocket': [('swatch', 0), ('far', 1)]}, version=0,
                                   glyphMap=legacy.font.getReverseGlyphMap())
    legacy.save(HERE / 'lab-color-legacy.ttf')

    cff = face('Lab CFF', 'LabCFF', {ord('m'): 'm', ord('A'): 'A', ord('❤'): 'heart'}, {
        '.notdef': mono, 'm': (40, 0, 700, 500), 'A': None, 'heart': mono,
    }, cff=True)
    cff.save(HERE / 'lab-cff.otf')
    cff.font['CPAL'] = palette
    cff.font['COLR'] = buildCOLR({'A': [('m', 0)]}, version=0, glyphMap=cff.font.getReverseGlyphMap())
    cff.save(HERE / 'lab-cff-color.otf')

    bitmap = face('Noto Color Emoji', 'LabBitmap', {ord('🙂'): 'smile', ord('🚀'): 'rocket'}, {
        '.notdef': mono, 'smile': None, 'rocket': None,
    })
    bitmap.font['sbix'] = newTable('sbix')
    strike = Strike(ppem=40)
    strike.glyphs = {name: Glyph(name, graphicType='png ', imageData=png(w, h))
                     for name, w, h in [('smile', 20, 24), ('rocket', 1200, 12)]}
    bitmap.font['sbix'].strikes[40] = strike
    bitmap.save(HERE / 'lab-color-bitmap.ttf')


if __name__ == '__main__':
    main()
