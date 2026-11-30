"""Draws the SD card shown when the card is out: an old relic, lit low and
hard from the left, its gold contacts set in red gum. 76x100 pixels in at
most 16 colours, written to assets/sprites/sd.bin as: b"FRSD1", width,
height (u8 each), colour count, colours (RGB), then one colour index per
pixel (0 = see-through).

    tools/.venv/bin/python tools/make_sd.py [preview.png]
"""
import math, random, sys
from pathlib import Path
from PIL import Image

W, H = 76, 100
random.seed(7)
CUT = 18  # the cut corner, top left


def inside(x, y):
    if not (3 <= x < W - 3 and 2 <= y < H - 2):
        return False
    if x + y < CUT + 5:
        return False
    # a worn chip out of the bottom-left corner
    if (x - 3) ** 2 + (y - (H - 3)) ** 2 < 9:
        return False
    return True


def noise(x, y, s=1.0):
    # blocky grain (2x2) so it reads as pixel art, not smooth noise
    random.seed(hash((x // 2, y // 2, int(s * 10))) & 0xFFFFFFFF)
    return random.random()


img = Image.new("RGBA", (W, H), (0, 0, 0, 0))
px = img.load()
LIGHT = (-1.0, -0.25)  # low, from the left


def shade_body(x, y):
    # distance from the lit left edge: a fast falloff, low raking light
    left = next((d for d in range(0, 12) if not inside(x - d - 1, y)), 12)
    right = next((d for d in range(0, 14) if not inside(x + d + 1, y)), 14)
    base = 62
    if left == 0: v = 190
    elif left == 1: v = 140
    elif left <= 3: v = 100
    else: v = base
    if right <= 1: v = 16
    elif right <= 4: v = min(v, 28)
    elif right <= 8: v = min(v, 42)
    if not inside(x, y + 1): v = min(v, 20)
    if not inside(x, y - 1): v = max(v - 10, 30)
    # worn metal grain
    v += (noise(x, y) - 0.5) * 14
    return v


for y in range(H):
    for x in range(W):
        if not inside(x, y):
            continue
        v = shade_body(x, y)
        r, g, b = v, v * 0.98, v * 0.93  # iron, a little warm
        px[x, y] = (int(r), int(g), int(b), 255)

# the red gum frame and the gold plates sunk in it
gx0, gx1, gy0, gy1 = 22, W - 12, 8, 36
for y in range(gy0, gy1 + 1):
    for x in range(gx0, gx1 + 1):
        if not inside(x, y): continue
        lit = x - gx0
        if lit == 0: c = (176, 52, 40)
        elif lit == 1: c = (140, 32, 28)
        elif x >= gx1 - 2 or y >= gy1 - 1: c = (44, 8, 8)
        else:
            c = (104, 18, 18)
            if noise(x, y, 2) > 0.8: c = (88, 14, 14)
        px[x, y] = (*c, 255)
plates = 4
pw, gap = 7, 3
start = gx0 + 4
for k in range(plates):
    x0 = start + k * (pw + gap)
    x1 = x0 + pw - 1
    for y in range(gy0 + 4, gy1 - 3):
        for x in range(x0, x1 + 1):
            t = (x - x0)
            if t == 0: c = (236, 204, 120)
            elif t == 1: c = (204, 160, 64)
            elif t >= pw - 2: c = (96, 68, 18)
            else: c = (176, 130, 40)
            if y == gy1 - 4: c = (70, 50, 14)
            if noise(x, y, 3 + k) > 0.94: c = (96, 68, 18)  # a little tarnish
            px[x, y] = (*c, 255)
    # each plate casts a shadow to its right, on the gum
    for y in range(gy0 + 5, gy1 - 2):
        if x1 + 1 <= gx1: px[x1 + 1, y] = (40, 6, 6, 255)

# engraved "SD": the cut catches light on its right side
FONT = {
    "S": ["#####", "#....", "#....", "#####", "....#", "....#", "#####"],
    "D": ["####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####."],
}
ox, oy, sc = 26, 52, 2
for ch in "SD":
    for j, row in enumerate(FONT[ch]):
        for i, c in enumerate(row):
            if c != "#": continue
            for a in range(sc):
                for b in range(sc):
                    x, y = ox + i * sc + a, oy + j * sc + b
                    px[x, y] = (20, 20, 22, 255)
                    if inside(x + 1, y) and px[x + 1, y][0] > 40: px[x + 1, y] = (110, 108, 100, 255)
    ox += 14

# scratches (diagonal) and rust
for (x0, y0, n) in [(14, 72, 9), (40, 80, 6), (50, 68, 4)]:
    for i in range(n):
        x, y = x0 + i, y0 + i // 2
        if inside(x, y): px[x, y] = (24, 24, 26, 255)
        if inside(x, y - 1): px[x, y - 1] = (120, 118, 110, 255)
for (x, y) in [(34, 88), (35, 88), (35, 89), (58, 76), (20, 46)]:
    if inside(x, y): px[x, y] = (110, 64, 30, 255)

# outline
out = img.copy(); op = out.load()
for y in range(H):
    for x in range(W):
        if px[x, y][3] == 0 and any(0 <= x + a < W and 0 <= y + b < H and px[x + a, y + b][3] for a, b in ((1, 0), (-1, 0), (0, 1), (0, -1))):
            op[x, y] = (8, 8, 10, 255)
img = out

# down to 16 colours (keeps it pixel art), index 0 = see-through
rgb = Image.new("RGB", (W, H), (0, 0, 0)); rgb.paste(img, mask=img.split()[3])
# A fixed palette, chosen by hand: iron greys, three golds, three reds, rust.
PAL = [(10, 10, 12), (26, 26, 28), (40, 40, 42), (56, 55, 53), (72, 71, 68), (96, 94, 90), (130, 128, 120), (186, 182, 170),
       (236, 204, 120), (176, 130, 40), (96, 68, 18), (180, 54, 40), (106, 20, 20), (46, 8, 8), (112, 66, 30)]
ref = Image.new("P", (1, 1)); ref.putpalette([c for rgb_ in PAL for c in rgb_] + [0] * (768 - 3 * len(PAL)))
q = rgb.quantize(palette=ref, dither=Image.Dither.NONE)
pal = [c for rgb_ in PAL for c in rgb_]
alpha = img.split()[3].load()
data = bytearray(b"FRSD1") + bytes([W, H, 16]) + bytes([0, 0, 0]) + bytes(pal)
qp = q.load()
for y in range(H):
    for x in range(W):
        data.append(qp[x, y] + 1 if alpha[x, y] else 0)
out = Path(__file__).resolve().parent.parent / "assets/sprites/sd.bin"
out.write_bytes(bytes(data))
print(out, len(data), "bytes")
if len(sys.argv) > 1:
    prev = Image.new("RGB", (W, H), (192, 192, 192))
    for y in range(H):
        for x in range(W):
            i = data[8 + 48 + y * W + x]
            if i: prev.putpixel((x, y), tuple(data[8 + i * 3: 8 + i * 3 + 3]))
    dark = Image.new("RGB", (W, H), (40, 40, 44))
    for y in range(H):
        for x in range(W):
            i = data[8 + 48 + y * W + x]
            if i: dark.putpixel((x, y), tuple(data[8 + i * 3: 8 + i * 3 + 3]))
    s = Image.new("RGB", (W * 4 * 2 + 12, H * 4), "white")
    s.paste(prev.resize((W * 4, H * 4), Image.NEAREST), (0, 0)); s.paste(dark.resize((W * 4, H * 4), Image.NEAREST), (W * 4 + 12, 0))
    s.save(sys.argv[1])
