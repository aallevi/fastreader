"""Adds the library's cover blocks to books already converted (or on the card).

    tools/.venv/bin/python tools/add_covers.py /Volumes/FASTREADER/BOOKS/*.BK books/private/*.md

Each book gets a `<!-- cover: ... -->` header line made from its first
picture, when that picture comes before the text (see convert.cover_line).
Words don't change, so saved places stay; books with a cover line, without
pictures, or with the old picture format are left alone.
"""
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from convert import IMAGES_MAGIC2, cover_line  # noqa: E402

for f in map(Path, sys.argv[1:]):
    b = f.read_bytes()
    i = b.find(IMAGES_MAGIC2)
    end = i if i >= 0 else len(b)
    text = b[:end].decode("utf-8", "replace")
    lines = text.split("\n")
    # The header: the title line and the <!-- key: value --> lines after it.
    n = 0
    while n < len(lines) and lines[n].startswith("<!-- ") and lines[n].endswith("-->"):
        n += 1
    if any(l.startswith("<!-- cover:") for l in lines[:n]) or n == 0 or i < 0:
        print(f"{f.name}: left as it is")
        continue
    sec = b[i + len(IMAGES_MAGIC2):]
    count = struct.unpack_from("<H", sec, 0)[0]
    pics = []
    for k in range(min(count, 8)):
        w, h, off = struct.unpack_from("<HHI", sec, 4 + 8 * k)
        pics.append((w, h, sec[off : off + w * h * 2]))
    line = cover_line(text, pics)
    if not line:
        print(f"{f.name}: no cover picture before the text")
        continue
    head = "\n".join(lines[:n]) + "\n"
    f.write_bytes(head.encode() + line.encode() + b[len(head.encode()):])
    print(f"{f.name}: cover added")
