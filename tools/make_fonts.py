"""Makes the bundled fonts in assets/fonts from the official Google Fonts files.

Download these from https://github.com/google/fonts (both are OFL 1.1):
  ofl/bricolagegrotesque/BricolageGrotesque[opsz,wdth,wght].ttf
  ofl/jetbrainsmono/JetBrainsMono[wght].ttf

  python tools/make_fonts.py <bricolage.ttf> <jetbrainsmono.ttf>

Each output is one fixed weight, Latin only and unhinted, which keeps all
three under 60 KB. Song names in other scripts fall back to Windows' fonts.

Requires: pip install fonttools
"""
import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

OUT = Path(__file__).resolve().parent.parent / "assets" / "fonts"
UNICODES = (
    "U+0020-007E,U+00A0-017F,U+0192,U+02C6,U+02DA,U+02DC,U+2013-2014,"
    "U+2018-201E,U+2022,U+2026,U+2032-2033,U+20AC,U+2122"
)


def make(src, dst, axes, family=None, style=None):
    font = instancer.instantiateVariableFont(TTFont(src), axes, updateFontNames=True)
    opts = subset.Options()
    opts.layout_features = ["kern", "liga", "calt", "tnum", "lnum", "ccmp", "locl", "mark", "mkmk"]
    opts.name_IDs = ["*"]
    opts.notdef_outline = True
    opts.hinting = False
    opts.desubroutinize = True
    s = subset.Subsetter(opts)
    s.populate(unicodes=subset.parse_unicodes(UNICODES))
    s.subset(font)
    if family:
        # One family name for both weights, so the app can ask for "bold".
        bold = style == "Bold"
        name = font["name"]
        for nid in (16, 17, 21, 22, 25):
            name.removeNames(nameID=nid)
        ps = family.replace(" ", "") + "-" + style
        for ids in ((3, 1, 0x409), (1, 0, 0)):
            name.setName(family, 1, *ids)
            name.setName(style, 2, *ids)
            name.setName(family + ("" if style == "Regular" else " " + style), 4, *ids)
            name.setName(ps, 3, *ids)
            name.setName(ps, 6, *ids)
        os2 = font["OS/2"]
        os2.usWeightClass = 700 if bold else 400
        os2.fsSelection = (os2.fsSelection & ~0b1100001) | (0b100000 if bold else 0b1000000)
        font["head"].macStyle = 1 if bold else 0
        # Windows builds the family name from this table ("... 14pt"), and the
        # app then can't find the font by its plain name.
        del font["STAT"]
    font.save(OUT / dst)
    print(dst, (OUT / dst).stat().st_size, "bytes")


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    bricolage, mono = sys.argv[1], sys.argv[2]
    OUT.mkdir(parents=True, exist_ok=True)
    make(bricolage, "BricolageGrotesque-Bold.ttf", {"wght": 700, "opsz": 14, "wdth": 100}, "Bricolage Grotesque", "Bold")
    make(bricolage, "BricolageGrotesque-Regular.ttf", {"wght": 400, "opsz": 12, "wdth": 100}, "Bricolage Grotesque", "Regular")
    make(mono, "JetBrainsMono-Regular.ttf", {"wght": 400})


if __name__ == "__main__":
    main()
