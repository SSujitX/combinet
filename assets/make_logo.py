"""Draws the Combinet logo: three internet sources merging into one stream.

Run: python assets/make_logo.py
Writes assets/logo.png (in-app), assets/icon.ico (exe/window), assets/logo-1024.png.
"""

from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent
S = 2048  # draw large, then downscale for smooth edges

TOP = (20, 184, 166)  # teal
BOTTOM = (79, 70, 229)  # indigo
WHITE = (255, 255, 255, 255)


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def bezier(p0, p1, p2, p3, steps=200):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        u = 1 - t
        x = u**3 * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t**3 * p3[0]
        y = u**3 * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t**3 * p3[1]
        pts.append((x, y))
    return pts


def thick_line(draw, pts, width, fill):
    """Stamp circles densely along the path: smooth, gap-free round strokes."""
    r = width / 2
    dense = [pts[0]]
    for (x0, y0), (x1, y1) in zip(pts, pts[1:]):
        dist = max(abs(x1 - x0), abs(y1 - y0))
        n = max(1, int(dist / 2))
        for i in range(1, n + 1):
            dense.append((x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n))
    for x, y in dense:
        draw.ellipse((x - r, y - r, x + r, y + r), fill=fill)


def draw_logo(size=S):
    k = size / 1024
    # Diagonal gradient tile.
    grad = Image.new("RGBA", (size, size))
    gd = ImageDraw.Draw(grad)
    for y in range(size):
        gd.line([(0, y), (size, y)], fill=lerp(TOP, BOTTOM, y / size) + (255,))
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size - 1, size - 1), radius=230 * k, fill=255)
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    img.paste(grad, (0, 0), mask)

    d = ImageDraw.Draw(img)
    merge = (600 * k, 512 * k)
    sources = [(230 * k, 300 * k), (230 * k, 512 * k), (230 * k, 724 * k)]
    for sx, sy in sources:
        pts = bezier((sx, sy), (420 * k, sy), (470 * k, merge[1]), merge)
        thick_line(d, pts, round(80 * k), WHITE)
    # One combined stream out to the right.
    thick_line(d, [merge, (790 * k, 512 * k)], round(128 * k), WHITE)
    # Source dots and the output node.
    for sx, sy in sources:
        r = 72 * k
        d.ellipse((sx - r, sy - r, sx + r, sy + r), fill=WHITE)
    r = 104 * k
    cx, cy = 800 * k, 512 * k
    d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=WHITE)
    r2 = 46 * k
    d.ellipse((cx - r2, cy - r2, cx + r2, cy + r2), fill=lerp(TOP, BOTTOM, 0.5) + (255,))
    return img


def main():
    big = draw_logo()
    big.resize((1024, 1024), Image.LANCZOS).save(HERE / "logo-1024.png")
    big.resize((256, 256), Image.LANCZOS).save(HERE / "logo.png")
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    big.resize((256, 256), Image.LANCZOS).save(
        HERE / "icon.ico", sizes=[(s, s) for s in sizes]
    )
    print("wrote logo.png, logo-1024.png, icon.ico")


if __name__ == "__main__":
    main()
