#!/usr/bin/env python3
"""Writes gpui/windows_setup/resources/kuvo.ico, the app's icon on Windows, from the app icon's own
artwork (mac/AppIcon.icon, the light picture, as the Linux app has it): its tile edge to edge with
rounded corners, at each size Windows draws. Run it when the artwork changes:

    python3 scripts/windows-icon.py

Needs only Python.
"""
import os
import struct
import zlib

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
ARTWORK = os.path.join(ROOT, "mac/AppIcon.icon/Assets/artwork-light.png")
OUT = os.path.join(ROOT, "gpui/windows_setup/resources/kuvo.ico")
SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 256]
CORNER = 0.2


def read_png(path):
    """An 8-bit RGB or RGBA picture as (side, rows of [r, g, b, …] per pixel)."""
    data = open(path, "rb").read()
    at, packed = 8, b""
    while at < len(data):
        length, kind = struct.unpack(">I4s", data[at:at + 8])
        body = data[at + 8:at + 8 + length]
        if kind == b"IHDR":
            width, height, depth, colour, _, _, interlaced = struct.unpack(">IIBBBBB", body)
            assert depth == 8 and colour in (2, 6) and not interlaced and width == height, "an unexpected picture"
        elif kind == b"IDAT":
            packed += body
        at += length + 12
    raw, n = zlib.decompress(packed), 4 if colour == 6 else 3
    stride, rows, above = width * n, [], bytearray(width * n)
    for y in range(height):
        start = y * (stride + 1)
        how, row = raw[start], bytearray(raw[start + 1:start + 1 + stride])
        for x in range(stride if how else 0):
            a = row[x - n] if x >= n else 0
            b, c = above[x], above[x - n] if x >= n else 0
            if how == 1:
                add = a
            elif how == 2:
                add = b
            elif how == 3:
                add = (a + b) // 2
            else:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                add = a if pa <= pb and pa <= pc else b if pb <= pc else c
            row[x] = (row[x] + add) & 255
        rows.append([row[i:i + 3] for i in range(0, stride, n)])
        above = row
    return width, rows


def shrink(rows, size):
    """The rows' lines averaged down to `size` of them (then again, turned, for the columns)."""
    side, out = len(rows), []
    for at in range(size):
        low, high = at * side / size, (at + 1) * side / size
        parts = [(rows[y], min(y + 1, high) - max(y, low)) for y in range(int(low), min(side, int(high - 1e-9) + 1))]
        total = sum(weight for _, weight in parts)
        out.append([[sum(row[x][c] * weight for row, weight in parts) / total for c in range(3)] for x in range(len(rows[0]))])
    return out


def covered(x, y, size):
    """How much of a pixel is inside the rounded tile."""
    r, grid, inside = CORNER * size, 8, 0
    for i in range(grid):
        for j in range(grid):
            px, py = x + (i + 0.5) / grid, y + (j + 0.5) / grid
            dx, dy = max(r - px, px - size + r, 0), max(r - py, py - size + r, 0)
            inside += dx * dx + dy * dy <= r * r
    return inside / grid ** 2


def write_png(pixels):
    size = len(pixels)
    raw = b"".join(b"\0" + b"".join(bytes(pixel) for pixel in row) for row in pixels)
    chunk = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def write_dib(pixels):
    """As Windows' own resource tools take the small sizes: a bitmap, bottom up, and its mask."""
    size = len(pixels)
    head = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    colours = b"".join(bytes((b, g, r, a)) for row in reversed(pixels) for r, g, b, a in row)
    return head + colours + bytes(((size + 31) // 32 * 4) * size)


def main():
    _, rows = read_png(ARTWORK)
    pictures = []
    for size in SIZES:
        turned = [list(column) for column in zip(*shrink(rows, size))]
        small = [list(row) for row in zip(*shrink(turned, size))]
        pixels = [[[min(255, int(c + 0.5)) for c in small[y][x]] + [int(255 * covered(x, y, size) + 0.5)] for x in range(size)] for y in range(size)]
        pictures.append((size, write_png(pixels) if size == 256 else write_dib(pixels)))
    at, entries = 6 + 16 * len(pictures), b""
    for size, body in pictures:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(body), at)
        at += len(body)
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "wb") as file:
        file.write(struct.pack("<HHH", 0, 1, len(pictures)) + entries + b"".join(body for _, body in pictures))
    print("Wrote", os.path.relpath(OUT, ROOT), os.path.getsize(OUT), "bytes")


main()
