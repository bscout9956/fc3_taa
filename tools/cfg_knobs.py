"""Set FC3 proxy diagnostics in the live settings section without restarting.

The launcher clears FC3_TAA_* and moves every diagnostic into the shared section
(Local\FC3TAA_Cfg), which both proxy images read every frame. This writes those
words from outside the process so a clean run can be instrumented mid-flight.

Usage: cfg_knobs.py [--flags N] [--showdepth F] [--frames a,b,c]
Prints each word before and after. --flags ORs into the existing flag word.
"""
import ctypes
import struct
import sys

kernel32 = ctypes.windll.kernel32

MAGIC = 0x46434366
OFF_MAGIC = 0
OFF_FLAGS_A = 4
OFF_SHOWDEPTH = 12
OFF_RBFRAMES_N = 84
OFF_RBFRAMES = 88
SIZE = 1024
FILE_MAP_READ = 0x4
FILE_MAP_WRITE = 0x2


def open_section():
    h = kernel32.OpenFileMappingW(0, False, "Local\\FC3TAA_Cfg")
    how = "open"
    if not h:
        h = kernel32.CreateFileMappingW(0, 0, 0x4, 0, SIZE, "Local\\FC3TAA_Cfg")
        how = "create"
    if not h:
        raise SystemExit(f"mapping unavailable err={kernel32.GetLastError()}")
    p = kernel32.MapViewOfFile(h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SIZE)
    if not p:
        raise SystemExit(f"map unavailable err={kernel32.GetLastError()}")
    return (ctypes.c_ubyte * SIZE).from_address(p), how


def main() -> int:
    flags_or = None
    showdepth = None
    frames = None
    i = 0
    while i < len(sys.argv):
        if sys.argv[i] == "--flags":
            flags_or = int(sys.argv[i + 1], 0); i += 2
        elif sys.argv[i] == "--showdepth":
            showdepth = float(sys.argv[i + 1]); i += 2
        elif sys.argv[i] == "--frames":
            frames = [int(x) for x in sys.argv[i + 1].split(",")]; i += 2
        else:
            i += 1

    buf, how = open_section()
    magic = struct.unpack_from("<I", buf, OFF_MAGIC)[0]
    if magic != MAGIC:
        print(f"warning: magic={magic:#x}, writing it")
        struct.pack_into("<I", buf, OFF_MAGIC, MAGIC)

    if flags_or is not None:
        cur = struct.unpack_from("<I", buf, OFF_FLAGS_A)[0]
        struct.pack_into("<I", buf, OFF_FLAGS_A, cur | flags_or)
        print(f"flags {cur:#x} -> {cur | flags_or:#x}")
    if showdepth is not None:
        cur = struct.unpack_from("<f", buf, OFF_SHOWDEPTH)[0]
        struct.pack_into("<f", buf, OFF_SHOWDEPTH, showdepth)
        print(f"showdepth {cur} -> {showdepth}")
    if frames:
        n = len(frames)
        struct.pack_into("<I", buf, OFF_RBFRAMES_N, n)
        for k, f in enumerate(frames[:6]):
            struct.pack_into("<I", buf, OFF_RBFRAMES + k * 4, f)
        print(f"rbframes -> {frames}")
    print(f"section={how} magic={magic:#x}")
    kernel32.UnmapViewOfFile(ctypes.cast(ctypes.addressof(buf), ctypes.c_void_p))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())