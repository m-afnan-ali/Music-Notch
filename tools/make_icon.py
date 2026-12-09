"""Generates assets/icon.ico (multi-size) and assets/icon.png.

A flat tomato tile: the notch hangs from the top edge and reaches a tonearm
down onto a record rising out of the bottom, as if the notch is playing it.
Small sizes drop the grooves and sheen and thicken the arm so they stay crisp.

Requires: pip install pillow
"""
import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw

SS = 8  # supersampling factor
TOMATO = (226, 86, 58, 255)
INK = (22, 21, 20, 255)
CREAM = (241, 236, 226, 255)
GROOVE = (58, 56, 54, 255)
SHEEN = (96, 92, 88, 255)


def render(n):
    small = n <= 24
    S = n * SS
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    tile = Image.new("L", (S, S), 0)
    ImageDraw.Draw(tile).rounded_rectangle((0, 0, S - 1, S - 1), S * 0.22, fill=255)
    img.paste(TOMATO, (0, 0), tile)
    clear = Image.new("RGBA", (S, S), (0, 0, 0, 0))

    # --- the record, rising out of the bottom edge
    rec = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(rec)
    cx, cy, R = S / 2, S * 1.02, S * 0.58
    d.ellipse((cx - R, cy - R, cx + R, cy + R), fill=INK)
    if not small:
        for k in (0.84, 0.68):
            rr = R * k
            d.ellipse((cx - rr, cy - rr, cx + rr, cy + rr), outline=GROOVE, width=max(1, int(S * 0.009)))
        rr = R * 0.92
        d.arc((cx - rr, cy - rr, cx + rr, cy + rr), 205, 245, fill=SHEEN, width=int(S * 0.02))
    lr = R * 0.34
    d.ellipse((cx - lr, cy - lr, cx + lr, cy + lr), fill=CREAM)
    h = R * 0.05
    d.ellipse((cx - h, cy - h, cx + h, cy + h), fill=INK)
    img.alpha_composite(Image.composite(rec, clear, tile))

    # --- the notch, hanging from the top edge with curved shoulders
    nw, nh, ear = S * 0.56, S * 0.26, (0 if small else S * 0.06)
    x0, x1 = (S - nw) / 2, (S + nw) / 2
    m = Image.new("L", (S, S), 0)
    d = ImageDraw.Draw(m)
    d.rounded_rectangle((x0, -nh, x1, nh), nh * 0.7, fill=255)
    if ear:
        d.rectangle((x0 - ear, 0, x0, ear), fill=255)
        d.rectangle((x1, 0, x1 + ear, ear), fill=255)
        d.ellipse((x0 - 2 * ear, 0, x0, 2 * ear), fill=0)
        d.ellipse((x1, 0, x1 + 2 * ear, 2 * ear), fill=0)
    m.paste(0, (0, 0), Image.eval(tile, lambda v: 255 - v))
    img.paste(INK, (0, 0), m)

    # --- the tonearm, reaching out of the notch onto the record
    d = ImageDraw.Draw(img)
    w = max(2, int(S * (0.05 if small else 0.035)))
    p0, p1, p2 = (S * 0.62, nh * 0.7), (S * 0.66, S * 0.42), (S * 0.58, S * 0.58)
    d.line([p0, p1, p2], fill=CREAM, width=w, joint="curve")
    d.ellipse((p0[0] - w, p0[1] - w, p0[0] + w, p0[1] + w), fill=CREAM)
    hx, hy = p2
    d.rounded_rectangle((hx - S * 0.05, hy - S * 0.015, hx + S * 0.02, hy + S * 0.05), S * 0.015, fill=CREAM)

    out = img.resize((n, n), Image.LANCZOS)
    buf = io.BytesIO()
    out.save(buf, "PNG", optimize=True)
    return buf.getvalue(), out


def main():
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    rendered = [render(s) for s in sizes]
    pngs = [p for p, _ in rendered]
    out = bytearray(struct.pack("<HHH", 0, 1, len(sizes)))
    offset = 6 + 16 * len(sizes)
    for s, data in zip(sizes, pngs):
        out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for data in pngs:
        out += data
    root = Path(__file__).resolve().parent.parent
    (root / "assets" / "icon.ico").write_bytes(out)
    (root / "assets" / "icon.png").write_bytes(pngs[-1])
    # preview of every size on dark and light backgrounds (not committed)
    w = sum(sizes) + 12 * len(sizes) + 12
    sheet = Image.new("RGBA", (w, 560), (28, 28, 30, 255))
    ImageDraw.Draw(sheet).rectangle((0, 280, w, 560), fill=(238, 238, 240, 255))
    x = 12
    for s, (_, im) in zip(sizes, rendered):
        sheet.paste(im, (x, 140 - s // 2), im)
        sheet.paste(im, (x, 420 - s // 2), im)
        x += s + 12
    (root / "target").mkdir(exist_ok=True)
    sheet.save(root / "target" / "icon-preview.png")
    print("wrote assets/icon.ico and assets/icon.png")


if __name__ == "__main__":
    main()
