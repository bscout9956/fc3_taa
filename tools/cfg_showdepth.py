r"""Flip FC3_TAA's SHOWDEPTH word live, without restarting the game.

The proxy keeps its diagnostics in a named file mapping (Local\FC3TAA_Cfg) that both
proxy images read every frame, so writing the word from outside the process changes
what reaches the screen mid-run. Used to see the real game frame (SHOWDEPTH=0) to
confirm a world is loaded, then put the debug mask back (SHOWDEPTH=2).

Usage: cfg_showdepth.py <value>   e.g. 0 or 2
"""
import ctypes
import struct
import sys

kernel32 = ctypes.windll.kernel32
# Without these the handle/view pointer is truncated to c_int and the open fails:
# OpenFileMappingW needs FILE_MAP_WRITE|FILE_MAP_READ = 0x06 (access 0 returns
# NULL), and MapViewOfFile's return is a 64-bit address. See cfg_set.py.
kernel32.OpenFileMappingW.restype = ctypes.c_void_p
kernel32.OpenFileMappingW.argtypes = [ctypes.c_uint32, ctypes.c_bool, ctypes.c_wchar_p]
kernel32.MapViewOfFile.restype = ctypes.c_void_p
kernel32.MapViewOfFile.argtypes = [ctypes.c_void_p, ctypes.c_uint32,
                                   ctypes.c_uint32, ctypes.c_uint32, ctypes.c_ssize_t]
kernel32.UnmapViewOfFile.restype = ctypes.c_bool
kernel32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
kernel32.GetLastError.restype = ctypes.c_uint32

MAGIC = 0x46434366
OFF_MAGIC = 0
OFF_SHOWDEPTH = 12
SIZE = 1024
FILE_MAP_READ = 0x4
FILE_MAP_WRITE = 0x2


def main() -> int:
    value = float(sys.argv[1])
    h = kernel32.OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, False, "Local\\FC3TAA_Cfg")
    if not h:
        print(f"OpenFileMapping failed err={kernel32.GetLastError()}")
        return 1
    p = kernel32.MapViewOfFile(h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SIZE)
    if not p:
        print(f"MapViewOfFile failed err={kernel32.GetLastError()}")
        return 1
    buf = (ctypes.c_ubyte * SIZE).from_address(p)
    magic = struct.unpack_from("<I", buf, OFF_MAGIC)[0]
    before = struct.unpack_from("<f", buf, OFF_SHOWDEPTH)[0]
    if magic != MAGIC:
        struct.pack_into("<I", buf, OFF_MAGIC, MAGIC)
    struct.pack_into("<f", buf, OFF_SHOWDEPTH, value)
    after = struct.unpack_from("<f", buf, OFF_SHOWDEPTH)[0]
    print(f"magic={magic:#x} showdepth {before} -> {after}")
    kernel32.UnmapViewOfFile(p)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())