"""Click at a screen coordinate, wait, then capture the game window.

Screen coordinates, not client coordinates: the FC3 window sits at (0,0) with the
client area offset by (3,26), so window pixels and screen pixels coincide.

DPI awareness: this process becomes PER_MONITOR_AWARE_V2 at startup so that
GetWindowRect, ClientToScreen, SetCursorPos, and SendInput all operate in
physical pixels, matching mss captures.

Usage: ui_click.py <pid> <x> <y> [--out PATH] [--wait MS] [--ocr REGION]
"""

import ctypes
import ctypes.wintypes as wt
import json
import subprocess
import sys
import time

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

MOUSEEVENTF_LEFTDOWN = 0x0002
MOUSEEVENTF_LEFTUP = 0x0004
MOUSEEVENTF_MOVE = 0x0001
MOUSEEVENTF_ABSOLUTE = 0x8000
MOUSEEVENTF_VIRTUALDESK = 0x4000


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


def click(x: int, y: int) -> str:
    user32.SetCursorPos(x, y)
    got = wt.POINT()
    user32.GetCursorPos(ctypes.byref(got))
    # A no-op move first: some games ignore the first button event after a jump.
    user32.mouse_event(MOUSEEVENTF_MOVE, 0, 0, 0, 0)
    user32.mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0)
    time.sleep(0.05)
    user32.mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0)
    return f"cursor_at={got.x},{got.y}"


def click_post(hwnd: int, sx: int, sy: int, cx: int, cy: int) -> str:
    """Post WM_LBUTTONDOWN/UP straight to the window, bypassing the input queue.

    lParam packs client coordinates: LOWORD=x, HIWORD=y.
    """
    user32.SetCursorPos(sx, sy)
    lp = (cy << 16) | (cx & 0xFFFF)
    user32.PostMessageW(hwnd, 0x0200, 0, lp)  # WM_MOUSEMOVE
    time.sleep(0.05)
    user32.PostMessageW(hwnd, 0x0201, 0, lp)  # WM_LBUTTONDOWN
    time.sleep(0.05)
    user32.PostMessageW(hwnd, 0x0202, 0, lp)  # WM_LBUTTONUP
    return f"posted client={cx},{cy} screen={sx},{sy}"


def click_sendinput(x: int, y: int, vw: int, vh: int, settle_ms: int = 0) -> str:
    """SendInput with MOUSEEVENTF_ABSOLUTE normalised over the virtual desktop.

    settle_ms splits the move from the button events. Batching all three is what a
    synthetic click wants, but FC3's menu only hovered on a batched click and selected
    once the cursor had been left parked on the item beforehand.
    """

    class MOUSEINPUT(ctypes.Structure):
        _fields_ = [("dx", wt.LONG), ("dy", wt.LONG), ("mouseData", wt.DWORD),
                    ("dwFlags", wt.DWORD), ("time", wt.DWORD),
                    ("dwExtraInfo", ctypes.c_ulonglong)]

    class INPUT(ctypes.Structure):
        class _U(ctypes.Union):
            _fields_ = [("mi", MOUSEINPUT)]
        _fields_ = [("type", wt.DWORD), ("u", _U)]

    nx = int((x * 65535) / max(vw - 1, 1))
    ny = int((y * 65535) / max(vh - 1, 1))

    def mv(flags):
        return INPUT(0, INPUT._U(mi=MOUSEINPUT(nx, ny, 0, flags | MOUSEEVENTF_ABSOLUTE
                                              | MOUSEEVENTF_VIRTUALDESK, 0, 0)))

    if settle_ms > 0:
        sent_move = ctypes.windll.user32.SendInput(
            1, (INPUT * 1)(mv(MOUSEEVENTF_MOVE)), ctypes.sizeof(INPUT))
        time.sleep(settle_ms / 1000.0)
        sent = ctypes.windll.user32.SendInput(
            2, (INPUT * 2)(mv(MOUSEEVENTF_LEFTDOWN), mv(MOUSEEVENTF_LEFTUP)),
            ctypes.sizeof(INPUT))
        return (f"sendinput settle={settle_ms} sent_move={sent_move} sent={sent} "
                f"norm={nx},{ny}")

    arr = (INPUT * 3)(mv(MOUSEEVENTF_MOVE), mv(MOUSEEVENTF_LEFTDOWN),
                      mv(MOUSEEVENTF_LEFTUP))
    sent = ctypes.windll.user32.SendInput(3, arr, ctypes.sizeof(INPUT))
    return f"sendinput sent={sent} norm={nx},{ny}"


def press_key(vk: int, hold_ms: int = 120) -> str:
    user32.keybd_event(vk, 0, 0, 0)
    time.sleep(hold_ms / 1000.0)
    user32.keybd_event(vk, 0, 1, 0)
    return f"key={hex(vk)}"


# Virtual key -> hardware scancode, for the SendInput path. The game reads the raw
# input stream, which mouse_event/keybd_event injection does not reach.
SCANCODES = {
    0x25: 0x4B,  # left
    0x26: 0x48,  # up
    0x27: 0x4D,  # right
    0x28: 0x50,  # down
    0x0D: 0x1C,  # return
    0x1B: 0x01,  # escape
    0x20: 0x29,  # space
    0x09: 0x0F,  # tab
    # Movement. These were missing, so a W press fell through .get() to scancode 0
    # and the game never saw a usable key event.
    0x57: 0x11,  # W
    0x41: 0x1E,  # A
    0x53: 0x1F,  # S
    0x44: 0x20,  # D
    0x51: 0x10,  # Q
    0x45: 0x12,  # E
    0x79: 0x65,  # F10 — the proxy's dump gate, polled via GetAsyncKeyState
}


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


def press_key_scan(vk: int, hold_ms: int = 120, hold: bool = False) -> str:
    """SendInput a key by scancode.

    Without `hold` the key-down and key-up go out in a single batch and the sleep happens
    afterwards, so the key is electrically down for microseconds. That is enough for a
    menu that latches on a message, and it is why Enter works. It is not enough for a game
    that polls: at 120 FPS the frame budget is 8 ms and a microsecond press lands between
    two polls and is never seen. `hold` sends key-down, sleeps for real, then key-up, which
    is what movement needs.
    """
    scan = SCANCODES.get(vk, 0)
    KEYUP = 0x0002

    def ev(flags):
        return _INPUT(1, _INPUT._U(ki=_KEYBDINPUT(vk, scan, flags, 0, 0)))

    if hold:
        sent = user32.SendInput(1, (_INPUT * 1)(ev(0)), ctypes.sizeof(_INPUT))
        time.sleep(hold_ms / 1000.0)
        sent += user32.SendInput(1, (_INPUT * 1)(ev(KEYUP)), ctypes.sizeof(_INPUT))
        return f"key={hex(vk)} scan={hex(scan)} sent={sent} held={hold_ms}ms"

    arr = (_INPUT * 2)(ev(0), ev(KEYUP))
    sent = user32.SendInput(2, arr, ctypes.sizeof(_INPUT))
    time.sleep(hold_ms / 1000.0)
    return f"key={hex(vk)} scan={hex(scan)} sent={sent}"


def main() -> int:
    pid = int(sys.argv[1])
    x, y = int(sys.argv[2]), int(sys.argv[3])
    args = sys.argv[4:]

    out = "C:/vibedev/fc3_taa/evidence/ui_click.png"
    wait = 900
    ocr_region = None
    key = None
    mode = "mouse_event"
    settle = 0
    hold_ms = 0
    i = 0
    while i < len(args):
        if args[i] == "--settle":
            settle = int(args[i + 1]); i += 2
        elif args[i] == "--mode":
            mode = args[i + 1]; i += 2
        elif args[i] == "--out":
            out = args[i + 1]; i += 2
        elif args[i] == "--wait":
            wait = int(args[i + 1]); i += 2
        elif args[i] == "--ocr":
            ocr_region = args[i + 1]; i += 2
        elif args[i] == "--key":
            key = int(args[i + 1], 16); i += 2
        elif args[i] == "--hold":
            hold_ms = int(args[i + 1]); i += 2
        else:
            i += 1

    hwnd = get_hwnd(pid)
    if not hwnd:
        print(f"no visible window for pid {pid}")
        return 1
    user32.SetForegroundWindow(hwnd)
    time.sleep(0.15)

    c = wt.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(c))
    o = wt.POINT(0, 0)
    user32.ClientToScreen(hwnd, ctypes.byref(o))
    cx, cy = x - o.x, y - o.y

    if key is not None:
        note = (
            press_key_scan(key, hold_ms=max(hold_ms, 120), hold=hold_ms > 0)
            if mode == "sendinput"
            else press_key(key)
        )
    elif mode == "post":
        note = click_post(hwnd, x, y, cx, cy)
    elif mode == "sendinput":
        vw = user32.GetSystemMetrics(78)
        vh = user32.GetSystemMetrics(79)
        note = click_sendinput(x, y, vw, vh, settle)
    else:
        note = click(x, y)

    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    time.sleep(wait / 1000.0)

    with mss.mss() as sct:
        box = {"left": r.left, "top": r.top,
               "width": r.right - r.left, "height": r.bottom - r.top}
        img = sct.grab(box)
        from PIL import Image
        im = Image.frombytes("RGB", img.size, img.bgra, "raw", "BGRX")
        im.save(out)

    result = {"pid": pid, "hwnd": hwnd, "action": note,
              "foreground": user32.GetForegroundWindow() == hwnd,
              "window_rect": [r.left, r.top, r.right, r.bottom],
              "capture": out}

    if ocr_region:
        rx, ry, rw, rh = (int(v) for v in ocr_region.split(","))
        crop = im.crop((rx, ry, rx + rw, ry + rh))
        tmp = out.replace(".png", "_ocr.png")
        crop.save(tmp)
        p = subprocess.run(["tesseract", tmp, "stdout", "--psm", "6"],
                           capture_output=True, text=True)
        result["ocr"] = " | ".join(
            ln.strip() for ln in p.stdout.splitlines() if ln.strip())

    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())