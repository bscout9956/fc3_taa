"""Read and write the proxy's runtime knob section, `Local\\FC3TAA_Cfg`.

The HUD is the documented way to change these, but the section is a plain named
file mapping. ctypes gotcha: `CreateFileMappingW` needs a valid `flProtect`
(PAGE_READWRITE = 0x04, not the access mask 0x06) and `OpenFileMappingW` needs
FILE_MAP_WRITE|FILE_MAP_READ = 0x06; an invalid protect value returns NULL with
no useful error.

Layout (src/cfg.rs): MAGIC=0, FLAGS_A=4 (u32 bitfield),
SHOWDEPTH=12 (f32 bits), HW=20, DT=24, POSW=28 (f32 bits), JPAT=32 (u32:
0=rook, 1=halton), SHARPEN_AMT=88 (f32 bits), LOGBUDGET=56, COUNTER_GEN=80.
FLAGS_A bits: B_TAA=1, B_CAM=256, B_JITTER=1024, B_CYCLIC=131072,
B_CRASHLOG=1048576, B_SHARPEN=268435456.

Usage:
  cfg_set.py show
  cfg_set.py setbits <hex-or-dec>     # OR these bits into FLAGS_A
  cfg_set.py clrbits <hex-or-dec>     # clear these bits from FLAGS_A
  cfg_set.py showdepth <n>            # SHOWDEPTH mode as a float
  cfg_set.py motiondebug <off|vectors|source|history>
  cfg_set.py jpat <rook|halton|0|1>   # jitter pattern
  cfg_set.py sharpen <0|1> [amount]   # post-resolve sharpen (0 = off, default)
  cfg_set.py skygeom <0|1>            # accept sky-onto-geometry taps (1 = on, default)
  cfg_set.py foliagevec <0|1>        # wind-foliage vector replay (0 = off, default; legacy alias palmvec)
  cfg_set.py motionvec <0|1>          # motion-vector stage (0 = off, default)
  cfg_set.py mvrad <px>               # motion-vector search radius (default 3)
"""
import ctypes
import struct
import sys

SHM_NAME = "Local\\FC3TAA_Cfg"
SHM_SIZE = 1024
OFF_MAGIC = 0
OFF_FLAGS_A = 4
OFF_SHOWDEPTH = 12
OFF_JPAT = 32
OFF_SKYGEOM = 36
OFF_MOTIONVEC = 40
OFF_MVRAD = 44
OFF_SHARPEN_AMT = 88
OFF_MOTION_DEBUG = 92
MOTION_DEBUG_MODES = ("off", "vectors", "source", "history")
B_SHARPEN = 1 << 28
B_FOLIAGE_VECTORS = 1 << 29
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
        hw = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + 20))[0]
        dt = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + 24))[0]
        posw = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + 28))[0]
        skygeom = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + OFF_SKYGEOM))[0]
        motionvec = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + OFF_MOTIONVEC))[0]
        mvrad = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + OFF_MVRAD))[0]
        jpat = words[OFF_JPAT // 4]
        sharpen_amt = struct.unpack_from("<f", (ctypes.c_char * 4).from_address(p + OFF_SHARPEN_AMT))[0]
        print(f"FLAGS_A={flags:#06x} SHOWDEPTH={showdepth} HW={hw} DT={dt} POSW={posw} "
              f"JPAT={'halton' if jpat == 1 else 'rook'} LOGBUDGET={words[56 // 4]} "
              f"SKYGEOM={skygeom} MOTIONVEC={motionvec} MVRAD={mvrad} "
              f"SHARPEN={bool(flags & B_SHARPEN)} FOLIAGEVEC={bool(flags & B_FOLIAGE_VECTORS)} "
              f"SHARPEN_AMT={sharpen_amt}")
        names = {1: "TAA", 256: "CAM", 1024: "JITTER", 131072: "CYCLIC", 1048576: "CRASHLOG",
                 B_SHARPEN: "SHARPEN", B_FOLIAGE_VECTORS: "FOLIAGEVEC"}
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
    if cmd == "motiondebug":
        mode = sys.argv[2].lower() if len(sys.argv) == 3 else ""
        if mode not in MOTION_DEBUG_MODES:
            print("usage: cfg_set.py motiondebug <off|vectors|source|history>")
            return 1
        words[OFF_MOTION_DEBUG // 4] = MOTION_DEBUG_MODES.index(mode)
        if mode != "off":
            words[OFF_SHOWDEPTH // 4] = 0
        print(f"motion debug: {mode}")
        return 0
    if cmd == "showdepth":
        val = float(sys.argv[2])
        ctypes.memmove(p + OFF_SHOWDEPTH, struct.pack("<f", val), 4)
        print(f"SHOWDEPTH={val}")
        return 0
    if cmd == "skygeom":
        val = float(sys.argv[2])
        ctypes.memmove(p + OFF_SKYGEOM, struct.pack("<f", val), 4)
        print(f"SKYGEOM={val}")
        return 0
    if cmd == "motionvec":
        val = float(sys.argv[2])
        ctypes.memmove(p + OFF_MOTIONVEC, struct.pack("<f", val), 4)
        print(f"MOTIONVEC={val}")
        return 0
    if cmd == "mvrad":
        val = float(sys.argv[2])
        ctypes.memmove(p + OFF_MVRAD, struct.pack("<f", val), 4)
        print(f"MVRAD={val}")
        return 0
    if cmd == "jpat":
        arg = sys.argv[2].strip().lower()
        val = {"rook": 0, "0": 0, "halton": 1, "1": 1}.get(arg)
        if val is None:
            print(f"unknown jpat {arg!r} - use rook|halton|0|1")
            return 1
        words[OFF_JPAT // 4] = val
        print(f"JPAT={'halton' if val else 'rook'}")
        return 0
    if cmd == "sharpen":
        arg = sys.argv[2].strip().lower()
        val = {"0": 0, "1": 1}.get(arg)
        if val is None:
            print(f"unknown sharpen {arg!r} - use 0|1")
            return 1
        if val:
            words[OFF_FLAGS_A // 4] |= B_SHARPEN
        else:
            words[OFF_FLAGS_A // 4] &= ~B_SHARPEN
        out = f"SHARPEN={'on' if val else 'off'}"
        if len(sys.argv) > 3:
            amt = max(0.0, min(1.0, float(sys.argv[3])))
            ctypes.memmove(p + OFF_SHARPEN_AMT, struct.pack("<f", amt), 4)
            out += f" SHARPEN_AMT={amt}"
        print(out)
        return 0
    if cmd in ("foliagevec", "palmvec"):
        arg = sys.argv[2].strip().lower()
        val = {"0": 0, "1": 1}.get(arg)
        if val is None:
            print(f"unknown foliagevec {arg!r} - use 0|1")
            return 1
        if val:
            words[OFF_FLAGS_A // 4] |= B_FOLIAGE_VECTORS
        else:
            words[OFF_FLAGS_A // 4] &= ~B_FOLIAGE_VECTORS
        print(f"FOLIAGEVEC={'on' if val else 'off'}")
        return 0
    print(__doc__)
    return 1


if __name__ == "__main__":
    sys.exit(main())
