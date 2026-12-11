r"""Set FC3 proxy diagnostics in the live settings section without restarting.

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
OFF_HW = 20
OFF_RBFRAMES_N = 84
OFF_RBFRAMES = 88
SIZE = 1024
FILE_MAP_READ = 0x4
FILE_MAP_WRITE = 0x2


def open_section():
    # OpenFileMappingW needs FILE_MAP_WRITE|FILE_MAP_READ = 0x06, not 0 (which
    # returns NULL); restypes must be set or the 64-bit view pointer truncates.
    # Same pattern cfg_set.py documents.
    kernel32.OpenFileMappingW.restype = ctypes.c_void_p
    kernel32.OpenFileMappingW.argtypes = [ctypes.c_uint32, ctypes.c_bool, ctypes.c_wchar_p]
    kernel32.CreateFileMappingW.restype = ctypes.c_void_p
    kernel32.CreateFileMappingW.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32,
                                            ctypes.c_uint32, ctypes.c_uint32, ctypes.c_wchar_p]
    kernel32.MapViewOfFile.restype = ctypes.c_void_p
    kernel32.MapViewOfFile.argtypes = [ctypes.c_void_p, ctypes.c_uint32,
                                       ctypes.c_uint32, ctypes.c_uint32, ctypes.c_ssize_t]
    kernel32.UnmapViewOfFile.restype = ctypes.c_bool
    kernel32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
    kernel32.GetLastError.restype = ctypes.c_uint32
    h = kernel32.OpenFileMappingW(FILE_MAP_READ | FILE_MAP_WRITE, False, "Local\\FC3TAA_Cfg")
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
    hw = None
    show = False
    i = 0
    while i < len(sys.argv):
        if sys.argv[i] == "--flags":
            flags_or = int(sys.argv[i + 1], 0); i += 2
        elif sys.argv[i] == "--showdepth":
            showdepth = float(sys.argv[i + 1]); i += 2
        elif sys.argv[i] == "--hw":
            hw = float(sys.argv[i + 1]); i += 2
        elif sys.argv[i] == "--show":
            show = True; i += 1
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
    if hw is not None:
        cur = struct.unpack_from("<f", buf, OFF_HW)[0]
        struct.pack_into("<f", buf, OFF_HW, hw)
        print(f"hw {cur} -> {hw}")
    if show:
        flags = struct.unpack_from("<I", buf, OFF_FLAGS_A)[0]
        sd = struct.unpack_from("<f", buf, OFF_SHOWDEPTH)[0]
        h = struct.unpack_from("<f", buf, OFF_HW)[0]
        print(f"FLAGS_A={flags:#06x} SHOWDEPTH={sd} HW={h}")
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