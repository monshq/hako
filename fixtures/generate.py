#!/usr/bin/env python3
"""Regenerates the made-up library in this folder: configs and abstract covers (needs Pillow)."""
import colorsys
import random
import re
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

HERE = Path(__file__).parent
CONFIGS = HERE / "config/wingame"
ART = HERE / "cache/wingame/art"

# name, categories, has art
GAMES = [
    ("Ashen Orchard", [], True), ("Broken Compass", [], True),
    ("Captain's Lantern", ["Puzzle"], True), ("Cinder & Salt", [], True),
    ("Copperline", [], True), ("Deep Field Courier", [], True),
    ("Dustwake", [], True), ("Echoes of the Ninth Tide: Definitive Edition", [], True),
    ("Fathom Street", [], False), ("Glasshouse Protocol", ["Puzzle"], True),
    ("Harbor Lights", [], True), ("Hollow Meridian", [], True),
    ("Iron Harbor 2", [], True), ("Juniper Run", [], True),
    ("Kitefall", [], True), ("Lumen Drift", ["Puzzle"], True),
    ("Moss & Mortar", [], False), ("Night Ferry", [], True),
    ("Orbit Janitor", [], True), ("Paper Dynasty", [], True),
    ("Quiet Machines", ["Puzzle"], True), ("Rookwood", [], True),
    ("Static Bloom", ["Puzzle"], True), ("Tin Cathedral", [], True),
    ("Umbra Valley", [], True), ("Velvet Circuit", [], True),
    ("Wintermark", [], True), ("星の渡し舟", [], False),
    ("Harbor After Dark", ["Horror"], True), ("Secret Example", ["Horror", "Puzzle"], False),
]


def slug(name):
    return re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-") or "hoshi-no-watashibune"


def cover(path, seed):
    rnd = random.Random(seed)
    w, h = 264, 352
    hue = rnd.random()
    rgb = lambda dh, s, v: tuple(int(c * 255) for c in colorsys.hsv_to_rgb((hue + dh) % 1, s, v))
    img = Image.new("RGB", (w, h), rgb(0, 0.6, 0.22))
    draw = ImageDraw.Draw(img)
    r = rnd.randint(45, 85)
    x, y = rnd.randint(60, w - 60), rnd.randint(70, 160)
    draw.ellipse((x - r, y - r, x + r, y + r), fill=rgb(0.1, 0.35, 0.95))
    img = img.filter(ImageFilter.GaussianBlur(1.5))
    draw = ImageDraw.Draw(img)
    for layer in range(4):
        base = 190 + layer * 40
        points = [(0, h)] + [(i * w // 6, base + rnd.randint(-38, 38)) for i in range(7)] + [(w, h)]
        draw.polygon(points, fill=rgb(0.03 * layer, 0.65, 0.5 - layer * 0.1))
    path.parent.mkdir(parents=True, exist_ok=True)
    img.save(path, quality=82)


CONFIGS.mkdir(parents=True, exist_ok=True)
for name, categories, art in GAMES:
    s = slug(name)
    cats = " ".join(f'"{c}"' for c in categories)
    (CONFIGS / f"{s}.conf").write_text(
        f'NAME="{name}"\nEXE="/games/{name}/Game.exe"\nAPPID=""\nPROTON=""\nGPU="nvidia"\nARGS=()\nCATEGORIES=({cats})\n')
    if art:
        cover(ART / s / "cover.jpg", s)
