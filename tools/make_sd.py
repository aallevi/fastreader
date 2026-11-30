"""Draws the SD card shown when the card is out: space-age light grey,
hard light from the side, gold-plated contacts in a little red plastic,
slightly worn (scuffs, a chipped corner, paint worn through; no rust).

The master is a 192x256 pixel grid; the reader gets it scaled to 52x71
with at most 256 colours, in assets/sprites/sd.bin: b"FRSD1", width,
height (u8 each), colour count n (u8; 0 means 256), n colours (RGB), then
one colour index per pixel (0 = see-through).

    tools/.venv/bin/python tools/make_sd.py [preview.png]
"""
import random, sys
from pathlib import Path
from PIL import Image

# A microSD's proportions: 11 x 15 mm.
MW, MH = 188, 256  # the master grid
OW, OH = 52, 71    # what the reader shows (in proportion with the window)
CUT = 0            # (microSD: no cut corner)
EDGE = 10          # the bevel's width
LIGHT_FROM_LEFT = True

def inside(x, y):
    if not (8 <= x < MW - 8 and 6 <= y < MH - 6):
        return False
    # the microSD's notch on the left side: a step in, then a slant back out
    n0, n1, n2 = int(MH * 0.36), int(MH * 0.44), int(MH * 0.52)
    if n0 <= y < n1 and x < 8 + 14:
        return False
    if n1 <= y < n2 and x < 8 + 14 - (y - n1) * 14 // (n2 - n1):
        return False
    # softly rounded corners
    for (cx, cy) in ((14, 12), (MW - 15, 12), (14, MH - 13), (MW - 15, MH - 13)):
        if abs(x - cx) <= 6 and abs(y - cy) <= 6 and (x - cx) ** 2 + (y - cy) ** 2 > 36 and ((x < cx) == (cx < MW // 2)) and ((y < cy) == (cy < MH // 2)):
            return False
    # a chip out of the bottom-right corner (worn)
    if (x - (MW - 12)) ** 2 + (y - (MH - 9)) ** 2 < 50:
        return False
    return True

def dist_left(x, y, cap):
    for d in range(cap):
        if not inside(x - d - 1, y) or not inside(x - d - 1, y - d - 1):
            return d
    return cap

def dist(x, y, dx, dy, cap):
    for d in range(cap):
        if not inside(x + dx * (d + 1), y + dy * (d + 1)):
            return d
    return cap

random.seed(5)
img = Image.new("RGBA", (MW, MH), (0, 0, 0, 0))
px = img.load()
# body: light grey, cool; hard light from the left -> bright left bevel,
# a lit face, a sharp shadowed right bevel and bottom
for y in range(MH):
    for x in range(MW):
        if not inside(x, y):
            continue
        l = dist_left(x, y, EDGE + 1)
        r = dist(x, y, 1, 0, EDGE + 1)
        b = dist(x, y, 0, 1, EDGE + 1)
        t = dist(x, y, 0, -1, EDGE + 1)
        v = 196  # the face
        if l <= 2: v = 248
        elif l < EDGE: v = 226
        if t < 4: v = max(v, 214)
        if r < EDGE: v = 132 if r > 2 else 96
        if b < EDGE: v = min(v, 150 if b > 2 else 104)
        # faint vertical brushing on the face
        if l >= EDGE and r >= EDGE and x % 6 == 0: v -= 4
        px[x, y] = (v - 2, v, v + 4, 255)

def rect(x0, y0, x1, y1, c):
    for y in range(y0, y1):
        for x in range(x0, x1):
            if inside(x, y): px[x, y] = c

# the red plastic around the contacts, and eight gold pads in a row near
# the top (a microSD's), each lit hard on its left
gx0, gx1, gy0, gy1 = 22, MW - 18, 16, 74
rect(gx0, gy0, gx1, gy1, (150, 28, 30, 255))
rect(gx0, gy0, gx0 + 4, gy1, (206, 64, 58, 255))
rect(gx1 - 5, gy0, gx1, gy1, (84, 12, 14, 255))
rect(gx0, gy1 - 4, gx1, gy1, (96, 14, 16, 255))
pw, gap = 13, 5
for k in range(8):
    x0 = gx0 + 7 + k * (pw + gap)
    x1 = x0 + pw
    top = gy0 + 7 if k not in (0, 7) else gy0 + 14   # the end pads are shorter
    rect(x0, top, x1, gy1 - 9, (212, 164, 52, 255))
    rect(x0, top, x0 + 3, gy1 - 9, (252, 226, 140, 255))
    rect(x1 - 3, top, x1, gy1 - 9, (138, 98, 24, 255))
    rect(x0, gy1 - 12, x1, gy1 - 9, (120, 84, 20, 255))
    rect(x1, top + 2, x1 + 2, gy1 - 7, (60, 8, 10, 255))

# the grip lip along the bottom edge
rect(16, MH - 30, MW - 16, MH - 27, (238, 238, 242, 255))
rect(16, MH - 27, MW - 16, MH - 24, (110, 112, 118, 255))

# an engraved SD logo panel: a recessed rectangle
lx0, ly0, lx1, ly1 = 36, 120, MW - 30, 186
rect(lx0, ly0, lx1, ly1, (184, 186, 190, 255))
rect(lx0, ly0, lx1, ly0 + 3, (120, 122, 128, 255))   # its top in shadow (recessed)
rect(lx0, ly0, lx0 + 3, ly1, (120, 122, 128, 255))
rect(lx1 - 3, ly0, lx1, ly1, (240, 240, 244, 255))   # the far edge lit
rect(lx0, ly1 - 3, lx1, ly1, (226, 226, 230, 255))
FONT = {"S": ["#####", "#....", "#....", "#####", "....#", "....#", "#####"],
        "D": ["####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####."]}
sc, ox, oy = 6, lx0 + 20, ly0 + 12
for ch in "SD":
    for j, row in enumerate(FONT[ch]):
        for i, c in enumerate(row):
            if c == "#":
                rect(ox + i * sc, oy + j * sc, ox + i * sc + sc, oy + j * sc + sc, (88, 90, 96, 255))
                rect(ox + i * sc + sc, oy + j * sc, ox + i * sc + sc + 1, oy + j * sc + sc, (236, 236, 240, 255))
    ox += 6 * sc + 8

# slightly ruined: scuffs, scratches, paint worn through to darker grey
def scratch(x0, y0, n, dx, dy):
    for i in range(n):
        x, y = int(x0 + i * dx), int(y0 + i * dy)
        if inside(x, y): px[x, y] = (110, 112, 118, 255)
        if inside(x, y - 1): px[x, y - 1] = (244, 244, 248, 255)
scratch(24, 200, 40, 1, 0.35)
scratch(110, 214, 22, 1, -0.6)
scratch(40, 96, 18, 1, 0.9)
for (cx, cy, rad) in [(150, 210, 6), (40, 200, 4), (150, 104, 3)]:
    for y in range(cy - rad, cy + rad):
        for x in range(cx - rad, cx + rad):
            if (x - cx) ** 2 + (y - cy) ** 2 < rad * rad and inside(x, y) and random.random() < 0.8:
                px[x, y] = (150, 152, 158, 255) if (x + y) % 3 else (124, 126, 132, 255)

# a dark outline
out = img.copy(); op = out.load()
for y in range(MH):
    for x in range(MW):
        if px[x, y][3] == 0 and any(0 <= x + a < MW and 0 <= y + b < MH and px[x + a, y + b][3] for a, b in ((1, 0), (-1, 0), (0, 1), (0, -1))):
            op[x, y] = (28, 30, 34, 255)
master = out

# the reader's version: scaled down, at most 256 colours
small = master.resize((OW, OH), Image.LANCZOS)
alpha = small.split()[3].point(lambda a: 255 if a > 110 else 0)
rgb = Image.new("RGB", (OW, OH), (0, 0, 0)); rgb.paste(small.convert("RGB"), mask=alpha)
q = rgb.quantize(colors=255, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
n = len(q.getcolors(256) or []) or 255
pal = q.getpalette()[: 255 * 3]
data = bytearray(b"FRSD1") + bytes([OW, OH, 0]) + bytes([0, 0, 0]) + bytes(pal)
qp = q.load(); ap = alpha.load()
for y in range(OH):
    for x in range(OW):
        data.append(qp[x, y] + 1 if ap[x, y] else 0)
out_path = Path(__file__).resolve().parent.parent / "assets/sprites/sd.bin"
out_path.write_bytes(bytes(data))
print(out_path, len(data), "bytes")
if len(sys.argv) > 1:
    bg = Image.new("RGB", (MW, MH), (192, 192, 192)); bg.paste(master, mask=master.split()[3])
    dev = Image.new("RGB", (OW, OH), (192, 192, 192)); dev.paste(rgb, mask=alpha)
    s = Image.new("RGB", (MW * 2 + OW * 3 + 30, MH * 2), "white")
    s.paste(bg.resize((MW * 2, MH * 2), Image.NEAREST), (0, 0))
    s.paste(dev.resize((OW * 3, OH * 3), Image.NEAREST), (MW * 2 + 30, 0))
    s.save(sys.argv[1])
