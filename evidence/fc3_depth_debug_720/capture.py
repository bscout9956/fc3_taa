"""Capture the presented FC3 window while switching Depth Debug at a fixed pose."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import json
from pathlib import Path
import subprocess
import sys
import time

from PIL import ImageGrab

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from fc3_ctl import focus, is_focused


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("pid", type=int)
    parser.add_argument("output", type=Path)
    parser.add_argument("--compare-ranges", action="store_true")
    parser.add_argument("--snapshot", help="Capture the current window without changing settings")
    args = parser.parse_args()
    hwnd = focus(args.pid)
    if not hwnd:
        raise RuntimeError("FC3 is not in the foreground")
    geometry = json.loads(subprocess.check_output([
        sys.executable, str(Path(__file__).resolve().parents[2] / "tools/fc3_ctl.py"),
        "geometry", str(args.pid),
    ]))
    x, y = geometry["client_origin_px"]
    width, height = geometry["client_px"]
    args.output.mkdir(parents=True, exist_ok=True)
    if args.snapshot:
        save(hwnd, x, y, width, height, args.output / f"{args.snapshot}.png")
        return

    kernel32 = c.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenFileMappingW.argtypes = [w.DWORD, w.BOOL, w.LPCWSTR]
    kernel32.OpenFileMappingW.restype = w.HANDLE
    kernel32.MapViewOfFile.argtypes = [w.HANDLE, w.DWORD, w.DWORD, w.DWORD, c.c_size_t]
    kernel32.MapViewOfFile.restype = c.c_void_p
    kernel32.UnmapViewOfFile.argtypes = [c.c_void_p]
    kernel32.CloseHandle.argtypes = [w.HANDLE]
    access = 0x0006  # FILE_MAP_READ | FILE_MAP_WRITE
    mapping = kernel32.OpenFileMappingW(access, False, "Local\\FC3TAA_Cfg")
    if not mapping:
        raise c.WinError(c.get_last_error())
    try:
        view = kernel32.MapViewOfFile(mapping, access, 0, 0, 88)
        if not view:
            raise c.WinError(c.get_last_error())
        showdepth = c.c_float.from_address(view + 12)
        depth_range = c.c_float.from_address(view + 84)
        previous = showdepth.value
        previous_range = depth_range.value
        try:
            modes = [(0, "scene", None), (1, "raw", None), (4, "linearized", None)]
            if args.compare_ranges:
                if previous_range != 24.0:
                    raise RuntimeError(f"Expected a fresh 24-unit default, got {previous_range}")
                modes.append((4, "linearized-200", 200.0))
            for mode, label, value in modes:
                if value is not None:
                    depth_range.value = value
                showdepth.value = mode
                time.sleep(1.8)
                save(hwnd, x, y, width, height, args.output / f"{label}.png")
        finally:
            showdepth.value = previous
            if args.compare_ranges:
                depth_range.value = previous_range
            kernel32.UnmapViewOfFile(view)
    finally:
        kernel32.CloseHandle(mapping)


def save(hwnd, x, y, width, height, path):
    if not is_focused(hwnd):
        raise RuntimeError("FC3 lost the foreground")
    image = ImageGrab.grab(window=hwnd).convert("RGB")
    if image.getbbox() is None:
        image = ImageGrab.grab(bbox=(x, y, x + width, y + height)).convert("RGB")
    image.save(path)
    print(path.stem, image.size, image.getpixel((image.width // 2, image.height // 2)), flush=True)


if __name__ == "__main__":
    main()
