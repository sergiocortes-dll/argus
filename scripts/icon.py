"""Draws assets/argus-<size>.png and assets/argus.ico. Usage: python scripts/icon.py"""
import math
import struct
import zlib
from pathlib import Path

BG = (0x1B, 0x1F, 0x27)
ACCENT = (0x61, 0xAF, 0xEF)
SIZES = [16, 24, 32, 48, 64, 128, 256, 512, 1024]
OUT = Path(__file__).resolve().parent.parent / "assets"


def rounded_square(x, y, radius):
    qx = abs(x - 0.5) - (0.5 - radius)
    qy = abs(y - 0.5) - (0.5 - radius)
    outside = math.hypot(max(qx, 0.0), max(qy, 0.0))
    return outside + min(max(qx, qy), 0.0) - radius


def almond(x, y, half_width=0.36, half_height=0.2):
    r = (half_width**2 + half_height**2) / (2 * half_height)
    offset = r - half_height
    top = math.hypot(x - 0.5, y - (0.5 + offset)) - r
    bottom = math.hypot(x - 0.5, y - (0.5 - offset)) - r
    return max(top, bottom)


def circle(x, y, r):
    return math.hypot(x - 0.5, y - 0.5) - r


def cover(distance, pixel):
    return min(max(0.5 - distance / pixel, 0.0), 1.0)


def blend(under, over, alpha):
    return tuple(u + (o - u) * alpha for u, o in zip(under, over))


def pixel(x, y, px):
    shape = cover(rounded_square(x, y, 0.22), px)
    if shape == 0.0:
        return (0, 0, 0, 0)
    color = BG
    stroke = max(0.035, 1.2 * px)
    color = blend(color, ACCENT, cover(abs(almond(x, y)) - stroke / 2, px))
    color = blend(color, ACCENT, cover(circle(x, y, 0.13), px))
    color = blend(color, BG, cover(circle(x, y, 0.055), px))
    return (*[round(c) for c in color], round(255 * shape))


def png(size):
    px = 1.0 / size
    rows = bytearray()
    for j in range(size):
        rows.append(0)
        for i in range(size):
            rows.extend(pixel((i + 0.5) * px, (j + 0.5) * px, px))

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(bytes(rows), 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    entries = [(s, data) for s, data in images if s <= 256]
    head = struct.pack("<HHH", 0, 1, len(entries))
    offset = 6 + 16 * len(entries)
    table = b""
    blobs = b""
    for size, data in entries:
        dim = 0 if size == 256 else size
        table += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
        blobs += data
    return head + table + blobs


def main():
    OUT.mkdir(exist_ok=True)
    images = []
    for size in SIZES:
        data = png(size)
        images.append((size, data))
        if size in (32, 128, 256, 512, 1024):
            (OUT / f"argus-{size}.png").write_bytes(data)
    (OUT / "argus.ico").write_bytes(ico(images))


if __name__ == "__main__":
    main()
