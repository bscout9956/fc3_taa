"""Drive FC3 from the main menu into the loaded world without a human at the keyboard.

Why it is shaped like this:

  * Only SendInput reaches the game. mouse_event and PostMessage are ignored
    outright, and keybd_event keys do nothing, so every input here is SendInput.
  * Keyboard navigation of the menu does not work either -- arrow keys do nothing,
    and the highlight that appears on screen is hover, not selection. So the path
    is mouse-only.
  * The exact x that hits the STORY row varies between runs (470, 438, 510 and 450
    have all worked), so it is found by sweeping a grid and stopping on the first
    screen change rather than by trusting one coordinate. Change detection is
    measured against a no-input baseline because the menu background animates.
  * Clicking CONTINUE directly does not select it. Hovering CONTINUE and then
    clicking the SELECT button is what works.
  * NEW GAME is the *bottom* item of the submenu. Never aim at the top of that list.

Screen coordinates: the window sits at (0,0) with the client offset by (3,26), and
captures are of the window rect, so screenshot pixels equal screen pixels.

DPI awareness: this process becomes PER_MONITOR_AWARE_V2 at startup so that
GetWindowRect, GetSystemMetrics, and SendInput all operate in physical pixels,
matching mss captures.

Usage: get_in_game.py <pid> [--evidence DIR] [--load-wait MS] [--story-y Y]
"""

import ctypes
import ctypes.wintypes as wt
import os
import sys
import time

import mss
import numpy as np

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

MOUSEEVENTF_LEFTDOWN = 0x0002
MOUSEEVENTF_LEFTUP = 0x0004
MOUSEEVENTF_MOVE = 0x0001
MOUSEEVENTF_ABSOLUTE = 0x8000
MOUSEEVENTF_VIRTUALDESK = 0x4000

# Verified menu geometry, in window-rect pixels. The menu column sits left of the
# news carousel; STORY and CONTINUE share a row, CONTINUE being slightly narrower.
STORY_PT = (565, 237)
STORY_X_RANGE = (470, 620)
STORY_X_STEP = 25
STORY_ROW_Y = 237
CONTINUE_PT = (525, 237)
SELECT_PT = (1039, 683)
# The news carousel animates on its own and out-diffed a real menu change, so change
# detection is confined to the menu column: left of the carousel, right of the HUD.
MENU_BOX = (320, 190, 660, 480)

F10_SCAN = 0x44  # hardware scancode for VK_F10; the proxy polls GetAsyncKeyState


class _MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", wt.LONG), ("dy", wt.LONG), ("mouseData", wt.DWORD),
                ("dwFlags", wt.DWORD), ("time", wt.DWORD),
                ("dwExtraInfo", ctypes.c_ulonglong)]


class _KEYBDINPUT(ctypes.Structure):
    _fields_ = [("wVk", wt.WORD), ("wScan", wt.WORD), ("dwFlags", wt.DWORD),
                ("time", wt.DWORD), ("dwExtraInfo", ctypes.c_ulonglong)]


class _INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("ki", _KEYBDINPUT), ("mi", _MOUSEINPUT)]
    _fields_ = [("type", wt.DWORD), ("u", _U)]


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


def focus(pid: int) -> None:
    h = get_hwnd(pid)
    if h:
        user32.SetForegroundWindow(h)
        time.sleep(0.2)


class Capturer:
    """Grabs the game window rect, so screenshot pixels are screen pixels."""

    def __init__(self, pid: int):
        self.hwnd = get_hwnd(pid)
        r = wt.RECT()
        user32.GetWindowRect(self.hwnd, ctypes.byref(r))
        self.box = {"left": r.left, "top": r.top,
                    "width": r.right - r.left, "height": r.bottom - r.top}
        self.vw, self.vh = self.box["width"], self.box["height"]

    def arr(self) -> np.ndarray:
        with mss.mss() as sct:
            raw = np.array(sct.grab(self.box))
        return raw[:, :, :3]

    def write(self, path: str) -> np.ndarray:
        a = self.arr()
        mss.tools.to_png(a[:, :, :3], (a.shape[1], a.shape[0]), output=path)
        return a


def shot(pid: int, path: str) -> None:
    """Capture via the existing PowerShell helper so captures match earlier evidence."""
    import subprocess
    cmd = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
           "-File", r"C:\vibedev\fc3_taa\tools\capture.ps1",
           "-OutFile", path.replace("\\", "/"), "-ProcId", str(pid)]
    subprocess.run(cmd, capture_output=True)


def diff(a: np.ndarray, b: np.ndarray, box=None) -> float:
    if box is not None:
        x0, y0, x1, y1 = box
        a = a[y0:y1, x0:x1]
        b = b[y0:y1, x0:x1]
    d = np.abs(a.astype(np.int16) - b.astype(np.int16))
    return float(d.mean())


def grab(pid: int) -> np.ndarray:
    h = get_hwnd(pid)
    r = wt.RECT()
    user32.GetWindowRect(h, ctypes.byref(r))
    box = {"left": r.left, "top": r.top,
           "width": r.right - r.left, "height": r.bottom - r.top}
    with mss.mss() as sct:
        return np.array(sct.grab(box))[:, :, :3]


def click(x: int, y: int, vw: int, vh: int, settle_ms: int = 250) -> None:
    """SendInput click. The move must be separated from the button events.

    A batched move+down+up only ever hovered on FC3's menu: three clicks on STORY
    produced no submenu, and the same click with the cursor parked first selected it
    immediately. The game samples the cursor position on its own frame, so a move and
    a button-down in the same injected batch are read as one event at the old position.
    """
    nx = int((x * 65535) / max(vw - 1, 1))
    ny = int((y * 65535) / max(vh - 1, 1))

    def mv(flags):
        return _INPUT(0, _INPUT._U(mi=_MOUSEINPUT(
            nx, ny, 0, flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, 0, 0)))

    if settle_ms > 0:
        user32.SendInput(1, (_INPUT * 1)(mv(MOUSEEVENTF_MOVE)), ctypes.sizeof(_INPUT))
        time.sleep(settle_ms / 1000.0)
        user32.SendInput(2, (_INPUT * 2)(mv(MOUSEEVENTF_LEFTDOWN), mv(MOUSEEVENTF_LEFTUP)),
                         ctypes.sizeof(_INPUT))
        return

    arr = (_INPUT * 3)(mv(MOUSEEVENTF_MOVE), mv(MOUSEEVENTF_LEFTDOWN), mv(MOUSEEVENTF_LEFTUP))
    user32.SendInput(3, arr, ctypes.sizeof(_INPUT))


def hover(x: int, y: int, vw: int, vh: int) -> None:
    nx = int((x * 65535) / max(vw - 1, 1))
    ny = int((y * 65535) / max(vh - 1, 1))
    mi = _MOUSEINPUT(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE
                     | MOUSEEVENTF_VIRTUALDESK, 0, 0)
    arr = (_INPUT * 1)(_INPUT(0, _INPUT._U(mi=mi)))
    user32.SendInput(1, arr, ctypes.sizeof(_INPUT))


def press_f10(hold_ms: int = 700) -> str:
    """Down+up must be separate: the proxy polls at 20 ms and would miss a batched pair."""
    KEYUP = 0x0002

    def ev(flags):
        return _INPUT(1, _INPUT._U(ki=_KEYBDINPUT(0x79, F10_SCAN, flags, 0, 0)))

    user32.SendInput(1, (_INPUT * 1)(ev(0)), ctypes.sizeof(_INPUT))
    time.sleep(hold_ms / 1000.0)
    user32.SendInput(1, (_INPUT * 1)(ev(KEYUP)), ctypes.sizeof(_INPUT))
    return f"F10 held {hold_ms}ms"


def main() -> int:
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return 1
    pid = int(args[0])
    ev_dir = r"C:\vibedev\fc3_taa\evidence"
    load_wait = 60
    story_y = STORY_ROW_Y
    i = 1
    while i < len(args):
        if args[i] == "--evidence":
            ev_dir = args[i + 1]; i += 2
        elif args[i] == "--load-wait":
            load_wait = int(args[i + 1]); i += 2
        elif args[i] == "--story-y":
            story_y = int(args[i + 1]); i += 2
        else:
            i += 1

    os.makedirs(ev_dir, exist_ok=True)
    focus(pid)
    cap = Capturer(pid)
    vw, vh = cap.vw, cap.vh
    print(f"window {vw}x{vh}")

    base = grab(pid)
    time.sleep(0.4)
    noise = diff(base, grab(pid), MENU_BOX)
    thresh = max(noise * 4, noise + 8)
    print(f"menu-column baseline noise={noise:.2f} threshold={thresh:.2f}")

    # 1. Try the known STORY point first, then sweep, since the row's exact hit box
    # has shifted between runs.
    hit = None
    for x in [STORY_PT[0]] + list(range(STORY_X_RANGE[0], STORY_X_RANGE[1] + 1, STORY_X_STEP)):
        click(x, story_y, vw, vh)
        time.sleep(0.9)
        d = diff(base, grab(pid), MENU_BOX)
        print(f"  story x={x} y={story_y} diff={d:.2f}")
        if d > thresh:
            hit = (x, story_y)
            break
    if hit is None:
        print("FAIL: no menu-column change on the STORY sweep")
        return 2
    print(f"STORY row hit at {hit}")
    shot(pid, os.path.join(ev_dir, "nav_01_story.png"))

    # 2. CONTINUE is the top item of the submenu. A direct click selects it now that
    # the cursor is parked first; SELECT is the fallback if the row is missed.
    before = grab(pid)
    click(*CONTINUE_PT, vw, vh)
    time.sleep(1.2)
    after = grab(pid)
    if diff(before, after, MENU_BOX) <= thresh:
        print("CONTINUE did not take; falling back to hover + SELECT")
        hover(*CONTINUE_PT, vw, vh)
        time.sleep(0.6)
        click(*SELECT_PT, vw, vh)
        time.sleep(1.2)
    shot(pid, os.path.join(ev_dir, "nav_02_continue.png"))
    print(f"waiting {load_wait}s for the world")

    time.sleep(load_wait)
    shot(pid, os.path.join(ev_dir, "nav_04_world.png"))
    print("done; inspect nav_04_world.png before trusting the state")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())