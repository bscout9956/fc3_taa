"""fc3_ctl.py — one harness to drive FC3: state detection + keyboard navigation.

Replaces the scattered input scripts inventoried in INPUT_INVENTORY.md.

Design
  * Input is standard OS injection only (SendInput), focus-guaranteed before every
    send. Verified facts it encodes (INPUT_INVENTORY.md):
      - SendInput keyboard reaches the game (DirectInput ring is fed by the raw-input
        path); keybd_event and PostMessage do not.
      - Enter (0x0D) navigates the main menu when the window is focused; the menu is
        flaky, so it is pressed twice.
      - Mouse: move must be parked before down/up (a batched click only hovers).
  * State detection (main menu / paused / in-game) comes from the RE-derived signal
    the proxy publishes over the shared section `Local\\FC3TAA_Cam` — see
    INPUT_INVENTORY.md and GHIDRA_FINDINGS.md §9 for the derivation. The proxy is the
    only component that can observe engine state from inside the process; this script
    reads it, never guesses.
  * No vision dependency: navigation is a fixed key sequence, and the state readout
    is the confirmation.
  * DPI awareness: this process becomes PER_MONITOR_AWARE_V2 at startup so that
    GetWindowRect, ClientToScreen, SetCursorPos, and SendInput all operate in
    physical pixels, matching mss captures and the game's rendering.

Usage
  fc3_ctl.py status  <pid>                      # print game state from shared section
  fc3_ctl.py enter   <pid> [--wait S]           # focus -> Enter x2 -> wait -> confirm
  fc3_ctl.py key     <pid> <hex-vk> [--hold MS] # one held key press (SendInput)
  fc3_ctl.py click   <pid> <x> <y>              # parked SendInput click
  fc3_ctl.py menu-click <pid> <x> <y>            # absolute SendInput menu click
  fc3_ctl.py menu-drag <pid> <x> <y> <to-x> <to-y> # pan the campaign map
  fc3_ctl.py menu-wheel <pid> <x> <y> <ticks>    # zoom in (+), out (-), or center (0)
  fc3_ctl.py menu-hover <pid> <x> <y>            # show a map marker label
  fc3_ctl.py turn-capture <pid> <directory> [dx] # paced relative mouse turn during capture
  fc3_ctl.py look <pid> <dx> <dy>                # one relative in-game mouse movement
  fc3_ctl.py geometry <pid>                    # read the game window's DPI and client size
  fc3_ctl.py wait-idle <pid> [seconds]         # wait for a short desktop input gap

Exit codes: 0 ok, 2 state unavailable, 3 window not found / focus failed.
"""

import ctypes
import ctypes.wintypes as wt
import json
from pathlib import Path
import sys
import time

user32 = ctypes.windll.user32


def _init_dpi_awareness() -> None:
    """Make this process DPI-aware so all coordinates are physical pixels.
    
    Without this, GetWindowRect returns virtualized (logical) coordinates while
    mss captures and the game's rendering use physical pixels. At 125% scaling,
    a 1600x900 client appears as 1280x720 to an unaware process, causing click
    misses and coordinate mismatches.
    
    Uses PER_MONITOR_AWARE_V2 (-4) which is the most modern and correct approach,
    with fallback to SetProcessDPIAware() for older Windows versions.
    """
    try:
        # PER_MONITOR_AWARE_V2 = -4 (Windows 10 1703+)
        if user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):
            return
    except (AttributeError, OSError):
        pass
    # Fallback: system DPI aware (Windows 8.1+)
    try:
        user32.SetProcessDPIAware()
    except (AttributeError, OSError):
        pass


# Initialize DPI awareness at module load
_init_dpi_awareness()

SHM_NAME = "Local\\FC3TAA_Cam"
# Byte offsets into the shared section (see taaproxy/src/camera.rs for the layout).
# 128 is the existing TAA pause flag (taa_toggle.py); 132 is the game-state word the
# proxy publishes — free space between OFF_TAA_OFF (128) and OFF_DSV (200).
OFF_STATE = 132
OFF_PAUSE_SEEN = 136
PID_GLOBAL = 0  # set by main(); the section reader needs it to avoid creating the section
STATE_UNKNOWN = 0
STATE_MAIN_MENU = 1
STATE_LOADING = 2
STATE_IN_GAME = 3
STATE_PAUSED = 4
STATE_NAMES = {0: "unknown", 1: "main-menu", 2: "loading", 3: "in-game", 4: "paused"}

KEY_UP = 0x0002
MOUSEEVENTF_LEFTDOWN = 0x0002
MOUSEEVENTF_LEFTUP = 0x0004
MOUSEEVENTF_MOVE = 0x0001
MOUSEEVENTF_MIDDLEDOWN = 0x0020
MOUSEEVENTF_MIDDLEUP = 0x0040
MOUSEEVENTF_WHEEL = 0x0800
MOUSEEVENTF_ABSOLUTE = 0x8000
MOUSEEVENTF_VIRTUALDESK = 0x4000
SM_XVIRTUALSCREEN = 76
SM_YVIRTUALSCREEN = 77
SM_CXVIRTUALSCREEN = 78
SM_CYVIRTUALSCREEN = 79

VK_ENTER = 0x0D
SCAN_ENTER = 0x1C

# Virtual key -> OEM set-1 scancode, US layout. The game's DirectInput ring is fed from
# the raw-input path, and a key sent with wScan=0 is a coin flip: the verified Esc used
# scan 0x01, a bare VK-only Esc did not register (2026-12-09, pid 14896). Send both.
SCANS = {
    0x79: 0x44,  # F10 (proxy HUD)
    0x0D: 0x1C,  # Enter
    0x1B: 0x01,  # Esc
    0x20: 0x39,  # Space
    0x09: 0x0F,  # Tab
    0x10: 0x3A,  # Shift
    0x11: 0x1D,  # Ctrl
    0x2E: 0x53,  # Del
    0xDB: 0x1A,  # [
    0xDD: 0x27,  # ;
    0xBF: 0x35,  # /
}
for _i, _c in enumerate("1234567890"):
    SCANS[0x30 + _i] = 0x02 + _i
for _i, _c in enumerate("QWERTYUIOP"):
    SCANS[ord(_c)] = 0x10 + _i
for _i, _c in enumerate("ASDFGHJKL"):
    SCANS[ord(_c)] = 0x1E + _i
for _i, _c in enumerate("ZXCVBNM"):
    SCANS[ord(_c)] = 0x2C + _i
for _i in range(1, 13):  # F1..F12
    SCANS[0x6F + _i] = 0x3A + _i if _i <= 10 else 0x56 + (_i - 10)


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


# ---------------------------------------------------------------- window / focus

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


def focus(pid: int) -> int:
    """Focus the game window and *verify* it is foreground before returning.

    AttachThreadInput fallback: SetForegroundWindow silently fails when another
    thread owns the foreground; attaching our input thread to the foreground
    thread's input queue makes the call stick (same trick as tools/input.ps1).
    """
    h = get_hwnd(pid)
    if not h:
        return 0
    fg = user32.GetForegroundWindow()
    if fg == h:
        return h
    fg_tid = user32.GetWindowThreadProcessId(fg, None)
    # GetCurrentThreadId lives in kernel32, not user32; the user32 lookup raised
    # AttributeError and took the whole `enter` path down with it.
    my_tid = ctypes.windll.kernel32.GetCurrentThreadId()
    attached = False
    if fg_tid and fg_tid != my_tid:
        attached = bool(user32.AttachThreadInput(my_tid, fg_tid, True))
    if not attached:
        # AttachThreadInput fails when the foreground thread will not accept the
        # attach (here: the hosting console). A synthetic ALT tap releases the
        # foreground lock for one call, which is what makes SetForegroundWindow stick.
        user32.keybd_event(0x12, 0, 0, 0)
        user32.keybd_event(0x12, 0, 2, 0)
        time.sleep(0.15)
    user32.SetForegroundWindow(h)
    time.sleep(0.25)
    if attached:
        user32.AttachThreadInput(my_tid, fg_tid, False)
    if user32.GetForegroundWindow() != h:
        return 0
    return h


def is_focused(h: int) -> bool:
    return user32.GetForegroundWindow() == h


def window_geometry(pid: int) -> int:
    """Measure physical client size without changing the game's DPI mode."""
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    hwnd = get_hwnd(pid)
    if not hwnd:
        return 3

    user32.GetWindowDpiAwarenessContext.restype = ctypes.c_void_p
    user32.GetWindowDpiAwarenessContext.argtypes = [wt.HWND]
    user32.GetAwarenessFromDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    user32.MonitorFromWindow.argtypes = [wt.HWND, wt.DWORD]
    user32.MonitorFromWindow.restype = wt.HANDLE
    monitor = user32.MonitorFromWindow(hwnd, 2)
    scale = ctypes.c_int()
    shcore = ctypes.windll.shcore
    shcore.GetScaleFactorForMonitor.argtypes = [wt.HANDLE, ctypes.POINTER(ctypes.c_int)]
    scale_result = shcore.GetScaleFactorForMonitor(monitor, ctypes.byref(scale))
    client = wt.RECT()
    origin = wt.POINT()
    if not user32.GetClientRect(hwnd, ctypes.byref(client)) or not user32.ClientToScreen(hwnd, ctypes.byref(origin)):
        return 3
    print(json.dumps({
        "pid": pid, "window_dpi": user32.GetDpiForWindow(hwnd),
        "window_awareness": user32.GetAwarenessFromDpiAwarenessContext(user32.GetWindowDpiAwarenessContext(hwnd)),
        "monitor_scale_percent": scale.value if scale_result == 0 else None,
        "client_px": [client.right - client.left, client.bottom - client.top],
        "client_origin_px": [origin.x, origin.y],
    }))
    return 0


def wait_idle(seconds: float) -> int:
    """Find a quiet period before a test takes keyboard or mouse focus."""
    class LastInput(ctypes.Structure):
        _fields_ = [("size", wt.UINT), ("tick", wt.DWORD)]

    now = ctypes.windll.kernel32.GetTickCount
    now.restype = wt.DWORD
    deadline = time.monotonic() + 90.0
    stamp = LastInput(ctypes.sizeof(LastInput), 0)
    while time.monotonic() < deadline:
        if not user32.GetLastInputInfo(ctypes.byref(stamp)):
            return 2
        if (now() - stamp.tick) & 0xffffffff >= seconds * 1000:
            return 0
        time.sleep(0.2)
    print("FAIL: no quiet desktop input period")
    return 2


def pid_running(pid: int) -> bool:
    """True iff a process with this pid exists. CreateFileMappingW *creates* a named
    section when none exists, so without this check `status` would happily report
    'unknown' from a fresh zero section even with no game/proxy running."""
    kernel32 = ctypes.windll.kernel32
    TH32CS_SNAPPROCESS = 0x00000002
    snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    if snap == -1:
        return False

    class PROCESSENTRY32(ctypes.Structure):
        _fields_ = [("dwSize", wt.DWORD), ("cntUsage", wt.DWORD),
                    ("th32ProcessID", wt.DWORD), ("th32DefaultHeapID", ctypes.c_ulonglong),
                    ("th32ModuleID", wt.DWORD), ("cntThreads", wt.DWORD),
                    ("th32ParentProcessID", wt.DWORD), ("pcPriClassBase", wt.LONG),
                    ("dwFlags", wt.DWORD), ("szExeFile", wt.WCHAR * 260)]

    e = PROCESSENTRY32()
    e.dwSize = ctypes.sizeof(PROCESSENTRY32)
    found = False
    if kernel32.Process32First(snap, ctypes.byref(e)):
        while True:
            if e.th32ProcessID == pid:
                found = True
                break
            if not kernel32.Process32Next(snap, ctypes.byref(e)):
                break
    kernel32.CloseHandle(snap)
    return found


# ---------------------------------------------------------------- input primitives

def press_key(vk: int, scancode: int, hold_ms: int = 120) -> None:
    """SendInput key press. Down and up are separate SendInput calls with a hold
    between them — the game's DirectInput ring wants the pair buffered, and the
    proxy's 20 ms GetAsyncKeyState poll only sees held presses (hold_key.ps1)."""
    def ev(flags):
        return _INPUT(1, _INPUT._U(ki=_KEYBDINPUT(vk, scancode, flags, 0, 0)))

    user32.SendInput(1, (_INPUT * 1)(ev(0)), ctypes.sizeof(_INPUT))
    time.sleep(hold_ms / 1000.0)
    user32.SendInput(1, (_INPUT * 1)(ev(KEY_UP)), ctypes.sizeof(_INPUT))


def enter_press(hold_ms: int = 120) -> None:
    press_key(VK_ENTER, SCAN_ENTER, hold_ms)


def look(pid: int, dx: int, dy: int) -> int:
    if not focus(pid):
        print("FAIL: focus")
        return 3
    if section_state() != STATE_IN_GAME:
        print("FAIL: game state is not in-game")
        return 2
    event = _INPUT(0, _INPUT._U(mi=_MOUSEINPUT(dx, dy, 0, MOUSEEVENTF_MOVE, 0, 0)))
    if user32.SendInput(1, (_INPUT * 1)(event), ctypes.sizeof(_INPUT)) != 1:
        print("FAIL: SendInput rejected the camera movement")
        return 3
    return 0


def turn_capture(pid: int, directory: Path, dx: int) -> int:
    """Drive the same turn against completed-pair counts, then leave the camera alone."""
    hwnd = focus(pid)
    if not hwnd:
        print("FAIL: focus")
        return 3
    if section_state() != STATE_IN_GAME:
        print("FAIL: game state is not in-game")
        return 2
    progress = directory / "progress"
    error = directory / "error"
    done = directory / "done"
    if any(path.exists() for path in (directory / "start", progress, error, done)):
        print("FAIL: use a fresh capture directory")
        return 2
    (directory / "start").write_text("turn capture\n")
    deadline = time.monotonic() + 30

    def wait_for_pairs(count: int) -> int:
        while time.monotonic() < deadline:
            if error.exists():
                raise RuntimeError(error.read_text())
            try:
                observed = int(progress.read_text())
            except (OSError, ValueError):
                observed = 0
            if observed >= count:
                return observed
            if done.exists():
                raise RuntimeError(f"capture finished before pair count {count}")
            time.sleep(0.002)
        raise RuntimeError(f"timed out waiting for pair count {count}")

    pulse = _INPUT(0, _INPUT._U(mi=_MOUSEINPUT(dx, 0, 0, MOUSEEVENTF_MOVE, 0, 0)))
    try:
        target = 8
        with (directory / "input.csv").open("w") as log:
            log.write("pulse,completed_pairs,dx,dy\n")
            for index in range(12):
                observed = wait_for_pairs(target)
                if not is_focused(hwnd):
                    print("FAIL: focus lost during turn")
                    return 3
                if user32.SendInput(1, (_INPUT * 1)(pulse), ctypes.sizeof(_INPUT)) != 1:
                    raise RuntimeError("SendInput did not queue the relative mouse event")
                log.write(f"{index},{observed},{dx},0\n")
                log.flush()
                target = observed + 2
        wait_for_pairs(64)
    except RuntimeError as err:
        print(f"FAIL: {err}")
        return 2
    print(f"captured 12 mouse pulses of dx={dx} and the camera settling period")
    return 0


def click_at(hwnd: int, x: int, y: int, settle_ms: int = 250) -> None:
    # x,y are window-relative (the capture is the window rect). MOUSEEVENTF_ABSOLUTE
    # with VIRTUALDESK normalises against the *virtual desktop*, not the window, so
    # normalising by the window size only coincides when the window covers the whole
    # desktop. Convert to screen space first, then normalise by the virtual desktop.
    # The capture is the client area, so window-relative means client-relative:
    # map from the client origin, not GetWindowRect (which includes the frame and
    # title bar, and would land every click ~26px high).
    # SetCursorPos places the hardware cursor in exact screen pixels; the old
    # MOUSEEVENTF_ABSOLUTE|VIRTUALDESK path normalized against the virtual-desktop
    # metrics, which land the cursor at the wrong client point on multi-monitor
    # layouts (verified 2026-12-15: a click meant for client (51,369) arrived at
    # (33,171)). Relative button events then click exactly where the cursor is.
    pt = wt.POINT(0, 0)
    user32.ClientToScreen(hwnd, ctypes.byref(pt))
    user32.SetCursorPos(pt.x + x, pt.y + y)
    time.sleep(settle_ms / 1000.0)
    # ImGui's Win32 backend samples button state inside NewFrame (GetAsyncKeyState
    # poll in ImGui_ImplWin32_UpdateMouseData), so a DOWN+UP pair sent back-to-back
    # is never observed and no widget ever activates. Hold the button between the
    # two SendInput calls, same rule as the keyboard holds.
    def mv(flags):
        return _INPUT(0, _INPUT._U(mi=_MOUSEINPUT(0, 0, 0, flags, 0, 0)))

    user32.SendInput(1, (_INPUT * 1)(mv(MOUSEEVENTF_LEFTDOWN)), ctypes.sizeof(_INPUT))
    time.sleep(0.15)
    user32.SendInput(1, (_INPUT * 1)(mv(MOUSEEVENTF_LEFTUP)), ctypes.sizeof(_INPUT))


def menu_pointer_at(hwnd: int, x: int, y: int, settle_ms: int = 250,
                    destination: tuple[int, int] | None = None, wheel_ticks: int | None = None,
                    hover: bool = False) -> None:
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    origin = wt.POINT(0, 0)
    user32.ClientToScreen(hwnd, ctypes.byref(origin))
    vx = user32.GetSystemMetrics(SM_XVIRTUALSCREEN)
    vy = user32.GetSystemMetrics(SM_YVIRTUALSCREEN)
    vw = user32.GetSystemMetrics(SM_CXVIRTUALSCREEN)
    vh = user32.GetSystemMetrics(SM_CYVIRTUALSCREEN)
    def send(px, py, flags, data=0):
        nx = int((origin.x + px - vx) * 65535 / max(vw - 1, 1))
        ny = int((origin.y + py - vy) * 65535 / max(vh - 1, 1))
        event = _INPUT(0, _INPUT._U(mi=_MOUSEINPUT(
            nx, ny, data, flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, 0, 0)))
        user32.SendInput(1, (_INPUT * 1)(event), ctypes.sizeof(_INPUT))

    send(x, y, MOUSEEVENTF_MOVE)
    time.sleep(settle_ms / 1000.0)
    if hover:
        return
    if wheel_ticks == 0:
        send(x, y, MOUSEEVENTF_MIDDLEDOWN)
        time.sleep(0.15)
        send(x, y, MOUSEEVENTF_MIDDLEUP)
        return
    if wheel_ticks is not None:
        for _ in range(abs(wheel_ticks)):
            send(x, y, MOUSEEVENTF_WHEEL, 120 if wheel_ticks > 0 else -120)
            time.sleep(0.1)
        return
    send(x, y, MOUSEEVENTF_LEFTDOWN)
    time.sleep(0.15)
    if destination is not None:
        end_x, end_y = destination
        for step in range(1, 17):
            send(round(x + (end_x - x) * step / 16), round(y + (end_y - y) * step / 16), MOUSEEVENTF_MOVE)
            time.sleep(0.025)
        x, y = destination
    send(x, y, MOUSEEVENTF_LEFTUP)


# ---------------------------------------------------------------- shared section

class Section:
    """Read/write the shared section the proxy maps. Read-only use here by default;
    OFF_STATE is published by the proxy (gamepatch/state path), not written here."""

    def __init__(self, write: bool = False):
        k32 = ctypes.windll.kernel32
        k32.CreateFileMappingW.restype = ctypes.c_void_p
        k32.CreateFileMappingW.argtypes = [
            ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32,
            ctypes.c_uint32, ctypes.c_uint32, ctypes.c_wchar_p]
        k32.MapViewOfFile.restype = ctypes.c_void_p
        k32.MapViewOfFile.argtypes = [
            ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32,
            ctypes.c_uint32, ctypes.c_size_t]
        access = 0x04 | 0x02 if write else 0x04  # PAGE_READWRITE+WRITE|READ : READ
        self.h = k32.CreateFileMappingW(None, None, access, 0, 4096, SHM_NAME)
        if not self.h:
            raise SystemExit(f"cannot open {SHM_NAME} (err={ctypes.get_last_error()}) "
                             "- is the game running with the proxy loaded?")
        self.p = k32.MapViewOfFile(self.h, 0x0004 | (0x0002 if write else 0), 0, 0, 4096)
        if not self.p:
            raise SystemExit(f"MapViewOfFile failed (err={ctypes.get_last_error()})")
        self.view = ctypes.cast(self.p, ctypes.POINTER(ctypes.c_uint32))

    def state(self) -> int:
        return self.view[OFF_STATE // 4]


# ---------------------------------------------------------------- commands

def section_state() -> int:
    """State word published by the proxy, or -1 when there is no section.

    The proxy reads the same five engine words in-process (taaproxy/src/gamestate.rs)
    and writes OFF_STATE, so this is an independent path to the same classification.
    """
    if not pid_running(PID_GLOBAL):
        return -1
    try:
        return Section().state()
    except SystemExit:
        return -1


def cmd_status(pid: int) -> int:
    import fc3_state
    names = fc3_state.read_names(pid)
    if names is None:
        print("FC3_d3d11.dll not loaded / process not readable")
        return 2
    for k, v in names.items():
        print(f"  {k}: {v if v is None else hex(v)}")
    st = fc3_state.classify(names)
    print(f"state={STATE_NAMES.get(st, st)}" +
          (" (pause menu seen)" if fc3_state.pause_seen(names) else ""))
    pub = section_state()
    if pub >= 0:
        agree = "agree" if pub == st else "DISAGREE"
        print(f"proxy-published state={STATE_NAMES.get(pub, pub)} ({agree})")
    else:
        print("proxy-published state=n/a (no section / proxy not publishing)")
    return 0 if st != STATE_UNKNOWN else 2


def cmd_enter(pid: int, wait_s: float) -> int:
    import fc3_state

    def state():
        return fc3_state.classify(fc3_state.read_names(pid))

    h = focus(pid)
    if not h:
        print("FAIL: window not found or focus not taken")
        return 3
    print("focused; pressing Enter x2")
    enter_press()
    time.sleep(0.8)
    enter_press()
    # Poll the RE-derived state readout rather than sleeping a fixed span. The world
    # loads in ~20 s on an SSD; a 170 s sleep was pure idle, and the reason the old
    # code slept at all was that a short wait could report a false negative. Polling
    # removes that trade-off: it returns the moment the state confirms, and only
    # times out at the ceiling.
    deadline = time.time() + wait_s
    st = STATE_UNKNOWN
    while True:
        st = state()
        if st == STATE_IN_GAME:
            print(f"state after nav: {STATE_NAMES.get(st, st)} (after {wait_s - (deadline - time.time()):.0f}s)")
            return 0
        if time.time() >= deadline:
            break
        time.sleep(3.0)
    print(f"state after nav: {STATE_NAMES.get(st, st)}")
    return 0 if st == STATE_IN_GAME else 2


def main() -> int:
    global PID_GLOBAL
    if len(sys.argv) < 3:
        print(__doc__)
        return 1
    cmd, pid_s = sys.argv[1], sys.argv[2]
    pid = int(pid_s)
    PID_GLOBAL = pid
    if cmd == "status":
        return cmd_status(pid)
    if cmd == "geometry":
        return window_geometry(pid)
    if cmd == "wait-idle":
        return wait_idle(float(sys.argv[3]) if len(sys.argv) > 3 else 3.0)
    if cmd == "enter":
        wait_s = 90.0
        if "--wait" in sys.argv:
            wait_s = float(sys.argv[sys.argv.index("--wait") + 1])
        return cmd_enter(pid, wait_s)
    if cmd == "turn-capture":
        return turn_capture(pid, Path(sys.argv[3]), int(sys.argv[4]) if len(sys.argv) > 4 else 16)
    if cmd == "look":
        return look(pid, int(sys.argv[3]), int(sys.argv[4]))
    if cmd == "key":
        vk = int(sys.argv[3], 16)
        hold = 120
        if "--hold" in sys.argv:
            hold = int(sys.argv[sys.argv.index("--hold") + 1])
        if not focus(pid):
            print("FAIL: focus"); return 3
        press_key(vk, SCANS.get(vk, 0), hold)
        print(f"sent vk 0x{vk:x} scan 0x{SCANS.get(vk, 0):x} held {hold}ms")
        return 0
    if cmd == "click":
        x, y = int(sys.argv[3]), int(sys.argv[4])
        h = focus(pid)
        if not h:
            print("FAIL: focus"); return 3
        click_at(h, x, y)
        print(f"clicked {x},{y}")
        return 0
    if cmd in {"menu-click", "menu-drag", "menu-wheel", "menu-hover"}:
        x, y = int(sys.argv[3]), int(sys.argv[4])
        destination = (int(sys.argv[5]), int(sys.argv[6])) if cmd == "menu-drag" else None
        wheel_ticks = int(sys.argv[5]) if cmd == "menu-wheel" else None
        h = focus(pid)
        if not h:
            print("FAIL: focus"); return 3
        menu_pointer_at(h, x, y, destination=destination, wheel_ticks=wheel_ticks, hover=cmd == "menu-hover")
        print(f"{cmd} from {x},{y}" + (f" to {destination}" if destination else ""))
        return 0
    print(__doc__)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
