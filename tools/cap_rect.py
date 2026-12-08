"""Grab a screen region to a PNG.

    cap_rect.py out.png                 # whole primary monitor
    cap_rect.py out.png l t r b         # explicit rectangle

The rectangle used to be hardcoded at 0,0,1286,749, which silently captured the wrong
area once the desktop geometry changed — a monitor was switched off and the virtual
desktop became 1920x1080. Defaulting to the primary monitor keeps the capture correct
without having to re-derive pixels every time.
"""
import sys

import mss
from mss.tools import to_png

out = sys.argv[1]
if len(sys.argv) >= 6:
    l, t, r, b = (int(x) for x in sys.argv[2:6])
else:
    with mss.mss() as probe:
        m = probe.monitors[1]  # index 0 is the bounding box of all monitors
        l, t, r, b = m["left"], m["top"], m["left"] + m["width"], m["top"] + m["height"]

with mss.mss() as sct:
    img = sct.grab({"left": l, "top": t, "width": r - l, "height": b - t})
    open(out, "wb").write(to_png(img.rgb, (img.width, img.height)))
print(f"ok {r - l}x{b - t} -> {out}")