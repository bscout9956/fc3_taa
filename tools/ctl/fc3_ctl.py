"""fc3_ctl.py — one harness to drive FC3: state detection + keyboard navigation.

Replaces the scattered input scripts inventoried in INPUT_INVENTORY.md.
Living reference (semantics, timing model, exit codes, recipes):
docs/CONTROL_HARNESS.md. INPUT_INVENTORY.md is the historical record.

Design
  * Input is standard OS injection only (SendInput), focus-guaranteed before every
    send. Verified facts (INPUT_INVENTORY.md): SendInput reaches the game; keybd_event
    and PostMessage do not. The menu is a chain of screens (main -> STORY submenu ->
    world): each screen needs its own activation and presses during the menu's
    warm-up are dropped, so `enter` runs a bounded, state-gated activation loop
    instead of a fixed press count (see cmd_enter). Mouse move must be parked before
    down/up (a batched click only hovers).
  * State detection (main menu / in-game) comes from the RE-derived signal: the proxy
    publishes it over the shared section `Local\\FC3TAA_Cam` (src/game/gamestate.rs)
    and fc3_state.py reads the same engine words out-of-process. The readout has
    exactly three values — unknown, main-menu, in-game. There is NO loading or
    "currently paused" state: `pause` is a one-way latch ("pause menu has been
    opened at least once"), never "paused right now". See GHIDRA_FINDINGS.md §9.
  * Timing is poll-first, never fixed-sleep: `--wait` ceilings are ceilings, not
    expectations. Run-to-run timing fluctuates with system load; polling returns the
    moment the state confirms. Input is never sent before the menu is live — an
    injected Enter before the engine registers the state names is a silent no-op.
  * No vision dependency: navigation is a fixed key sequence, the state readout is
    the confirmation.
  * DPI awareness: PER_MONITOR_AWARE_V2 at startup so GetWindowRect, ClientToScreen,
    SetCursorPos and SendInput all operate in physical pixels, matching mss captures.

Usage
  fc3_ctl.py status  <pid> [--json]              # print game state (both routes)
  fc3_ctl.py wait-state <pid> <target> [--wait S] [--json]
                                                 # poll to <target> state, send NO input
                                                 #   <target>: main-menu | in-game | ready | unknown
  fc3_ctl.py enter   <pid> [--wait S]            # readiness gate -> bounded press loop -> confirm
  fc3_ctl.py key     <pid> <hex-vk> [--hold MS]  # one held key press (VK must be in SCANS)
  fc3_ctl.py type    <pid> <text> [--hold MS] [--gap S]
                                                 # type a string (every char via SCANS, VK+scan;
                                                 #   case rides on WM_CHAR — for the proxy console)
  fc3_ctl.py click   <pid> <x> <y>               # parked SendInput click (client-relative)
  fc3_ctl.py menu-click <pid> <x> <y>            # absolute SendInput menu click
  fc3_ctl.py menu-drag <pid> <x> <y> <to-x> <to-y> # pan the campaign map
  fc3_ctl.py menu-wheel <pid> <x> <y> <ticks>    # zoom in (+), out (-), or center (0)
  fc3_ctl.py menu-hover <pid> <x> <y>            # show a map marker label
  fc3_ctl.py turn-capture <pid> <directory> [dx] # paced relative mouse turn during capture
  fc3_ctl.py look <pid> <dx> <dy>                # one relative in-game mouse movement (pixels)
  fc3_ctl.py geometry <pid>                      # read the game window's DPI and client size
  fc3_ctl.py wait-idle <pid> [seconds]           # wait for a short desktop input gap

Exit codes (the message on stdout says which rule applies — read it before retrying):
  0  success (`enter`/`wait-state` confirmed the state; `status` state is readable)
  1  usage error (bad args; `key` vk not in SCANS — extend the table, never send VK-only)
  2  timeout / state unconfirmable — a timeout is NOT proof of failure: re-check with
     `status` before reporting one
  3  window not found / focus failed
  4  game process exited (mid-operation)
  5  `enter`: menu never became live (state stayed unknown) — the Ubisoft Connect gate
     signature; look at the screen before retrying, do not spam `enter`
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

    Without it, GetWindowRect returns virtualized (logical) coordinates while mss
    captures and the game render in physical pixels; at 125% scaling a 1600x900
    client appears as 1280x720, causing click misses. PER_MONITOR_AWARE_V2 (-4),
    falling back to SetProcessDPIAware() on older Windows.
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
# Byte offsets into the shared section (see src/camera.rs for the layout, 4096 bytes).
# 128 is the existing TAA pause flag (taa_toggle.py); 132/136 are the game-state words
# the proxy publishes (src/game/gamestate.rs) — free space between OFF_TAA_OFF (128)
# and OFF_DSV (200).
OFF_STATE = 132
OFF_PAUSE_SEEN = 136

# The state readout has exactly three values (src/game/gamestate.rs publishes only
# these; fc3_state.classify produces only these). Do not invent others: "loading"
# and "currently paused" are NOT observable — pause is a one-way latch.
STATE_UNKNOWN = 0
STATE_MAIN_MENU = 1
STATE_IN_GAME = 3
STATE_NAMES = {0: "unknown", 1: "main-menu", 3: "in-game"}

# wait-state targets (name -> accepted state values)
WAIT_TARGETS = {
    "main-menu": {STATE_MAIN_MENU},
    "in-game": {STATE_IN_GAME},
    "ready": {STATE_MAIN_MENU, STATE_IN_GAME},   # menu live: navigation may work
    "unknown": {STATE_UNKNOWN},
}

# Exit codes (see module docstring for the rule attached to each)
EXIT_OK = 0
EXIT_USAGE = 1
EXIT_TIMEOUT = 2
EXIT_WINDOW = 3
EXIT_PROC_GONE = 4
EXIT_MENU_NOT_LIVE = 5

# Timing model (docs/CONTROL_HARNESS.md §"Timing"): poll intervals are short early
# (a fast run confirms in ~1-2 s) and back off later (world load takes tens of
# seconds). --wait is the total ceiling shared across all phases of a command.
POLL_FAST_S = 0.5
POLL_SLOW_S = 1.5
POLL_BACKOFF_AFTER_S = 10.0
# Activation-loop press schedule, seconds after menu-ready. The menu's input
# acceptance warms up on a per-run timescale (verified 2026-12-26: run C accepted
# by +10.5 s, run D not until after +19.7 s), so presses back off instead of
# firing on a fixed cadence: few presses on a fast run, long horizon on a slow one.
# The loop stops the moment the state leaves main-menu, so a fast run never pays
# for the later slots.
PRESS_SCHEDULE_S = [0.0, 3.0, 7.0, 12.0, 20.0, 30.0, 45.0, 60.0]
DEFAULT_WAIT_S = 90.0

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
VK_SHIFT = 0x10

# Virtual key -> OEM set-1 scancode, US layout. The game's DirectInput ring is fed from
# the raw-input path, and a key sent with wScan=0 is a coin flip (a bare VK-only Esc did
# not register; the same Esc with scan 0x01 did). Send both. `key` refuses any VK not
# listed here — extend this table instead of degrading to a VK-only send.
SCANS = {
    0x79: 0x44,  # F10
    0x0D: 0x1C,  # Enter
    0x1B: 0x01,  # Esc
    0x20: 0x39,  # Space
    0x09: 0x0F,  # Tab
    0x10: 0x2A,  # Shift (left; VK_SHIFT covers both — raw input reports the real one)
    0x11: 0x1D,  # Ctrl
    0x08: 0x0E,  # Backspace
    0x2E: 0x53,  # Del
    0x24: 0x47,  # Home (proxy HUD)
    0x23: 0x4F,  # End
    0x21: 0x49,  # PgUp
    0x22: 0x51,  # PgDn
    0x25: 0x4B,  # Left
    0x26: 0x48,  # Up
    0x27: 0x4D,  # Right
    0x28: 0x50,  # Down
    0xDB: 0x1A,  # [
    0xDD: 0x1B,  # ]
    0xDC: 0x2B,  # \
    0xC0: 0x29,  # `
    0xBA: 0x27,  # ;
    0xDE: 0x28,  # '
    0xBF: 0x35,  # /
    0xBC: 0x33,  # ,
    0xBE: 0x34,  # .
    0xBD: 0x0C,  # -
    0xBB: 0x0D,  # =
}
# Digits: VK '0'..'9' = 0x30..0x39; set-1 scans are 0x0B for '0' and 0x02..0x0A for
# '1'..'9' (the old "1234567890" loop shifted every digit by one — '0' got '1's scan).
for _i in range(10):
    SCANS[0x30 + _i] = 0x0B if _i == 0 else 0x01 + _i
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


def focus(pid: int, confirm_s: float = 2.0) -> int:
    """Focus the game window and *verify* it is foreground before returning.

    Two mechanisms; the ALT tap is the one that actually steals focus:

    * AttachThreadInput — attaching to the foreground thread's input queue helps
      SetForegroundWindow, but does NOT by itself release the foreground lock
      (verified 2026-12-26: against a desktop foreground the attach succeeded and
      SetForegroundWindow still returned False).
    * Synthetic ALT tap — keybd_event 0x12 down+up releases the foreground lock
      for one call, which makes SetForegroundWindow stick. Sent unconditionally
      whenever the game is not already foreground (and again on the re-assert).

    Verification is a bounded poll, not a fixed sleep: activation can lag (the
    foreground thread processes WM_ACTIVATE asynchronously). Poll for up to
    `confirm_s`, then re-assert once (ALT tap + SetForegroundWindow) and poll
    again. A refusal that survives that is a real failure (exit 3).

    Side effect to know about: the synthetic ALT tap travels the system input
    stream, so it CAN be seen by whatever app currently owns the foreground —
    e.g. an open menu in another window. keybd_event does not reach the game
    (raw-input path). This is the only keybd_event use in the harness.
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
    # Synthetic ALT tap: releases the foreground lock for one call so that
    # SetForegroundWindow sticks. Required even when the attach succeeds — the
    # attach shares the input queue but does not release the lock (verified
    # 2026-12-26: attach-only SetForegroundWindow returned False against a desktop
    # foreground; ALT-tap + SetForegroundWindow returned True).
    user32.keybd_event(0x12, 0, 0, 0)
    user32.keybd_event(0x12, 0, 2, 0)
    time.sleep(0.15)
    user32.SetForegroundWindow(h)

    def confirmed(window_s: float) -> bool:
        deadline = time.monotonic() + window_s
        while time.monotonic() < deadline:
            if user32.GetForegroundWindow() == h:
                return True
            time.sleep(0.1)
        return False

    ok = confirmed(confirm_s)
    if not ok:
        # Re-assert once after the window: ALT tap again (active user input may
        # have re-acquired the lock) + SetForegroundWindow, then re-check.
        user32.keybd_event(0x12, 0, 0, 0)
        user32.keybd_event(0x12, 0, 2, 0)
        time.sleep(0.15)
        user32.SetForegroundWindow(h)
        ok = confirmed(0.5)
    if attached:
        user32.AttachThreadInput(my_tid, fg_tid, False)
    return h if ok else 0


def is_focused(h: int) -> bool:
    return user32.GetForegroundWindow() == h


def window_geometry(pid: int) -> int:
    """Measure physical client size without changing the game's DPI mode."""
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    hwnd = get_hwnd(pid)
    if not hwnd:
        return EXIT_WINDOW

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
        return EXIT_WINDOW
    print(json.dumps({
        "pid": pid, "window_dpi": user32.GetDpiForWindow(hwnd),
        "window_awareness": user32.GetAwarenessFromDpiAwarenessContext(user32.GetWindowDpiAwarenessContext(hwnd)),
        "monitor_scale_percent": scale.value if scale_result == 0 else None,
        "client_px": [client.right - client.left, client.bottom - client.top],
        "client_origin_px": [origin.x, origin.y],
    }))
    return EXIT_OK


def wait_idle(seconds: float) -> int:
    """Find a quiet period before a test takes keyboard or mouse focus.

    `seconds` is the required quiet gap; the search itself gives up after a fixed
    90 s ceiling (a busy desktop never goes quiet — that is information, not a hang).
    """
    class LastInput(ctypes.Structure):
        _fields_ = [("size", wt.UINT), ("tick", wt.DWORD)]

    now = ctypes.windll.kernel32.GetTickCount
    now.restype = wt.DWORD
    deadline = time.monotonic() + 90.0
    stamp = LastInput(ctypes.sizeof(LastInput), 0)
    while time.monotonic() < deadline:
        if not user32.GetLastInputInfo(ctypes.byref(stamp)):
            return EXIT_TIMEOUT
        if (now() - stamp.tick) & 0xffffffff >= seconds * 1000:
            return EXIT_OK
        time.sleep(0.2)
    print("FAIL: no quiet desktop input period (90 s ceiling)")
    return EXIT_TIMEOUT


def pid_running(pid: int) -> bool:
    """True iff a process with this pid exists. CreateFileMappingW *creates* a named
    section when none exists, so without this check `status` would report 'unknown'
    from a fresh zero section even with no game/proxy running."""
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
        if vk == 0x24:
            flags |= 0x0001  # KEYEVENTF_EXTENDEDKEY for the navigation-cluster Home
        return _INPUT(1, _INPUT._U(ki=_KEYBDINPUT(vk, scancode, flags, 0, 0)))

    user32.SendInput(1, (_INPUT * 1)(ev(0)), ctypes.sizeof(_INPUT))
    time.sleep(hold_ms / 1000.0)
    user32.SendInput(1, (_INPUT * 1)(ev(KEY_UP)), ctypes.sizeof(_INPUT))


def press_key_shift(vk: int, scancode: int, hold_ms: int = 120) -> None:
    """Shift-modified press: Shift down first, target key down, hold, target up,
    Shift up — all separate SendInput events, VK *and* scancode for each."""
    def ev(flags, v, s):
        return _INPUT(1, _INPUT._U(ki=_KEYBDINPUT(v, s, flags, 0, 0)))

    user32.SendInput(1, (_INPUT * 1)(ev(0, VK_SHIFT, SCANS[VK_SHIFT])), ctypes.sizeof(_INPUT))
    user32.SendInput(1, (_INPUT * 1)(ev(0, vk, scancode)), ctypes.sizeof(_INPUT))
    time.sleep(hold_ms / 1000.0)
    user32.SendInput(1, (_INPUT * 1)(ev(KEY_UP, vk, scancode)), ctypes.sizeof(_INPUT))
    user32.SendInput(1, (_INPUT * 1)(ev(KEY_UP, VK_SHIFT, SCANS[VK_SHIFT])), ctypes.sizeof(_INPUT))


def enter_press(hold_ms: int = 120) -> None:
    press_key(VK_ENTER, SCAN_ENTER, hold_ms)


def memory_state(pid: int) -> int:
    """The out-of-process state readout (fc3_state), the authoritative gate for
    input commands. Works regardless of whether the proxy is publishing the section
    (an older proxy build would make the section path lie). STATE_UNKNOWN when the
    process is unreadable; callers that care distinguish that via pid_running()."""
    import fc3_state
    return fc3_state.classify(fc3_state.read_names(pid))


def _poll_interval(elapsed_s: float) -> float:
    return POLL_FAST_S if elapsed_s < POLL_BACKOFF_AFTER_S else POLL_SLOW_S


def look(pid: int, dx: int, dy: int) -> int:
    if not focus(pid):
        print("FAIL: focus")
        return EXIT_WINDOW
    st = memory_state(pid)
    if st != STATE_IN_GAME:
        print(f"FAIL: game state is {STATE_NAMES.get(st, st)} — look requires in-game "
              "(dx/dy are raw pixel deltas, not degrees)")
        return EXIT_TIMEOUT
    event = _INPUT(0, _INPUT._U(mi=_MOUSEINPUT(dx, dy, 0, MOUSEEVENTF_MOVE, 0, 0)))
    if user32.SendInput(1, (_INPUT * 1)(event), ctypes.sizeof(_INPUT)) != 1:
        print("FAIL: SendInput rejected the camera movement")
        return EXIT_WINDOW
    return EXIT_OK


def turn_capture(pid: int, directory: Path, dx: int) -> int:
    """Drive the same turn against completed-pair counts, then leave the camera alone."""
    hwnd = focus(pid)
    if not hwnd:
        print("FAIL: focus")
        return EXIT_WINDOW
    if memory_state(pid) != STATE_IN_GAME:
        print("FAIL: game state is not in-game")
        return EXIT_TIMEOUT
    progress = directory / "progress"
    error = directory / "error"
    done = directory / "done"
    if any(path.exists() for path in (directory / "start", progress, error, done)):
        print("FAIL: use a fresh capture directory")
        return EXIT_TIMEOUT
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
                    return EXIT_WINDOW
                if user32.SendInput(1, (_INPUT * 1)(pulse), ctypes.sizeof(_INPUT)) != 1:
                    raise RuntimeError("SendInput did not queue the relative mouse event")
                log.write(f"{index},{observed},{dx},0\n")
                log.flush()
                target = observed + 2
        # The ordinary comparison records 64 pairs. The 1440p depth probe
        # records 32, so use the recorder's completion marker for both.
        while not done.exists():
            if error.exists():
                raise RuntimeError(error.read_text())
            if time.monotonic() >= deadline:
                raise RuntimeError("timed out waiting for the comparison capture to finish")
            time.sleep(0.002)
    except RuntimeError as err:
        print(f"FAIL: {err}")
        return EXIT_TIMEOUT
    print(f"captured 12 mouse pulses of dx={dx} and the camera settling period")
    return EXIT_OK


def click_at(hwnd: int, x: int, y: int, settle_ms: int = 250) -> None:
    # x,y are window-relative and the capture is the client area, so map from the
    # client origin, not GetWindowRect (frame + title bar would land clicks ~26px high).
    # SetCursorPos places the hardware cursor in exact screen pixels; the old
    # MOUSEEVENTF_ABSOLUTE|VIRTUALDESK path normalized against virtual-desktop metrics
    # and landed at the wrong client point on multi-monitor layouts. Relative button
    # events then click exactly where the cursor is.
    pt = wt.POINT(0, 0)
    user32.ClientToScreen(hwnd, ctypes.byref(pt))
    user32.SetCursorPos(pt.x + x, pt.y + y)
    time.sleep(settle_ms / 1000.0)
    # ImGui's Win32 backend samples button state inside NewFrame (GetAsyncKeyState
    # poll), so a back-to-back DOWN+UP pair is never observed. Hold the button
    # between the two SendInput calls, same rule as the keyboard holds.
    def mv(flags):
        return _INPUT(0, _INPUT._U(mi=_MOUSEINPUT(0, 0, 0, flags, 0, 0)))

    user32.SendInput(1, (_INPUT * 1)(mv(MOUSEEVENTF_LEFTDOWN)), ctypes.sizeof(_INPUT))
    time.sleep(0.15)
    user32.SendInput(1, (_INPUT * 1)(mv(MOUSEEVENTF_LEFTUP)), ctypes.sizeof(_INPUT))


def menu_pointer_at(hwnd: int, x: int, y: int, settle_ms: int = 250,
                    destination: tuple[int, int] | None = None, wheel_ticks: int | None = None,
                    hover: bool = False) -> None:
    # NOTE: this is the ABSOLUTE|VIRTUALDESK normalized path that click_at() disowns
    # for its own clicks. It is kept for the menu commands because the game polls menu
    # hover through a path that SetCursorPos alone does not feed (click_at.ps1 note,
    # INPUT_INVENTORY.md). Landing accuracy on the current multi-monitor setup is a
    # live-verification item (evidence/ctl_overhaul/), not an assumption.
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
    """Read/write the shared section the proxy maps (4096 bytes, src/camera.rs).
    Read-only use here by default; OFF_STATE is published by the proxy
    (src/game/gamestate.rs), not written here. Opening with CreateFileMappingW
    *creates* a zero section if none exists — callers must guard with pid_running()."""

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
        # page protection: PAGE_READONLY=0x02 / PAGE_READWRITE=0x04 (the mapping-view
        # access flags below are what actually gate reads/writes)
        access = 0x04 | 0x02 if write else 0x04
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

    def pause_seen(self) -> int:
        return self.view[OFF_PAUSE_SEEN // 4]


def read_section(pid: int):
    """Section words, or None when the process is not running / the section is not
    openable. Guarded by pid_running so a missing section is never *created* by the
    reader (which would mask 'proxy not publishing' as a fresh zero section)."""
    if not pid_running(pid):
        return None
    try:
        sec = Section()
        return {"state": sec.state(), "pause_seen": sec.pause_seen()}
    except SystemExit:
        return None


# ---------------------------------------------------------------- commands

def cmd_status(pid: int, as_json: bool) -> int:
    import fc3_state
    alive = pid_running(pid)
    names = fc3_state.read_names(pid) if alive else None
    st = fc3_state.classify(names)
    sec = read_section(pid)
    agree = None if sec is None else (sec["state"] == st)
    if as_json:
        print(json.dumps({
            "pid": pid,
            "process_alive": alive,
            "names": {k: (None if v is None else hex(v)) for k, v in (names or {}).items()},
            "state": STATE_NAMES.get(st, str(st)),
            "section_state": STATE_NAMES.get(sec["state"], str(sec["state"])) if sec else None,
            "agree": agree,
            "pause_seen": bool(names and names.get("pause")),
            "section_pause_seen": bool(sec["pause_seen"]) if sec else None,
        }))
    else:
        if names is None:
            print("FAIL: process not running" if not alive
                  else "FC3_d3d11.dll not loaded / process not readable")
            return EXIT_TIMEOUT
        for k, v in names.items():
            print(f"  {k}: {v if v is None else hex(v)}")
        print(f"state={STATE_NAMES.get(st, st)}" +
              (" (pause menu seen)" if fc3_state.pause_seen(names) else ""))
        if sec is not None:
            sec_name = STATE_NAMES.get(sec["state"], str(sec["state"]))
            if agree:
                verdict = "agree"
            else:
                verdict = ("DISAGREE — deployed DLL is not the build that publishes "
                           "state; rebuild clean and redeploy")
            pause = f", pause_seen={sec['pause_seen']}" if sec["pause_seen"] else ""
            print(f"proxy-published state={sec_name} ({verdict}){pause}")
        else:
            print("proxy-published state=n/a (no section / proxy not publishing)")
    return EXIT_OK if st != STATE_UNKNOWN else EXIT_TIMEOUT


def cmd_wait_state(pid: int, target_name: str, wait_s: float, as_json: bool) -> int:
    """Poll the memory state readout until it matches <target>. Sends NO input.

    Use this to wait for the menu to become live before navigating, or for in-game
    after a save load — polling replaces hand-rolled `status` loops. The ceiling is
    shared budget; the command returns the moment the state confirms.
    """
    import fc3_state
    targets = WAIT_TARGETS.get(target_name)
    if targets is None:
        print(f"FAIL: unknown target '{target_name}' "
              f"(choose from {', '.join(sorted(WAIT_TARGETS))})")
        return EXIT_USAGE
    t0 = time.monotonic()
    deadline = t0 + wait_s
    st = STATE_UNKNOWN
    if not pid_running(pid):
        print("FAIL: game process not running")
        return EXIT_PROC_GONE
    while True:
        if not pid_running(pid):
            print("FAIL: game process exited while waiting")
            return EXIT_PROC_GONE
        st = fc3_state.classify(fc3_state.read_names(pid))
        elapsed = time.monotonic() - t0
        if st in targets:
            if as_json:
                print(json.dumps({"pid": pid, "matched": True, "state": STATE_NAMES.get(st, st),
                                  "elapsed_s": round(elapsed, 2)}))
            else:
                print(f"state={STATE_NAMES.get(st, st)} (matched after {elapsed:.1f}s)")
            return EXIT_OK
        if time.monotonic() >= deadline:
            break
        time.sleep(_poll_interval(elapsed))
    if as_json:
        print(json.dumps({"pid": pid, "matched": False, "state": STATE_NAMES.get(st, st),
                          "elapsed_s": round(wait_s, 2)}))
    else:
        print(f"FAIL: state stayed {STATE_NAMES.get(st, st)} through the {wait_s:.0f}s ceiling")
        print("timeout is not proof of failure — re-check with `status` before reporting one")
    return EXIT_TIMEOUT


def cmd_enter(pid: int, wait_s: float) -> int:
    """Navigate the main menu into the world. Four phases, one shared ceiling:

    1. Readiness gate — poll until the state leaves `unknown` (the engine registers
       the state names lazily once the menu is live). Already in-game -> return 0
       with zero input. Menu never live -> exit 5 (Ubisoft Connect gate signature;
       do not blind-retry).
    2. Focus — verified foreground before any press.
    3. Activation loop — the menu is a chain of screens (main menu -> STORY submenu
       -> world) and each screen needs its own activation; presses sent during the
       menu's warm-up are dropped (verified 2026-12-26: run C accepted input by
       +10.5 s, run D not until after +19.7 s — per-run, load-dependent). So presses
       fire on a backed-off schedule (PRESS_SCHEDULE_S) with a state re-check between
       each, stopping the moment the state leaves main-menu. Assumes a save exists
       (the submenu's default highlight is CONTINUE); on a save-less install do not
       run this loop blindly — an extra press could activate NEW GAME.
    4. Confirm — poll until in-game or the ceiling. A timeout is not failure: the
       message says to capture the screen and see where the menu is parked.
    """
    import fc3_state

    def state():
        return fc3_state.classify(fc3_state.read_names(pid))

    t0 = time.monotonic()
    deadline = t0 + wait_s

    def elapsed():
        return time.monotonic() - t0

    def gone(where: str) -> int:
        print(f"FAIL: game process exited while {where}")
        return EXIT_PROC_GONE

    if not pid_running(pid):
        print("FAIL: game process not running")
        return EXIT_PROC_GONE
    if not get_hwnd(pid):
        print("FAIL: window not found")
        return EXIT_WINDOW

    # Phase 1: readiness gate — no input before the menu is live.
    st = STATE_UNKNOWN
    while True:
        st = state()
        if st in (STATE_MAIN_MENU, STATE_IN_GAME):
            break
        if not pid_running(pid):
            return gone("waiting for the menu to become live")
        if time.monotonic() >= deadline:
            print(f"FAIL: menu never became live (state=unknown after {elapsed():.0f}s)")
            print("This is the Ubisoft Connect gate signature (AGENTS.md 'If the game "
                  "does not launch') — look at the screen before retrying; do not spam enter.")
            return EXIT_MENU_NOT_LIVE
        time.sleep(_poll_interval(elapsed()))

    if st == STATE_IN_GAME:
        print(f"already in-game after {elapsed():.1f}s — no input sent")
        return EXIT_OK

    # Phase 2: focus.
    h = focus(pid)
    if not h:
        print("FAIL: window not found or focus not taken")
        return EXIT_WINDOW
    print(f"menu ready at {elapsed():.1f}s")

    # Phase 3: backed-off activation loop (see docstring and PRESS_SCHEDULE_S).
    presses = 0
    st = STATE_MAIN_MENU
    t_nav = time.monotonic()
    for delay in PRESS_SCHEDULE_S:
        target = t_nav + delay
        # Wait out the schedule slot, polling state so a confirmed in-game exits early.
        while time.monotonic() < target and time.monotonic() < deadline:
            st = state()
            if st == STATE_IN_GAME:
                break
            if not pid_running(pid):
                return gone("waiting for in-game")
            time.sleep(_poll_interval(elapsed()))
        st = state()
        if st == STATE_IN_GAME or time.monotonic() >= deadline:
            break
        if not is_focused(h) and not focus(pid):
            print("FAIL: focus lost and could not be retaken")
            return EXIT_WINDOW
        enter_press()
        presses += 1
        print(f"press {presses}/{len(PRESS_SCHEDULE_S)} at {elapsed():.1f}s "
              f"(state={STATE_NAMES.get(st, st)})")

    # Phase 4: confirm / diagnose.
    while time.monotonic() < deadline:
        st = state()
        if st == STATE_IN_GAME:
            print(f"state after nav: in-game (after {elapsed():.1f}s, {presses} press(es))")
            return EXIT_OK
        if not pid_running(pid):
            return gone("waiting for in-game")
        time.sleep(_poll_interval(elapsed()))
    print(f"state after nav: {STATE_NAMES.get(st, st)} "
          f"({wait_s:.0f}s ceiling reached after {presses} press(es))")
    print("timeout is not proof of failure — capture the screen and see where the menu "
          "is parked before retrying; do not blind-retry enter")
    return EXIT_TIMEOUT


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__)
        return EXIT_USAGE
    cmd, pid_s = sys.argv[1], sys.argv[2]
    try:
        pid = int(pid_s)
    except ValueError:
        print(f"FAIL: pid must be an integer, got '{pid_s}'")
        return EXIT_USAGE
    as_json = "--json" in sys.argv

    def opt(name: str, default: str) -> str:
        return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else default

    if cmd == "status":
        return cmd_status(pid, as_json)
    if cmd == "geometry":
        return window_geometry(pid)
    if cmd == "wait-state":
        if len(sys.argv) < 4:
            print("FAIL: wait-state needs a target (main-menu|in-game|ready|unknown)")
            return EXIT_USAGE
        return cmd_wait_state(pid, sys.argv[3], float(opt("--wait", str(DEFAULT_WAIT_S))), as_json)
    if cmd == "wait-idle":
        return wait_idle(float(sys.argv[3]) if len(sys.argv) > 3 else 3.0)
    if cmd == "enter":
        return cmd_enter(pid, float(opt("--wait", str(DEFAULT_WAIT_S))))
    if cmd == "turn-capture":
        return turn_capture(pid, Path(sys.argv[3]), int(sys.argv[4]) if len(sys.argv) > 4 else 16)
    if cmd == "look":
        return look(pid, int(sys.argv[3]), int(sys.argv[4]))
    if cmd == "key":
        vk = int(sys.argv[3], 16)
        hold = int(opt("--hold", "120"))
        shift = opt("--shift", "0") == "1"
        if vk not in SCANS:
            print(f"FAIL: vk 0x{vk:x} is not in SCANS — extend the table in fc3_ctl.py; "
                  "a VK-only SendInput (wScan=0) is a coin flip through the raw-input path "
                  "(INPUT_INVENTORY.md)")
            return EXIT_USAGE
        if not focus(pid):
            print("FAIL: focus")
            return EXIT_WINDOW
        if shift:
            press_key_shift(vk, SCANS[vk], hold)
            print(f"sent vk 0x{vk:x} scan 0x{SCANS[vk]:x} +shift held {hold}ms")
        else:
            press_key(vk, SCANS[vk], hold)
            print(f"sent vk 0x{vk:x} scan 0x{SCANS[vk]:x} held {hold}ms")
        return EXIT_OK
    if cmd == "type":
        text = sys.argv[3]
        hold = int(opt("--hold", "80"))
        gap = float(opt("--gap", "0.08"))
        # Every char must resolve to a VK in SCANS. Letters map to the uppercase
        # VK (the VK is case-insensitive); case rides on the WM_CHAR the system
        # generates from the key state, which is what ImGui's text input reads.
        vks = []
        # ASCII punctuation code points are not Windows virtual-key codes:
        # ord('.') is VK_DELETE and ord('-') is VK_INSERT. Use the OEM keys
        # so decimal and negative coordinates reach the console as text.
        punctuation_vks = {'.': 0xBE, '-': 0xBD}
        for ch in text:
            vk = punctuation_vks.get(ch, ord(ch.upper()))
            if vk not in SCANS:
                print(f"FAIL: char {ch!r} (vk 0x{vk:x}) is not in SCANS — extend the "
                      "table in fc3_ctl.py; a VK-only SendInput (wScan=0) is a coin "
                      "flip through the raw-input path (INPUT_INVENTORY.md)")
                return EXIT_USAGE
            vks.append(vk)
        if not focus(pid):
            print("FAIL: focus")
            return EXIT_WINDOW
        for vk in vks:
            press_key(vk, SCANS[vk], hold)
            time.sleep(gap)
        print(f"type: sent {len(vks)} key(s) {text!r} (hold {hold}ms, gap {gap}s)")
        return EXIT_OK
    if cmd == "click":
        x, y = int(sys.argv[3]), int(sys.argv[4])
        h = focus(pid)
        if not h:
            print("FAIL: focus")
            return EXIT_WINDOW
        click_at(h, x, y)
        print(f"clicked {x},{y}")
        return EXIT_OK
    if cmd in {"menu-click", "menu-drag", "menu-wheel", "menu-hover"}:
        x, y = int(sys.argv[3]), int(sys.argv[4])
        destination = (int(sys.argv[5]), int(sys.argv[6])) if cmd == "menu-drag" else None
        wheel_ticks = int(sys.argv[5]) if cmd == "menu-wheel" else None
        h = focus(pid)
        if not h:
            print("FAIL: focus")
            return EXIT_WINDOW
        menu_pointer_at(h, x, y, destination=destination, wheel_ticks=wheel_ticks, hover=cmd == "menu-hover")
        print(f"{cmd} from {x},{y}" + (f" to {destination}" if destination else ""))
        return EXIT_OK
    print(__doc__)
    return EXIT_USAGE


if __name__ == "__main__":
    raise SystemExit(main())
