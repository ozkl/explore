#!/usr/bin/env python3
"""Draw the Explore app icon (a blue rounded square with a white folder) with only the
standard library, writing an .iconset folder for `iconutil`.

Usage: make_icon.py OUTPUT.iconset
"""
import struct
import sys
import zlib
from pathlib import Path


def png(width, height, rgba):
    def chunk(tag, data):
        body = tag + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    raw = b"".join(b"\x00" + bytes(rgba[y * width * 4:(y + 1) * width * 4]) for y in range(height))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def rounded_box(x, y, x0, y0, x1, y1, r):
    """Coverage 0..1 of pixel (x, y) by a rounded rectangle, with 1px anti-aliasing."""
    if x < x0 or x > x1 or y < y0 or y > y1:
        return 0.0
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    d = ((x - cx) ** 2 + (y - cy) ** 2) ** 0.5
    return max(0.0, min(1.0, r - d + 0.5)) if r > 0 else 1.0


def blend(dst, src, a):
    return [round(d * (1 - a) + s * a) for d, s in zip(dst, src)]


def render(size):
    s = size
    top, bottom = (58, 134, 255), (28, 84, 214)
    body = (240, 246, 255)
    pixels = bytearray(s * s * 4)
    for y in range(s):
        t = y / (s - 1)
        grad = [round(top[i] * (1 - t) + bottom[i] * t) for i in range(3)]
        for x in range(s):
            px = x + 0.5, y + 0.5
            # Icon body: macOS-style squircle-ish rounded square inset from the edge.
            bg = rounded_box(px[0], px[1], s * 0.06, s * 0.06, s * 0.94, s * 0.94, s * 0.22)
            color = [0, 0, 0]
            alpha = bg
            if bg > 0:
                color = list(grad)
                # Folder: a tab on the top-left and a body below it.
                tab_a = rounded_box(px[0], px[1], s * 0.24, s * 0.30, s * 0.48, s * 0.42, s * 0.03)
                body_a = rounded_box(px[0], px[1], s * 0.22, s * 0.36, s * 0.78, s * 0.70, s * 0.05)
                # One shape (tab and body united) so there is no seam where they meet.
                color = blend(color, body, max(tab_a, body_a) * 0.97)
            i = (y * s + x) * 4
            pixels[i:i + 4] = bytes([color[0], color[1], color[2], round(alpha * 255)])
    return png(s, s, pixels)


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for base in (16, 32, 128, 256, 512):
        (out / f"icon_{base}x{base}.png").write_bytes(render(base))
        (out / f"icon_{base}x{base}@2x.png").write_bytes(render(base * 2))


if __name__ == "__main__":
    main()
