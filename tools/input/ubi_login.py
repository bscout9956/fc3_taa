"""Fill the Ubisoft Connect 're-enter password' prompt from Credential Manager.

Reads the generic credential named `ubiconnect`, locates the visible Ubisoft
Connect dialog window, clicks its password field and types the secret with
KEYEVENTF_UNICODE (a plain desktop window, so unicode injection is reliable -
unlike the game's raw-input path). Flags: default fills only; `--paste` fills
via clipboard Ctrl+V; `--submit` also clicks Log In. Full procedure and the
traps it encodes (DPI c_void_p(-4), the 40-byte SendInput INPUT struct) are in
docs/UBI_LOGIN.md.

Coordinates are computed as fractions of the dialog window rect, so the script
survives the window moving. DPI awareness is PER_MONITOR_AWARE_V2 so all
screen coordinates are physical pixels (a bare `-4` int does NOT apply - it
must be ctypes.c_void_p(-4), otherwise GetWindowRect/SetCursorPos land in a
virtualized 2048x1152 space and clicks miss).

Never prints the password.
"""
import ctypes
import ctypes.wintypes as wt
import sys
import time

u = ctypes.windll.user32
a = ctypes.windll.advapi32

TARGET = "ubiconnect"

# Field positions as fractions of the dialog window rect (from the 893x568 crop
# evidence/console/21_dialog_crop.png).
PW_FRAC = (0.498, 0.558)    # password input box centre
LOGIN_FRAC = (0.877, 0.894)  # Log In button centre


def read_cred() -> str:
    ptr = ctypes.c_void_p()
    # CRED_TYPE_GENERIC = 1
    if not a.CredReadW(TARGET, 1, 0, ctypes.byref(ptr)):
        raise SystemExit("FAIL: no ubiconnect credential in Credential Manager")
    p = ptr.value
    size = ctypes.c_uint32.from_address(p + 32).value
    blob = ctypes.c_void_p.from_address(p + 40).value
    raw = ctypes.string_at(blob, size)
    a.CredFree(ptr)
    for enc in ("utf-16-le", "utf-8", "latin-1"):
        try:
            return raw.decode(enc)
        except UnicodeDecodeError:
            continue
    raise SystemExit("FAIL: credential blob not decodable")


def find_dialog_hwnd():
    """The visible Ubisoft Connect dialog (the modal prompt)."""
    found = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, wt.HWND, wt.LPARAM)
    def cb(hwnd, lp):
        if not u.IsWindowVisible(hwnd):
            return True
        t = ctypes.create_unicode_buffer(256)
        u.GetWindowTextW(hwnd, t, 256)
        if "UBISOFT CONNECT" in t.value.upper():
            r = wt.RECT()
            u.GetWindowRect(hwnd, ctypes.byref(r))
            w, h = r.right - r.left, r.bottom - r.top
            if w > 400 and h > 300:  # the dialog, not a tiny helper window
                found.append((hwnd, t.value, r.left, r.top, r.right, r.bottom))
        return True

    u.EnumWindows(cb, 0)
    return found


def force_foreground(hwnd):
    """SetForegroundWindow is denied from a background process; borrow the
    current foreground thread's input queue so the call succeeds."""
    k = ctypes.windll.kernel32
    fg = u.GetForegroundWindow()
    fg_tid = u.GetWindowThreadProcessId(fg, None)
    my_tid = k.GetCurrentThreadId()
    u.AttachThreadInput(my_tid, fg_tid, True)
    u.BringWindowToTop(hwnd)
    u.SetForegroundWindow(hwnd)
    u.AttachThreadInput(my_tid, fg_tid, False)
    return u.GetForegroundWindow() == hwnd


def click(x, y):
    u.SetCursorPos(int(x), int(y))
    time.sleep(0.05)
    u.mouse_event(0x0002, 0, 0, 0, 0)  # LEFTDOWN
    time.sleep(0.05)
    u.mouse_event(0x0004, 0, 0, 0, 0)  # LEFTUP


class KEYBDINPUT(ctypes.Structure):
    _fields_ = [("wVk", wt.USHORT), ("wScan", wt.USHORT), ("dwFlags", wt.DWORD),
                ("time", wt.DWORD), ("dwExtraInfo", ctypes.POINTER(ctypes.c_ulong))]


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", ctypes.c_long), ("dy", ctypes.c_long),
                ("mouseData", wt.DWORD), ("dwFlags", wt.DWORD),
                ("time", wt.DWORD), ("dwExtraInfo", ctypes.POINTER(ctypes.c_ulong))]


class INPUT(ctypes.Structure):
    # The union MUST contain the largest member (MOUSEINPUT, 32 bytes) so the
    # whole struct is 40 bytes; SendInput rejects any other cbSize and silently
    # returns 0. A KEYBDINPUT-only union is 32 bytes and drops every event.
    class _I(ctypes.Union):
        _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT)]

    _fields_ = [("type", wt.DWORD), ("_ii", _I)]


def _key(vk, scan, flags):
    k = INPUT()
    k.type = 1  # INPUT_KEYBOARD
    k._ii.ki.wVk = vk
    k._ii.ki.wScan = scan
    k._ii.ki.dwFlags = flags
    n = u.SendInput(1, (INPUT * 1)(k), ctypes.sizeof(INPUT))
    if n != 1:
        raise RuntimeError(f"SendInput rejected event (returned {n}); "
                           f"INPUT sizeof={ctypes.sizeof(INPUT)} (must be 40)")


def type_text(s):
    for ch in s:
        code = ord(ch)
        _key(0, code, 0x0004)                    # KEYEVENTF_UNICODE
        _key(0, code, 0x0004 | 0x0002)           # + KEYEVENTF_KEYUP
        time.sleep(0.03)


def set_clipboard(s):
    """Put `s` on the clipboard as CF_UNICODETEXT (never logged)."""
    k = ctypes.windll.kernel32
    k.GlobalAlloc.restype = ctypes.c_void_p
    k.GlobalAlloc.argtypes = [ctypes.c_uint, ctypes.c_size_t]
    k.GlobalLock.restype = ctypes.c_void_p
    k.GlobalLock.argtypes = [ctypes.c_void_p]
    k.GlobalUnlock.argtypes = [ctypes.c_void_p]
    u.SetClipboardData.restype = ctypes.c_void_p
    u.SetClipboardData.argtypes = [ctypes.c_uint, ctypes.c_void_p]
    if not u.OpenClipboard(0):
        raise SystemExit("FAIL: OpenClipboard")
    try:
        u.EmptyClipboard()
        data = s.encode("utf-16-le") + b"\x00\x00"
        h = k.GlobalAlloc(0x0042, len(data))     # GMEM_MOVEABLE
        p = k.GlobalLock(h)
        if not p:
            raise SystemExit("FAIL: GlobalLock returned NULL")
        ctypes.memmove(p, data, len(data))
        k.GlobalUnlock(h)
        u.SetClipboardData(13, h)                # CF_UNICODETEXT
    finally:
        u.CloseClipboard()


def paste_ctrl_v():
    _key(0x11, 0xA2, 0)                          # VK_CONTROL down (LControl scan)
    _key(0x56, 0x2E, 0)                          # 'V' down
    _key(0x56, 0x2E, 0x0002)                     # 'V' up
    _key(0x11, 0xA2, 0x0002)                     # VK_CONTROL up


def main():
    submit = "--submit" in sys.argv
    paste = "--paste" in sys.argv
    if not u.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):
        u.SetProcessDPIAware()

    pw = read_cred()
    print(f"cred ok, len={len(pw)}")

    wins = find_dialog_hwnd()
    if not wins:
        raise SystemExit("FAIL: no visible Ubisoft Connect dialog window")
    hwnd, title, l, t, r, b = wins[0]
    w, h = r - l, b - t
    print(f"dialog hwnd={hwnd} rect=({l},{t},{r},{b}) size={w}x{h}")

    pw_x = l + PW_FRAC[0] * w
    pw_y = t + PW_FRAC[1] * h
    print(f"clicking password field at ({pw_x:.0f},{pw_y:.0f})")
    fg_ok = force_foreground(hwnd)
    print(f"foreground forced: {fg_ok}")
    time.sleep(0.3)
    click(pw_x, pw_y)
    time.sleep(0.6)
    if paste:
        set_clipboard(pw)
        paste_ctrl_v()
        print("pasted via Ctrl+V")
    else:
        type_text(pw)
        print("typed into password field")

    if submit:
        time.sleep(0.4)
        lg_x = l + LOGIN_FRAC[0] * w
        lg_y = t + LOGIN_FRAC[1] * h
        print(f"clicking Log In at ({lg_x:.0f},{lg_y:.0f})")
        click(lg_x, lg_y)


if __name__ == "__main__":
    main()