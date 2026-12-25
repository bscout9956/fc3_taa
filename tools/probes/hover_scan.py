"""Find the FC3 main menu's live hitboxes by hovering, not clicking.

Moves the cursor down a column and records how bright the menu text gets at each
step: an item under the cursor turns white, so brightness peaks mark the rows and
their vertical extent. Nothing is clicked, so this cannot start a game.

DPI awareness: this process becomes PER_MONITOR_AWARE_V2 at startup so that
GetWindowRect, GetSystemMetrics, and SendInput all operate in physical pixels.

Usage: hover_scan.py <pid> [--x 531] [--y0 200] [--y1 470] [--step 6]
"""

import ctypes
import ctypes.wintypes as wt
import sys
import time

import mss
import numpy as np

sys.path.insert(0, "C:/vibedev/fc3_taa/tools")
from ui_click import get_hwnd  # noqa: E402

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


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", wt.LONG), ("dy", wt.LONG), ("mouseData", wt.DWORD),
                ("dwFlags", wt.DWORD), ("time", wt.DWORD),
                ("dwExtraInfo", ctypes.c_ulonglong)]


class INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("mi", MOUSEINPUT)]
    _fields_ = [("type", wt.DWORD), ("u", _U)]


def move(x: int, y: int, vw: int, vh: int) -> None:
    nx = int((x * 65535) / max(vw - 1, 1))
    ny = int((y * 65535) / max(vh - 1, 1))
    mi = MOUSEINPUT(nx, ny, 0, 0x0001 | 0x8000 | 0x4000, 0, 0)  # MOVE|ABSOLUTE|VIRTUALDESK
    arr = (INPUT * 1)(INPUT(0, INPUT._U(mi=mi)))
    user32.SendInput(1, arr, ctypes.sizeof(INPUT))


def main() -> int:
    pid = int(sys.argv[1])
    args = sys.argv[2:]
    x, y0, y1, step = 531, 200, 470, 6
    i = 0
    while i < len(args):
        if args[i] == "--x":
            x = int(args[i + 1]); i += 2
        elif args[i] == "--y0":
            y0 = int(args[i + 1]); i += 2
        elif args[i] == "--y1":
            y1 = int(args[i + 1]); i += 2
        elif args[i] == "--step":
            step = int(args[i + 1]); i += 2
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

    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))

    from PIL import Image

    def grab():
        with mss.mss() as sct:
            img = sct.grab({"left": r.left, "top": r.top,
                            "width": r.right - r.left, "height": r.bottom - r.top})
        return Image.frombytes("RGB", img.size, img.bgra, "raw", "BGRX")

    # Brightness of the menu text band only; the animated background is darker.
    band = (450, 0, 640, 0)
    rows = []
    for y in range(y0, y1 + 1, step):
        move(x, y, vw, vh)
        time.sleep(0.28)
        im = grab()
        crop = np.asarray(im.crop((band[0], y - 12, band[2], y + 12)), dtype=np.float32)
        rows.append((y, float(crop.mean())))

    peak = max(v for _, v in rows)
    print(f"x={x} peak_brightness={peak:.1f}")
    for y, v in rows:
        bar = "#" * int(max(0, (v - peak * 0.75)) * 4)
        flag = "  <== hover" if v > peak * 0.93 else ""
        print(f"y={y:4d} bright={v:7.2f} {bar}{flag}")

    hits = [y for y, v in rows if v > peak * 0.90]
    if hits:
        # Group contiguous hits into rows.
        groups, cur = [], [hits[0]]
        for a, b in zip(hits, hits[1:]):
            if b - a <= step * 2:
                cur.append(b)
            else:
                groups.append(cur); cur = [b]
        groups.append(cur)
        print("\nrow centres (click targets):")
        for g in groups:
            print(f"  y={sum(g)//len(g)}  span={g[0]}..{g[-1]}  n={len(g)}")


if __name__ == "__main__":
    raise SystemExit(main())