"""Try several input paths against the FC3 main menu and report which ones change it.

Every attempt is measured against a no-input baseline captured the same way, so a
changing animated background does not get mistaken for a response.

DPI awareness: this process becomes PER_MONITOR_AWARE_V2 at startup so that
GetWindowRect, ClientToScreen, and GetSystemMetrics all return physical pixels.

Usage: menu_sweep.py <pid> [--modes post,sendinput,mouse_event] [--stop-on-change]
"""

import ctypes
import ctypes.wintypes as wt
import json
import sys
import time

import mss
import numpy as np

sys.path.insert(0, "C:/vibedev/fc3_taa/tools")
from ui_click import click, click_post, click_sendinput, get_hwnd  # noqa: E402

# Main-menu rows, read off evidence/probe_geom.png at full resolution.
POINTS = [
    ("STORY", 521, 227),
    ("OPTIONS", 531, 354),
    ("CO-OP", 537, 275),
    ("MULTIPLAYER", 492, 314),
    ("PLAY", 537, 395),
]


def grab(hwnd):
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    with mss.mss() as sct:
        img = sct.grab({"left": r.left, "top": r.top,
                        "width": r.right - r.left, "height": r.bottom - r.top})
    from PIL import Image
    return Image.frombytes("RGB", img.size, img.bgra, "raw", "BGRX")


user32 = ctypes.windll.user32


def _init_dpi_awareness() -> None:
    """Make this process DPI-aware so all coordinates are physical pixels."""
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

# Compare only the menu column, away from the animated background and the HUD.
# PIL crop takes (left, top, right, bottom).
REGION = (420, 200, 720, 460)


def diff(a, b) -> float:
    ra = np.asarray(a.crop(REGION), dtype=np.int16)
    rb = np.asarray(b.crop(REGION), dtype=np.int16)
    return float(np.abs(ra - rb).mean())


def main() -> int:
    pid = int(sys.argv[1])
    args = sys.argv[2:]
    modes = ["sendinput"]
    stop_on_change = False
    points = list(POINTS)
    i = 0
    while i < len(args):
        if args[i] == "--modes":
            modes = args[i + 1].split(","); i += 2
        elif args[i] == "--points":
            points = []
            for spec in args[i + 1].split(";"):
                name, px, py = spec.split(",")
                points.append((name, int(px), int(py)))
            i += 2
        elif args[i] == "--stop-on-change":
            stop_on_change = True; i += 1
        else:
            i += 1

    hwnd = get_hwnd(pid)
    if not hwnd:
        print(f"no visible window for pid {pid}")
        return 1
    user32.SetForegroundWindow(hwnd)
    time.sleep(0.2)

    vw = user32.GetSystemMetrics(78)
    vh = user32.GetSystemMetrics(79)
    o = wt.POINT(0, 0)
    user32.ClientToScreen(hwnd, ctypes.byref(o))

    # Baseline: same wait, no input. Anything below this is background animation.
    prev = grab(hwnd)
    time.sleep(1.2)
    base = diff(prev, grab(hwnd))
    print(f"baseline_noise={base:.3f}")

    results = []
    for mode in modes:
        for name, x, y in points:
            cx, cy = x - o.x, y - o.y
            if mode == "post":
                note = click_post(hwnd, x, y, cx, cy)
            elif mode == "sendinput":
                note = click_sendinput(x, y, vw, vh)
            else:
                note = click(x, y)
            time.sleep(1.1)
            cur = grab(hwnd)
            d = diff(prev, cur)
            changed = d > max(base * 4.0, base + 8.0)
            out = f"C:/vibedev/fc3_taa/evidence/sweep_{mode}_{name}.png"
            cur.save(out)
            results.append({"mode": mode, "target": name, "at": [x, y],
                            "client": [cx, cy], "diff": round(d, 3),
                            "changed": changed, "capture": out})
            print(f"{mode:11s} {name:11s} at {x},{y} client {cx},{cy} "
                  f"diff={d:.3f} changed={changed}")
            prev = cur
            if changed and stop_on_change:
                print(f"STOP: {mode}/{name} changed the screen")
                break
        if stop_on_change and any(r["changed"] for r in results):
            break

    print(json.dumps(results, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())