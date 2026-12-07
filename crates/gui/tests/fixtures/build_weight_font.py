"""Generate the font test fixtures with fonttools==4.59.2; no external font data."""

from io import BytesIO
from pathlib import Path

from fontTools.designspaceLib import AxisDescriptor, DesignSpaceDocument, SourceDescriptor
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTCollection
from fontTools.varLib import build


def master(weight, ink, advance, family="Weight Test", style="Regular", cjk=False, combining=False):
    fb = FontBuilder(1000, isTTF=True)
    cmap = {ord("m"): "m"}
    if cjk:
        cmap[ord("文")] = "uni6587"
    if combining:
        cmap[0x0301] = "acutecomb"
    fb.setupGlyphOrder([".notdef", *cmap.values()])
    fb.setupCharacterMap(cmap)
    pen = TTGlyphPen(None)
    slant = 80 if style == "Italic" else 0
    pen.moveTo((64, 0))
    pen.lineTo((64 + slant, 750))
    pen.lineTo((64 + slant + ink, 750))
    pen.lineTo((64 + ink, 0))
    pen.closePath()
    glyphs = {".notdef": TTGlyphPen(None).glyph(), "m": pen.glyph()}
    metrics = {".notdef": (advance, 0), "m": (advance, 64)}
    if cjk:
        pen = TTGlyphPen(None)
        for y in (0, 500):
            pen.moveTo((64, y))
            pen.lineTo((64, y + ink))
            pen.lineTo((424, y + ink))
            pen.lineTo((424, y))
            pen.closePath()
        glyphs["uni6587"] = pen.glyph()
        metrics["uni6587"] = (advance + 200, 64)
    if combining:
        pen = TTGlyphPen(None)
        pen.moveTo((32, 800))
        pen.lineTo((32, 960))
        pen.lineTo((32 + ink, 960))
        pen.lineTo((32 + ink, 800))
        pen.closePath()
        glyphs["acutecomb"] = pen.glyph()
        metrics["acutecomb"] = (0, 32)
    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable({"familyName": family, "styleName": style, "psName": f"{family.replace(' ', '')}-{style}"})
    fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWeightClass=weight)
    if style == "Italic":
        fb.font["head"].macStyle = 2
        fb.font["OS/2"].fsSelection = 1
    fb.setupPost(isFixedPitch=1)
    # The device-independent advance and visible ink vary separately.
    fb.font["head"].created = fb.font["head"].modified = 2082844800
    fb.font.recalcTimestamp = False
    return fb.font


def variable_cjk(family, maximum, masters):
    design = DesignSpaceDocument()
    design.addAxis(AxisDescriptor(tag="wght", name="Weight", minimum=100, default=100, maximum=maximum))
    for weight, ink, advance in masters:
        design.addSource(SourceDescriptor(name=str(weight), location={"Weight": weight},
                                          font=master(weight, ink, advance, family, "Thin", cjk=True,
                                                      combining=True)))
    variable, _, _ = build(design)
    return variable


def build_cjk_collection():
    # Use the script fallback name so a listed family has a real competitor.
    variable = variable_cjk("Noto Sans CJK SC", 900, [(100, 40, 480), (400, 140, 600), (700, 260, 720), (900, 330, 780)])
    collection = TTCollection()
    collection.fonts = [master(400, 100, 500, "Collection Decoy"), variable]
    collection.save(Path(__file__).with_name("cjk-weight-test.ttc"))


def main():
    build_cjk_collection()
    master(400, 190, 640, "Listed CJK Test", cjk=True, combining=True).save(Path(__file__).with_name("listed-cjk-test.ttf"))
    master(700, 280, 820, "Listed CJK Test", "Bold").save(Path(__file__).with_name("listed-cjk-bold-test.ttf"))
    variable_cjk("Capped CJK Test", 600, [(100, 40, 480), (400, 140, 600), (600, 240, 700)]).save(
        Path(__file__).with_name("capped-cjk-test.ttf")
    )
    master(400, 190, 640, "Static Italic Test", "Italic").save(Path(__file__).with_name("static-italic-test.ttf"))
    design = DesignSpaceDocument()
    design.addAxis(AxisDescriptor(tag="wght", name="Weight", minimum=100, default=400, maximum=900))
    for weight, ink, advance in [(100, 40, 480), (400, 140, 600), (900, 330, 780)]:
        design.addSource(SourceDescriptor(name=str(weight), location={"Weight": weight}, font=master(weight, ink, advance)))
    var_font, _, _ = build(design)
    data = BytesIO()
    var_font.save(data)
    Path(__file__).with_name("weight-test.ttf").write_bytes(data.getvalue())
    master(400, 140, 600, "Lilex").save(Path(__file__).with_name("regular-only-test.ttf"))
    for weight, ink, advance, style in [
        (100, 40, 750, "Thin"),
        (400, 140, 800, "Regular"),
        (600, 210, 860, "Semibold"),
        (700, 260, 900, "Bold"),
    ]:
        master(weight, ink, advance, "Static Weight Test", style).save(
            Path(__file__).with_name(f"static-weight-{style.lower()}-test.ttf")
        )
    master(700, 280, 960, "IBM Plex Sans", "Bold").save(Path(__file__).with_name("preferred-ui-bold-test.ttf"))


if __name__ == "__main__":
    main()
