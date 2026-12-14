"""SendInput click at screen coordinates, normalized to the VIRTUAL DESKTOP.

    si_click.py <pid> <x> <y> [out.png] [settle_ms]

Why this exists: get_in_game.click() normalizes its ABSOLUTE|VIRTUALDESK mouse
coordinates by the *window* size, which is only correct while the window covers
the whole desktop. On a 2560x1440 desktop with a 1286x749 window at (0,0) it
lands every click at roughly twice the intended offset. ui_click.py uses
mouse_event for the button, which FC3 ignores outright (only SendInput reaches
it). This module reuses get_in_game's focus/click/capture primitives but passes
the virtual-desktop extent as the normalization basis, so screen coordinates
mean screen coordinates.

The FC3 window sits at (0,0), so window pixels equal screen pixels here; if the
window ever moves, add its origin to x/y before passing them in.
"""

import ctypes
import sys
import time

sys.path.insert(0, r"C:\vibedev\fc3_taa\tools")
import get_in_game as g


def _make_dpi_aware() -> None:
    """The desktop runs at 125% scaling. An unaware process sees a logical
    (÷1.25) desktop, so GetSystemMetrics, SetCursorPos and SendInput all disagree
    with mss captures and GetWindowRect, which are physical. Becoming aware makes
    every coordinate in this process physical, matching the captures."""
    u = g.user32
    try:
        if u.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):  # PER_MONITOR_AWARE_V2
            return
    except AttributeError:
        pass
    u.SetProcessDPIAware()


def main() -> int:
    _make_dpi_aware()
    args = sys.argv[1:]
    if len(args) < 3:
        print(__doc__)
        return 1
    pid = int(args[0])
    x, y = int(args[1]), int(args[2])
    out = args[3] if len(args) > 3 else None
    settle = int(args[4]) if len(args) > 4 else 1200

    u = g.user32
    vx = u.GetSystemMetrics(76)   # SM_XVIRTUALSCREEN
    vy = u.GetSystemMetrics(77)   # SM_YVIRTUALSCREEN
    vw = u.GetSystemMetrics(78)   # SM_CXVIRTUALSCREEN
    vh = u.GetSystemMetrics(79)   # SM_CYVIRTUALSCREEN
    # click() normalizes x by (vw-1); shift by the desktop origin if not (0,0).
    g.focus(pid)
    if out and out.startswith("key:"):
        # out = "key:<scancode>[,<scancode>...]" — SendInput key presses instead
        # of a click. The menu and its dialogs take Enter/Escape when focused.
        for sc in out[4:].split(","):
            s = int(sc, 16)
            for flags in (0, 0x0002):  # key down, then up
                u.SendInput(1, (g._INPUT * 1)(g._INPUT(1, g._INPUT._U(
                    ki=g._KEYBDINPUT(0, s, flags, 0, 0)))), ctypes.sizeof(g._INPUT))
                time.sleep(0.06)
            time.sleep(0.4)
        time.sleep(settle / 1000.0)
        print(f"keys {out[4:]} sent")
        return 0
    g.click(x - vx, y - vy, vw, vh, settle_ms=400)
    time.sleep(settle / 1000.0)
    if out:
        g.Capturer(pid).write(out)
        print(f"clicked ({x},{y}) captured {out}")
    else:
        print(f"clicked ({x},{y})")
    return 0


if __name__ == "__main__":
    sys.exit(main())