"""Measure the FC3 window geometry and grab a full-resolution capture.

Prints everything needed to convert client coordinates to screen coordinates,
because earlier click attempts mixed the two spaces.

DPI awareness: this process becomes PER_MONITOR_AWARE_V2 at startup so that
GetWindowRect, ClientToScreen, and GetSystemMetrics all return physical pixels.
"""

import ctypes
import ctypes.wintypes as wt
import json
import sys

import mss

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


def get_hwnd(pid: int) -> int:
    found = []

    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def cb(hwnd, _):
        p = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid and user32.IsWindowVisible(hwnd):
            found.append(hwnd)
        return True

    user32.EnumWindows(cb, 0)
    return found[0] if found else 0


def main() -> int:
    pid = int(sys.argv[1])
    out = sys.argv[2] if len(sys.argv) > 2 else "C:/vibedev/fc3_taa/evidence/probe_geom.png"

    hwnd = get_hwnd(pid)
    if not hwnd:
        print(f"no visible window for pid {pid}")
        return 1

    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    c = wt.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(c))
    origin = wt.POINT(0, 0)
    user32.ClientToScreen(hwnd, ctypes.byref(origin))
    fg = user32.GetForegroundWindow()
    style = user32.GetWindowLongW(hwnd, -16)  # GWL_STYLE
    exstyle = user32.GetWindowLongW(hwnd, -20)  # GWL_EXSTYLE

    info = {
        "pid": pid,
        "hwnd": hwnd,
        "is_foreground": fg == hwnd,
        "window_rect": [r.left, r.top, r.right, r.bottom],
        "window_size": [r.right - r.left, r.bottom - r.top],
        "client_size": [c.right, c.bottom],
        "client_origin_screen": [origin.x, origin.y],
        "style": hex(style),
        "exstyle": hex(exstyle),
    }

    # Virtual screen geometry, to sanity-check SendInput normalisation.
    vs = {
        "virt_left": user32.GetSystemMetrics(76),
        "virt_top": user32.GetSystemMetrics(77),
        "virt_w": user32.GetSystemMetrics(78),
        "virt_h": user32.GetSystemMetrics(79),
        "primary_w": user32.GetSystemMetrics(0),
        "primary_h": user32.GetSystemMetrics(1),
    }
    info["virtual_screen"] = vs

    with mss.mss() as sct:
        box = {"left": r.left, "top": r.top,
               "width": r.right - r.left, "height": r.bottom - r.top}
        img = sct.grab(box)
        from PIL import Image
        im = Image.frombytes("RGB", img.size, img.bgra, "raw", "BGRX")
        im.save(out)
        info["capture"] = {"path": out, "size": list(im.size), "box": box}

    print(json.dumps(info, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())