"""Draws the AI File Manager app icon: writes app-icon.svg (the source) and the PNG
and ICO files the app and the Windows build use, from one set of shapes.

Run from the repository root:  python3 assets/icon/make_icons.py   (needs Pillow)
"""
from pathlib import Path
from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent
ASSETS = HERE.parent
GRAD = ("#7A84EA", "#4450B8")  # design accent, light to dark
WHITE = "#FFFFFF"
ACCENT = "#5E6AD2"
STAR = "#F5B83D"

# All shapes on a 256 x 256 canvas.
BG = (16, 16, 240, 240, 52)
TAB = (56, 74, 128, 110, 12)
BODY = (56, 92, 200, 186, 16)
DIVIDER = (128, 110, 128, 168)
LINES = [(78, 120, 110, 120), (78, 140, 102, 140), (146, 120, 178, 120), (146, 140, 170, 140)]
STAR_C, STAR_R, STAR_IN = (190, 68), 34, 9


def star_points(cx, cy, r, inner):
    pts = []
    for i in range(8):
        rad = r if i % 2 == 0 else inner
        dx, dy = [(0, -1), (0.7071, -0.7071), (1, 0), (0.7071, 0.7071),
                  (0, 1), (-0.7071, 0.7071), (-1, 0), (-0.7071, -0.7071)][i]
        pts.append((cx + dx * rad, cy + dy * rad))
    return pts


def svg():
    x0, y0, x1, y1, r = BG
    pts = " ".join(f"{x:.2f},{y:.2f}" for x, y in star_points(*STAR_C, STAR_R, STAR_IN))
    lines = "\n".join(
        f'    <line x1="{a}" y1="{b}" x2="{c}" y2="{d}" />' for a, b, c, d in LINES
    )
    rect = lambda s, fill, extra="": (
        f'  <rect x="{s[0]}" y="{s[1]}" width="{s[2]-s[0]}" height="{s[3]-s[1]}" '
        f'rx="{s[4]}" fill="{fill}"{extra} />'
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">
  <!-- AI File Manager app icon. Original artwork for this project; see THIRD_PARTY_NOTICES.md. -->
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="{GRAD[0]}" />
      <stop offset="1" stop-color="{GRAD[1]}" />
    </linearGradient>
  </defs>
  <rect x="{x0}" y="{y0}" width="{x1-x0}" height="{y1-y0}" rx="{r}" fill="url(#bg)" />
{rect(TAB, WHITE, ' fill-opacity="0.72"')}
{rect(BODY, WHITE)}
  <line x1="{DIVIDER[0]}" y1="{DIVIDER[1]}" x2="{DIVIDER[2]}" y2="{DIVIDER[3]}" stroke="{ACCENT}" stroke-width="8" stroke-linecap="round" />
  <g stroke="{ACCENT}" stroke-opacity="0.55" stroke-width="7" stroke-linecap="round">
{lines}
  </g>
  <polygon points="{pts}" fill="{STAR}" stroke="{WHITE}" stroke-width="5" stroke-linejoin="round" />
</svg>
"""


def hex_rgb(h, a=255):
    return tuple(int(h[i:i + 2], 16) for i in (1, 3, 5)) + (a,)


def render(size):
    k = 4 * size / 256  # supersampling
    S = lambda v: v * k
    big = int(256 * k)
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    # Gradient background, masked by the rounded square.
    a, b = hex_rgb(GRAD[0]), hex_rgb(GRAD[1])
    grad = Image.new("RGBA", (big, big))
    gp = grad.load()
    for y in range(big):
        for x in range(big):
            t = (x + y) / (2 * big)
            gp[x, y] = tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(4))
    mask = Image.new("L", (big, big), 0)
    x0, y0, x1, y1, r = BG
    ImageDraw.Draw(mask).rounded_rectangle([S(x0), S(y0), S(x1), S(y1)], S(r), fill=255)
    img.paste(grad, (0, 0), mask)
    layer = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    d.rounded_rectangle([S(v) for v in TAB[:4]], S(TAB[4]), fill=hex_rgb(WHITE, 184))
    img = Image.alpha_composite(img, layer)
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([S(v) for v in BODY[:4]], S(BODY[4]), fill=hex_rgb(WHITE))

    def line(seg, width, color):
        ax, ay, bx, by = [S(v) for v in seg]
        d.line([ax, ay, bx, by], fill=color, width=round(S(width)))
        for px, py in ((ax, ay), (bx, by)):
            rr = S(width) / 2
            d.ellipse([px - rr, py - rr, px + rr, py + rr], fill=color)

    line(DIVIDER, 8, hex_rgb(ACCENT))
    soft = tuple(round(255 + (c - 255) * 0.55) for c in hex_rgb(ACCENT)[:3]) + (255,)
    for seg in LINES:
        line(seg, 7, soft)
    outer = [(S(x), S(y)) for x, y in star_points(*STAR_C, STAR_R + 3.5, STAR_IN + 2.5)]
    d.polygon(outer, fill=hex_rgb(WHITE))
    d.polygon([(S(x), S(y)) for x, y in star_points(*STAR_C, STAR_R, STAR_IN)], fill=hex_rgb(STAR))
    return img.resize((size, size), Image.LANCZOS)


def main():
    raise SystemExit(
        "The v1.2.1 app icon is the committed SVG, PNG and ICO files. "
        "This script draws the previous icon and would overwrite them."
    )
    (HERE / "app-icon.svg").write_text(svg(), encoding="utf-8")
    for s in (16, 32, 48, 64, 128, 256, 512):
        render(s).save(HERE / f"app-icon-{s}.png", optimize=True)
    big = render(256)
    big.save(ASSETS / "app_icon.png", optimize=True)
    frames = [render(s) for s in (16, 24, 32, 48, 64, 128, 256)]
    frames[-1].save(ASSETS / "app_icon.ico", sizes=[f.size for f in frames], append_images=frames[:-1])


if __name__ == "__main__":
    main()
