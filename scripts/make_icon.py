#!/usr/bin/env python3
"""Draw the Explore app icon (a gold folder on a deep-blue tile) with only the standard library.

The tile fills the whole icon on purpose. macOS 26 wraps any icon that doesn't fill its
rounded square (e.g. a bare folder on a transparent background) in a gray tile of its own
whenever the app isn't running, so the tile is drawn here, opaque out to the edges.

Usage: make_icon.py [OUTPUT.iconset] [--png FILE]

  OUTPUT.iconset  a folder of PNGs for `iconutil` (the bundle icon of Explore.app)
  --png FILE      one 512 px PNG, embedded in the binary as the window/Dock icon
                  (crates/explore-app/assets/icon.png; scripts/bundle.sh refreshes it)
"""
import argparse
import struct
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


# Folder colors, sampled from the reference swatch: a soft gold, slightly deeper at the top.
FOLDER_TOP_COLOR = (0xEB, 0xC3, 0x52)
FOLDER_BOTTOM_COLOR = (0xED, 0xCA, 0x63)

# The tile behind it: deep blue, the complement of the gold so the folder stands out.
TILE_TOP = (44, 78, 130)
TILE_BOTTOM = (20, 36, 66)
TILE_RADIUS = 0.225  # of the tile's width: macOS's rounded-square corner
# Empty space around the tile, as on Apple's icon grid (an 824 pt tile in a 1024 pt canvas).
# Without it the Dock would draw this app's icon larger than every other app's.
GRID_MARGIN = 0.0977

# The folder in unit coordinates (0..1 of the icon), centred, at about 63% of the width.
TAB = (0.2075, 0.275, 0.4775, 0.41, 0.03375)  # x0, y0, x1, y1, corner radius
BODY = (0.185, 0.3425, 0.815, 0.725, 0.05625)
FOLDER_TOP, FOLDER_BOTTOM = TAB[1], BODY[3]  # the gradient runs over the folder's height


def lerp(a, b, t):
    return [round(a[i] * (1 - t) + b[i] * t) for i in range(3)]


def draw(size):
    """The icon filling a size x size canvas, as RGBA bytes."""
    s = size
    pixels = bytearray(s * s * 4)
    for y in range(s):
        tile = lerp(TILE_TOP, TILE_BOTTOM, y / (s - 1))
        # The folder's gradient follows the folder, not the canvas, so it looks the same at
        # any size.
        t = min(max(((y + 0.5) / s - FOLDER_TOP) / (FOLDER_BOTTOM - FOLDER_TOP), 0.0), 1.0)
        folder = lerp(FOLDER_TOP_COLOR, FOLDER_BOTTOM_COLOR, t)
        for x in range(s):
            px, py = x + 0.5, y + 0.5
            # The tile fills the canvas it is drawn on; `render` adds the margin.
            tile_a = rounded_box(px, py, 0, 0, s, s, TILE_RADIUS * s)
            tab_a = rounded_box(px, py, *(v * s for v in TAB))
            body_a = rounded_box(px, py, *(v * s for v in BODY))
            # One shape (tab and body united) so there is no seam where they meet.
            folder_a = max(tab_a, body_a)
            color = [round(tile[i] * (1 - folder_a) + folder[i] * folder_a) for i in range(3)]
            i = (y * s + x) * 4
            pixels[i:i + 4] = bytes([color[0], color[1], color[2], round(tile_a * 255)])
    return pixels


def render(size, margin=GRID_MARGIN):
    """A PNG of the icon. `margin` (0..0.5) is the fraction of the canvas left empty on every
    side."""
    inner = round(size * (1 - 2 * margin))
    art = draw(inner)
    if inner == size:
        return png(size, size, art)
    offset = (size - inner) // 2
    canvas = bytearray(size * size * 4)  # transparent
    for row in range(inner):
        start = ((row + offset) * size + offset) * 4
        canvas[start:start + inner * 4] = art[row * inner * 4:(row + 1) * inner * 4]
    return png(size, size, canvas)


def main():
    parser = argparse.ArgumentParser(description="Draw the Explore app icon.")
    parser.add_argument("iconset", nargs="?", type=Path, help="write an .iconset folder here")
    parser.add_argument("--png", type=Path, help="write a single 512 px PNG here")
    args = parser.parse_args()
    if not args.iconset and not args.png:
        parser.error("give an .iconset folder, --png FILE, or both")

    if args.iconset:
        args.iconset.mkdir(parents=True, exist_ok=True)
        for base in (16, 32, 128, 256, 512):
            (args.iconset / f"icon_{base}x{base}.png").write_bytes(render(base))
            (args.iconset / f"icon_{base}x{base}@2x.png").write_bytes(render(base * 2))
    if args.png:
        args.png.parent.mkdir(parents=True, exist_ok=True)
        args.png.write_bytes(render(512))


if __name__ == "__main__":
    main()
