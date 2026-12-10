"""Per-box difference and best-shift analysis for the run-20 parallax captures.

Boxes are in capture coordinates (1286x749 desktop grab, game fills it):
  ridge  the distant mountain silhouette on the right horizon
  sky    cloud mass above it (skybox-like: does not translate)
  fore   the pavilion (near geometry: translates strongly, sanity check)

For each pair of captures it reports, per box:
  mad0    mean |A-B| at zero shift
  madbest mean |A-B| after the best integer shift in a +-24/+-40 window
  shift   (dx,dy) of the best match
Interpretation (translation pair, e.g. A2 vs D2):
  backdrop at infinity  -> ridge madbest ~= sky madbest ~= 0, shift ~ (0,0)
  finite mesh           -> ridge madbest < mad0 and shift nonzero, > sky motion
"""

import sys

import numpy as np
from PIL import Image

BOXES = {
    "ridge": (340, 240, 465, 310),
    "sky": (600, 40, 1000, 180),
    "fore": (20, 120, 260, 340),
    "gun": (830, 300, 990, 370),
}


def gray(path):
    im = Image.open(path).convert("L")
    return np.asarray(im, dtype=np.float64)


def box(im, name):
    l, t, r, b = BOXES[name]
    return im[t:b, l:r]


def best_shift(a, b, sx=40, sy=24):
    best = None
    for dy in range(-sy, sy + 1):
        for dx in range(-sx, sx + 1):
            # overlap region after shifting a by (dx,dy)
            h, w = a.shape
            y0, y1 = max(0, dy), min(h, h + dy)
            x0, x1 = max(0, dx), min(w, w + dx)
            ay = a[y0:y1, x0:x1]
            by = b[y0 - dy:y1 - dy, x0 - dx:x1 - dx]
            mad = float(np.mean(np.abs(ay - by)))
            if best is None or mad < best[0]:
                best = (mad, dx, dy)
    return best


def main():
    base = "evidence/goal_native/run21_"
    imgs = {n: gray(base + n + ".png") for n in sys.argv[1:]}
    pairs = [("Q0", "Q1"), ("Q1", "Q2"), ("Q0", "Q3")]
    for x, y in pairs:
        if x not in imgs or y not in imgs:
            continue
        print(f"== {x} vs {y}")
        for name in BOXES:
            a, b = box(imgs[x], name), box(imgs[y], name)
            mad0 = float(np.mean(np.abs(a - b)))
            madb, dx, dy = best_shift(a, b)
            print(f"  {name:5s} mad0={mad0:7.3f} madbest={madb:7.3f} shift=({dx:+d},{dy:+d})")


if __name__ == "__main__":
    main()