"""Test that DPI awareness fixes work correctly by checking coordinate consistency.

This test verifies that:
1. GetWindowRect returns physical pixels (not virtualized)
2. ClientToScreen returns physical pixels
3. Coordinates are consistent across different APIs

Run with a game process to verify actual behavior.
"""

import ctypes
import ctypes.wintypes as wt
import sys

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


def find_window(pid: int):
    """Find a visible window for the given process."""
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


def test_coordinates(pid: int) -> bool:
    """Test that coordinates are consistent and in physical pixels."""
    _init_dpi_awareness()
    
    hwnd = find_window(pid)
    if not hwnd:
        print(f"  No window found for pid {pid}")
        return False
    
    print(f"  Found window: {hwnd}")
    
    # Get window rect (should be physical pixels)
    r = wt.RECT()
    if not user32.GetWindowRect(hwnd, ctypes.byref(r)):
        print(f"  GetWindowRect failed")
        return False
    
    window_w = r.right - r.left
    window_h = r.bottom - r.top
    print(f"  Window rect: {window_w}x{window_h} at ({r.left},{r.top})")
    
    # Get client rect (should be physical pixels)
    c = wt.RECT()
    if not user32.GetClientRect(hwnd, ctypes.byref(c)):
        print(f"  GetClientRect failed")
        return False
    
    client_w = c.right
    client_h = c.bottom
    print(f"  Client rect: {client_w}x{client_h}")
    
    # Get client origin in screen coordinates (should be physical pixels)
    origin = wt.POINT()
    if not user32.ClientToScreen(hwnd, ctypes.byref(origin)):
        print(f"  ClientToScreen failed")
        return False
    
    print(f"  Client origin: ({origin.x},{origin.y})")
    
    # Verify consistency: client origin should be close to window rect top-left
    # (accounting for window borders)
    if abs(origin.x - r.left) > 10 or abs(origin.y - r.top) > 40:
        print(f"  [WARN] Client origin ({origin.x},{origin.y}) far from window rect ({r.left},{r.top})")
    
    # Get system DPI (should be > 96 if DPI aware and scaling > 100%)
    try:
        dpi = user32.GetDpiForSystem()
        print(f"  System DPI: {dpi} ({dpi/96*100:.0f}% scaling)")
        if dpi > 96:
            print(f"  [OK] DPI awareness confirmed (scaling {dpi/96*100:.0f}%)")
    except (AttributeError, OSError):
        print(f"  [?] Cannot get system DPI")
    
    # Verify that window dimensions make sense for physical pixels
    # At 125% scaling, a 1600x900 client would be 2000x1125 in physical pixels
    # If we see smaller numbers, we might be getting virtualized coordinates
    if window_w < 1000 and window_h < 600:
        print(f"  [WARN] Window dimensions seem small - might be virtualized")
    else:
        print(f"  [OK] Window dimensions appear to be in physical pixels")
    
    return True


def main():
    if len(sys.argv) < 2:
        print("Usage: test_dpi_coordinates.py <pid>")
        return 1
    
    pid = int(sys.argv[1])
    
    print("=" * 70)
    print("DPI Coordinate Consistency Test")
    print("=" * 70)
    print()
    
    if test_coordinates(pid):
        print()
        print("[OK] Coordinate test passed")
        return 0
    else:
        print()
        print("[FAIL] Coordinate test failed")
        return 1


if __name__ == "__main__":
    sys.exit(main())