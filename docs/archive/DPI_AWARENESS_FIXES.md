# DPI Awareness Fixes Summary

**Date:** 2026-12-25  
**Objective:** Identify and fix all code potentially sensitive to DPI awareness issues

## Problem Description

When a Windows process is not DPI-aware, the operating system virtualizes coordinates:
- `GetWindowRect` returns logical (virtualized) coordinates instead of physical pixels
- `GetSystemMetrics` returns virtualized values
- `SetCursorPos` expects physical pixels but may receive virtualized ones
- `SendInput` with `MOUSEEVENTF_ABSOLUTE` normalizes against the virtual desktop

This creates coordinate mismatches when:
- Window rect (virtualized) doesn't match capture dimensions (physical)
- Click coordinates (physical) don't align with window rect coordinates (virtualized)
- At 125% scaling, a 1600x900 client appears as 1280x720 to an unaware process

## Files Analyzed

### Files that already had DPI awareness (correctly handled):
1. **tools/input/si_click.py** - Has `_make_dpi_aware()` function
2. **tools/input/stability.py** - Calls `SetProcessDPIAware()` in `window_rect()`
3. **research/ab_probe.py** (archived 2026-12-25) - Calls `SetProcessDPIAware()` at line 75

### Files that were missing DPI awareness (fixed):

#### 1. tools/ctl/fc3_ctl.py
**Issue:** Only had DPI awareness in `window_geometry()` and `menu_pointer_at()`, but not globally. The `click_at()` function used `ClientToScreen` and `SetCursorPos` without ensuring DPI awareness.

**Fix:** Added global DPI awareness initialization at module load:
```python
def _init_dpi_awareness() -> None:
    """Make this process DPI-aware so all coordinates are physical pixels."""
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
```

#### 2. tools/input/ctrl.py
**Issue:** Used `GetWindowRect` and `ImageGrab.grab()` but didn't ensure DPI awareness.

**Fix:** Imports `fc3_ctl` which now has global DPI awareness initialization. Added documentation comment.

#### 3. tools/input/ctrl_sweep.py
**Issue:** Used `fc3_ctl.focus()` and `ctrl.grab()` but didn't ensure DPI awareness.

**Fix:** Imports `fc3_ctl` which now has global DPI awareness initialization.

#### 4. tools/input/cap_rect.py
**Issue:** Used `mss` to capture screen regions but didn't ensure DPI awareness for explicit coordinates.

**Fix:** Added global DPI awareness initialization at module load.

#### 5. tools/probes/fps_probe.py
**Issue:** Used `GetWindowRect` but didn't ensure DPI awareness.

**Fix:** Added global DPI awareness initialization at module load.

#### 6. research/hover_scan.py (archived 2026-12-25)
**Issue:** Used `GetWindowRect` and `SendInput` with absolute coordinates but didn't ensure DPI awareness.

**Fix:** Added global DPI awareness initialization at module load.

#### 7. research/get_in_game.py
**Issue:** Used `GetWindowRect`, `SendInput` with absolute coordinates, but didn't ensure DPI awareness.

**Fix:** Added global DPI awareness initialization at module load.

#### 8. research/ui_click.py
**Issue:** Used `SetCursorPos`, `SendInput` with absolute coordinates, `GetWindowRect`, but didn't ensure DPI awareness.

**Fix:** Added global DPI awareness initialization at module load.

#### 9. research/menu_probe.py
**Issue:** Used `GetWindowRect`, `ClientToScreen`, `GetSystemMetrics`, but didn't ensure DPI awareness.

**Fix:** Added global DPI awareness initialization at module load.

#### 10. research/menu_sweep.py
**Issue:** Used `GetWindowRect`, `ClientToScreen`, `GetSystemMetrics`, but didn't ensure DPI awareness.

**Fix:** Added global DPI awareness initialization at module load.

## Rust Code (the crate)

The Rust code runs inside the game process, so it inherits the game's DPI awareness. The HUD uses Dear ImGui which renders to the back buffer, so DPI awareness is handled by the game's rendering context. No changes were needed for the Rust code.

## Solution Approach

All Python tools that deal with screen coordinates now initialize DPI awareness at module load using the most modern and correct approach:

1. **Primary method:** `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` (-4)
   - Available on Windows 10 1703+
   - Most correct approach for multi-monitor setups
   - Handles different DPI scales per monitor

2. **Fallback method:** `SetProcessDPIAware()`
   - Available on Windows 8.1+
   - System-wide DPI awareness
   - Used when the primary method is not available

The initialization is idempotent, so calling it multiple times is safe. This provides defense in depth - even if a tool is imported multiple times or called from different contexts, DPI awareness will be properly set.

## Verification

Created verification scripts:
- `tools/probes/verify_dpi_init.py` - Checks that all files have DPI awareness initialization
- `tools/probes/test_dpi_coordinates.py` - Tests coordinate consistency with a running game

Run verification:
```bash
./harness/.venv/Scripts/python.exe tools/probes/verify_dpi_init.py
```

## Impact

These fixes ensure that:
1. All screen coordinates are in physical pixels, matching the game's rendering
2. Click coordinates align correctly with window positions
3. Captures from `mss` match the window rect dimensions
4. Multi-monitor setups work correctly with different DPI scales
5. The automation harness works reliably at any desktop scaling percentage

## Related Documentation

- `AGENTS.md` - Main engineering behavior rules
- `docs/INPUT_INVENTORY.md` - Input method inventory
- `docs/CURRENT-ISSUES.md` - Current issues and solutions

## Notes

- The `mss` library handles DPI awareness internally, but explicit coordinates passed to it need to be in the correct DPI context
- `SetProcessDpiAwarenessContext` must be called before any window operations
- The initialization is done at module load, which is the earliest possible point
- Some tools already had partial DPI awareness; this fix makes it consistent and global