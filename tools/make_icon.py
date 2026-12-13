"""Generates assets/icon.ico (multi-size) and assets/icon.png.

Side A: an orange tile with a black record rising from the bottom. The notch
cuts into the top edge, and the record's paper label holds a few lines of
the waveform. Small sizes drop the grooves and the waveform so they stay crisp.

Requires: pip install pillow
"""
import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw

SS = 8  # supersampling factor
ORANGE = (255, 90, 54, 255)
INK = (20, 18, 16, 255)
PAPER = (239, 231, 218, 255)
GROOVE = (46, 40, 34, 255)


def render(n):
    small = n <= 24
    S = n * SS
    u = S / 168.0  # the design is drawn on a 168 grid
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    tile = Image.new("L", (S, S), 0)
    ImageDraw.Draw(tile).rounded_rectangle((0, 0, S - 1, S - 1), 38 * u, fill=255)
    art = Image.new("RGBA", (S, S), ORANGE)
    d = ImageDraw.Draw(art)

    # --- the record
    cx, cy = 84 * u, (118 if small else 114) * u
    R = (72 if small else 70) * u
    d.ellipse((cx - R, cy - R, cx + R, cy + R), fill=INK)
    if not small:
        for rr in (58 * u, 47 * u):
            d.ellipse((cx - rr, cy - rr, cx + rr, cy + rr), outline=GROOVE, width=max(1, round(1.5 * u)))
    lr = (32 if n <= 48 else 28) * u
    d.ellipse((cx - lr, cy - lr, cx + lr, cy + lr), fill=PAPER)

    # --- the waveform on the label
    if not small:
        if n <= 48:
            bars = [(-10.5, 20), (0, 40), (10.5, 20)]
            bw = 7 * u
        else:
            bars = [(-13, 12), (-6, 26), (1, 36), (8, 20), (15, 10)]
            bw = 4 * u
        for dx, h in bars:
            x = cx + dx * u - bw / 2
            d.rounded_rectangle((x, cy - h * u / 2, x + bw, cy + h * u / 2), bw / 2, fill=ORANGE)

    # --- the notch cutting into the top edge
    if not small:
        x0, x1, nh = (40 if n > 48 else 36) * u, (128 if n > 48 else 132) * u, (34 if n > 48 else 38) * u
        r = 24 * u
        d.rounded_rectangle((x0, -r, x1, nh), r, fill=INK)

    art.putalpha(tile)
    img.alpha_composite(art)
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
