"""Verify that all tools dealing with screen coordinates have DPI awareness initialization.

This script checks that each file contains the DPI awareness initialization code,
or imports a module that has it.
"""

import sys
from pathlib import Path

ROOT = Path(__file__).parent.parent

# Files that should have DPI awareness initialization (directly or via import)
files_to_check = [
    ("tools/fc3_ctl.py", "direct"),
    ("tools/input/si_click.py", "direct"),
    ("tools/input/stability.py", "direct"),
    ("tools/input/ctrl.py", "via_fc3_ctl"),  # imports fc3_ctl
    ("tools/input/ctrl_sweep.py", "via_fc3_ctl"),  # imports fc3_ctl
    ("tools/input/cap_rect.py", "direct"),
    ("tools/probes/fps_probe.py", "direct"),
    ("tools/probes/hover_scan.py", "direct"),
    ("tools/probes/ab_probe.py", "direct"),
    ("research/get_in_game.py", "direct"),
    ("research/ui_click.py", "direct"),
    ("research/menu_probe.py", "direct"),
    ("research/menu_sweep.py", "direct"),
]

def check_dpi_init(file_path: Path) -> bool:
    """Check if a file has DPI awareness initialization."""
    try:
        content = file_path.read_text(encoding='utf-8')
        
        # Check for DPI awareness initialization patterns
        has_setprocessdpiawareness = 'SetProcessDpiAwarenessContext' in content
        has_setprocessdpiaware = 'SetProcessDPIAware' in content
        has_init_function = '_init_dpi_awareness' in content
        
        if has_init_function and (has_setprocessdpiawareness or has_setprocessdpiaware):
            return True
        
        # Some files might call it directly without a function
        if has_setprocessdpiawareness or has_setprocessdpiaware:
            return True
        
        return False
    except Exception as e:
        print(f"  Error reading {file_path}: {e}")
        return False

def check_imports_fc3_ctl(file_path: Path) -> bool:
    """Check if a file imports fc3_ctl (which has DPI awareness)."""
    try:
        content = file_path.read_text(encoding='utf-8')
        return 'import fc3_ctl' in content
    except Exception as e:
        print(f"  Error reading {file_path}: {e}")
        return False

def main():
    print("=" * 70)
    print("DPI Awareness Initialization Verification")
    print("=" * 70)
    print()
    
    all_passed = True
    
    for file_rel, init_type in files_to_check:
        file_path = ROOT / file_rel
        if not file_path.exists():
            print(f"[SKIP] {file_rel} - file not found")
            continue
        
        if init_type == "direct":
            if check_dpi_init(file_path):
                print(f"[OK] {file_rel} - direct initialization")
            else:
                print(f"[FAIL] {file_rel} - missing DPI awareness initialization")
                all_passed = False
        elif init_type == "via_fc3_ctl":
            if check_imports_fc3_ctl(file_path):
                print(f"[OK] {file_rel} - via fc3_ctl import")
            else:
                print(f"[FAIL] {file_rel} - does not import fc3_ctl")
                all_passed = False
    
    print()
    print("=" * 70)
    if all_passed:
        print("[OK] All files have DPI awareness initialization")
        return 0
    else:
        print("[FAIL] Some files are missing DPI awareness initialization")
        return 1

if __name__ == "__main__":
    sys.exit(main())