"""Drive the FC3 camera so its matrix actually changes.

A static camera produces a constant view matrix, which is indistinguishable from
static object data. Sending relative mouse motion (no MOUSEEVENTF_ABSOLUTE) turns
the camera, and held movement keys walk the player, so a burst taken afterwards
catches a cbuffer whose contents differ frame to frame.

Usage: look_around.py <pid> [--turn 30] [--steps 12] [--dx 40] [--dy 0]
                      [--keys w] [--key-hold 400]
"""

import ctypes
import ctypes.wintypes as wt
import sys
import time

user32 = ctypes.windll.user32

SCANCODES = {
    "w": 0x11, "a": 0x1E, "s": 0x1F, "d": 0x20,
    "shift": 0x2A, "ctrl": 0x1D, "space": 0x39,  # space is 0x39; 0x29 is the ` key
}


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", wt.LONG), ("dy", wt.LONG), ("mouseData", wt.DWORD),
                ("dwFlags", wt.DWORD), ("time", wt.DWORD),
                ("dwExtraInfo", ctypes.c_ulonglong)]


class KEYBDINPUT(ctypes.Structure):
    _fields_ = [("wVk", wt.WORD), ("wScan", wt.WORD), ("dwFlags", wt.DWORD),
                ("time", wt.DWORD), ("dwExtraInfo", ctypes.c_ulonglong)]


class INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("mi", MOUSEINPUT), ("ki", KEYBDINPUT)]
    _fields_ = [("type", wt.DWORD), ("u", _U)]


def mouse_move(dx: int, dy: int) -> None:
    """Relative move. Absolute coordinates would be ignored by a captured mouse."""
    mi = MOUSEINPUT(dx, dy, 0, 0x0001, 0, 0)  # MOUSEEVENTF_MOVE
    arr = (INPUT * 1)(INPUT(0, INPUT._U(mi=mi)))
    user32.SendInput(1, arr, ctypes.sizeof(INPUT))


def hold_key(name: str, ms: int) -> None:
    scan = SCANCODES[name.lower()]
    KEYUP = 0x0002

    def ev(flags):
        return INPUT(1, INPUT._U(ki=KEYBDINPUT(0, scan, flags, 0, 0)))

    arr = (INPUT * 2)(ev(0), ev(KEYUP))
    user32.SendInput(2, arr, ctypes.sizeof(INPUT))
    time.sleep(ms / 1000.0)


def main() -> int:
    args = sys.argv[1:]
    pid = int(args[0]) if args else 0
    turn, steps, dx, dy = 30, 12, 40, 0
    keys = ""
    key_hold = 400
    i = 1 if args else 0
    while i < len(args):
        a = args[i]
        if a == "--turn":
            turn = int(args[i + 1]); i += 2
        elif a == "--steps":
            steps = int(args[i + 1]); i += 2
        elif a == "--dx":
            dx = int(args[i + 1]); i += 2
        elif a == "--dy":
            dy = int(args[i + 1]); i += 2
        elif a == "--keys":
            keys = args[i + 1]; i += 2
        elif a == "--key-hold":
            key_hold = int(args[i + 1]); i += 2
        else:
            i += 1

    if pid:
        found = []

        @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
        def cb(hwnd, _):
            p = wt.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
            if p.value == pid and user32.IsWindowVisible(hwnd):
                found.append(hwnd)
            return True

        user32.EnumWindows(cb, 0)
        if found:
            user32.SetForegroundWindow(found[0])
            time.sleep(0.2)

    for k in keys:
        hold_key(k, key_hold)

    for _ in range(steps):
        mouse_move(dx, dy)
        time.sleep(0.045)
        turn -= 1
        if turn <= 0:
            # Reverse so the camera sweeps back rather than spinning away.
            turn = 30
            dx = -dx if dx else 40

    print(f"moved mouse {steps} steps dx={dx} dy={dy}, keys={keys or 'none'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())