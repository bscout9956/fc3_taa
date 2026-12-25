"""Grab a screen region to a PNG.

    cap_rect.py out.png                 # whole primary monitor
    cap_rect.py out.png l t r b         # explicit rectangle

Defaults to the primary monitor because a hardcoded rectangle silently captured
the wrong area when the desktop geometry changed. DPI awareness: this process
becomes PER_MONITOR_AWARE_V2 at startup so explicit rectangle coordinates are
interpreted in physical pixels.
"""
import ctypes
import sys

import mss
from mss.tools import to_png

user32 = ctypes.windll.user32


def _init_dpi_awareness() -> None:
    """Make this process DPI-aware so coordinates are physical pixels."""
    try:
        if user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):
            return
    except (AttributeError, OSError):
        pass
    try:
        user32.SetProcessDPIAware()
    except (AttributeError, OSError):
        pass


_init_dpi_awareness()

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