"""Tells whether a screenshot shows something. Standard library only, so that no
runner needs a package for it."""

import collections
import struct
import sys
import zlib


def pixels(path):
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise RuntimeError(f"{path} is not a PNG")
    offset, packed = 8, b""
    while offset < len(data):
        length, kind = struct.unpack(">I4s", data[offset : offset + 8])
        body = data[offset + 8 : offset + 8 + length]
        if kind == b"IHDR":
            width, height, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            packed += body
        offset += 12 + length
    channels = {0: 1, 2: 3, 4: 2, 6: 4}.get(color)
    if channels is None or depth not in (8, 16) or interlace:
        raise RuntimeError(f"{path}: unsupported PNG (color {color}, depth {depth})")
    step = channels * depth // 8
    stride = width * step
    raw = zlib.decompress(packed)
    previous = bytearray(stride)
    seen = collections.Counter()
    for y in range(height):
        start = y * (stride + 1)
        kind, row = raw[start], bytearray(raw[start + 1 : start + 1 + stride])
        for x in range(stride):
            left = row[x - step] if x >= step else 0
            up = previous[x]
            corner = previous[x - step] if x >= step else 0
            if kind == 1:
                row[x] = (row[x] + left) & 255
            elif kind == 2:
                row[x] = (row[x] + up) & 255
            elif kind == 3:
                row[x] = (row[x] + (left + up) // 2) & 255
            elif kind == 4:
                guess = left + up - corner
                distances = abs(guess - left), abs(guess - up), abs(guess - corner)
                best = (left, up, corner)[distances.index(min(distances))]
                row[x] = (row[x] + best) & 255
        previous = row
        seen.update(bytes(row[x : x + step]) for x in range(0, stride, step))
    return width, height, seen


def check(path):
    """Fails on an empty picture or one that is nearly all one colour."""
    width, height, seen = pixels(path)
    total = width * height
    if not total:
        raise RuntimeError(f"{path} is empty")
    share = seen.most_common(1)[0][1] / total
    found = f"{width}x{height}, {len(seen)} colours, most common {share:.1%}"
    # The main screen is mostly black with antialiased text and a coloured map:
    # measured on Windows, far above 100 colours and far below 98% for one.
    if len(seen) < 100 or share > 0.98:
        raise RuntimeError(f"{path} is flat: {found}")
    return found


if __name__ == "__main__":
    for name in sys.argv[1:]:
        print(name, check(name))
