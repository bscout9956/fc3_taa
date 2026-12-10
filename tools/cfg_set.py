"""Read and write the proxy's runtime knob section, `Local\\FC3TAA_Cfg`.

The HUD is the documented way to change these, but the section is a plain named
file mapping and writing it from outside works once the ctypes signatures are
right: `CreateFileMappingW` needs a valid `flProtect` (PAGE_READWRITE = 0x04,
not the read/write *access* mask 0x06) and `OpenFileMappingW` needs
FILE_MAP_WRITE|FILE_MAP_READ = 0x06. An invalid protect value makes the call
return NULL with no useful error, which is what made external writes look
impossible earlier.

Layout (taaproxy/src/cfg.rs): MAGIC=0, FLAGS_A=4 (u32 bitfield),
SHOWDEPTH=12 (f32 bits), DIAG=16, HW=20, DT=24, POSW=28, M11SIGN=32.
FLAGS_A bits: B_TAA=1, B_PASS=2, B_BLIT=4, B_RB=8, B_RAWDEPTH=16,
B_CLEARDEPTH=32, B_HISTCOPY=64, B_NOSTATE=128, B_CAM=256, B_CAMSEL=512,
B_JITTER=1024, B_CAMPROV=2048, B_VERBOSE=4096, B_DUMP=8192, B_CBREAD=16384,
B_CBCAN=32768, B_DUMPGATE=65536.

Usage:
  cfg_set.py show
  cfg_set.py setbits <hex-or-dec>     # OR these bits into FLAGS_A
  cfg_set.py clrbits <hex-or-dec>     # clear these bits from FLAGS_A
  cfg_set.py showdepth <n>            # SHOWDEPTH mode as a float
"""
import ctypes
import struct
import sys

SHM_NAME = "Local\\FC3TAA_Cfg"
SHM_SIZE = 1024
OFF_MAGIC = 0
OFF_FLAGS_A = 4
OFF_SHOWDEPTH = 12
MAGIC = 0x46434366


def main() -> int:
    k32 = ctypes.windll.kernel32
    k32.OpenFileMappingW.restype = ctypes.c_void_p
    k32.OpenFileMappingW.argtypes = [ctypes.c_uint32, ctypes.c_bool, ctypes.c_wchar_p]
    k32.MapViewOfFile.restype = ctypes.c_void_p
    k32.MapViewOfFile.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32,
                                  ctypes.c_uint32, ctypes.c_size_t]
    k32.GetLastError.restype = ctypes.c_uint32
    h = k32.OpenFileMappingW(0x06, False, SHM_NAME)
    if not h:
        print(f"cannot open {SHM_NAME} (err={k32.GetLastError()}) - is the game running?")
        return 1
    p = k32.MapViewOfFile(h, 0x06, 0, 0, SHM_SIZE)
    if not p:
        print(f"cannot map (err={k32.GetLastError()})")
        return 1
    words = ctypes.cast(p, ctypes.POINTER(ctypes.c_uint32))
    if words[OFF_MAGIC // 4] != MAGIC:
        print(f"magic mismatch: {words[OFF_MAGIC // 4]:#x} != {MAGIC:#x} - wrong section")
        return 1

    cmd = sys.argv[1] if len(sys.argv) > 1 else "show"
    if cmd == "show":
        flags = words[OFF_FLAGS_A // 4]
        showdepth = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + OFF_SHOWDEPTH))[0]
        print(f"FLAGS_A={flags:#06x} SHOWDEPTH={showdepth}")
        names = {1: "TAA", 2: "PASS", 4: "BLIT", 8: "RB", 16: "RAWDEPTH", 32: "CLEARDEPTH",
                 64: "HISTCOPY", 128: "NOSTATE", 256: "CAM", 512: "CAMSEL", 1024: "JITTER",
                 2048: "CAMPROV", 4096: "VERBOSE", 8192: "DUMP", 16384: "CBREAD",
                 32768: "CBCAN", 65536: "DUMPGATE"}
        on = [n for b, n in names.items() if flags & b]
        print("set:", ", ".join(on) if on else "(none)")
        return 0
    if cmd == "setbits":
        bits = int(sys.argv[2], 0)
        words[OFF_FLAGS_A // 4] |= bits
        print(f"FLAGS_A={words[OFF_FLAGS_A // 4]:#06x}")
        return 0
    if cmd == "clrbits":
        bits = int(sys.argv[2], 0)
        words[OFF_FLAGS_A // 4] &= ~bits
        print(f"FLAGS_A={words[OFF_FLAGS_A // 4]:#06x}")
        return 0
    if cmd == "showdepth":
        val = float(sys.argv[2])
        ctypes.memmove(p + OFF_SHOWDEPTH, struct.pack("<f", val), 4)
        print(f"SHOWDEPTH={val}")
        return 0
    print(__doc__)
    return 1


if __name__ == "__main__":
    sys.exit(main())