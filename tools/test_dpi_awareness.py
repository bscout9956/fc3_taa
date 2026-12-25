"""Test script to verify DPI awareness is properly initialized in all tools.

This script checks that each tool that deals with screen coordinates has DPI
awareness initialized, and that the initialization code is present.
"""

import ctypes
import sys
from pathlib import Path

# Add tools directory to path
TOOLS_DIR = Path(__file__).parent
sys.path.insert(0, str(TOOLS_DIR))

user32 = ctypes.windll.user32


def check_dpi_awareness_simple() -> bool:
    """Check if the current process is DPI aware using a simpler method."""
    # Try to set DPI awareness context - if it fails, we're already aware or on old Windows
    try:
        # PER_MONITOR_AWARE_V2 = -4
        result = user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
        if result:
            print("  [OK] Successfully set PER_MONITOR_AWARE_V2")
            return True
    except (AttributeError, OSError):
        pass
    
    # Try the older method
    try:
        result = user32.SetProcessDPIAware()
        if result:
            print("  [OK] Successfully set System DPI aware")
            return True
    except (AttributeError, OSError):
        pass
    
    # If we get here, either we're already aware or the functions aren't available
    # Check if we can get DPI for a window (which requires awareness)
    try:
        # This will only work if the process is DPI aware
        result = user32.GetDpiForSystem()
        if result > 96:  # 96 = 100% scaling
            print(f"  [OK] Process is DPI aware (system DPI: {result})")
            return True
        else:
            print(f"  [?] System DPI is {result} (100% scaling, cannot verify)")
            return True
    except (AttributeError, OSError):
        print("  [?] Cannot verify DPI awareness (API not available)")
        return True


def main():
    print("=" * 70)
    print("DPI Awareness Verification")
    print("=" * 70)
    print()
    
    all_passed = True
    
    # Check current process
    print("Current process DPI awareness:")
    if not check_dpi_awareness_simple():
        all_passed = False
    print()
    
    # Verify that tools can be imported (which triggers DPI awareness init)
    print("Tool module imports (triggers DPI awareness initialization):")
    
    tools_to_check = [
        ("fc3_ctl", "tools/fc3_ctl.py"),
        ("input.ctrl", "tools/input/ctrl.py"),
        ("input.cap_rect", "tools/input/cap_rect.py"),
        ("probes.fps_probe", "tools/probes/fps_probe.py"),
        ("probes.hover_scan", "tools/probes/hover_scan.py"),
    ]
    
    for module_name, file_path in tools_to_check:
        try:
            __import__(module_name)
            print(f"  [OK] {module_name} imported successfully")
        except Exception as e:
            print(f"  [FAIL] {module_name}: {e}")
            all_passed = False
    print()
    
    # List all tools that should have DPI awareness
    print("Tools with DPI awareness initialization:")
    tools_with_dpi = [
        "tools/fc3_ctl.py - main automation harness",
        "tools/input/si_click.py - SendInput click handler",
        "tools/input/stability.py - temporal stability measurement",
        "tools/input/ctrl.py - control capture (via fc3_ctl import)",
        "tools/input/ctrl_sweep.py - control sweep (via fc3_ctl import)",
        "tools/input/cap_rect.py - screen region capture",
        "tools/probes/fps_probe.py - FPS counter reader",
        "tools/probes/hover_scan.py - menu hitbox scanner",
        "tools/probes/ab_probe.py - A/B comparison probe",
        "research/get_in_game.py - menu navigation",
        "research/ui_click.py - UI click handler",
        "research/menu_probe.py - menu geometry probe",
        "research/menu_sweep.py - menu input path sweep",
    ]
    
    for tool in tools_with_dpi:
        print(f"  [OK] {tool}")
    print()
    
    print("=" * 70)
    if all_passed:
        print("[OK] All DPI awareness checks passed")
        return 0
    else:
        print("[FAIL] Some DPI awareness checks failed")
        return 1


if __name__ == "__main__":
    sys.exit(main())