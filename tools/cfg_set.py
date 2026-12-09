r"""Read and set the shared TAA settings section from outside the game.

    cfg_set.py get                      # dump every setting the audit cares about
    cfg_set.py flag taa on              # B_TAA
    cfg_set.py flag jitter off
    cfg_set.py flag histcopy on
    cfg_set.py f32 hw 0.9               # history weight
    cfg_set.py f32 dt 0.2               # depth-reject threshold
    cfg_set.py f32 showdepth 5          # SHOWDEPTH diagnostic mode
    cfg_set.py f32 posw 0.2

The settings live in `Local\FC3TAA_Cfg` (cfg.rs SHM_NAME), 32-bit words at the
offsets defined in cfg.rs; floats are stored as bit patterns. Both proxy images
read these words every frame, so a write here takes effect immediately -- the same
trick taa_toggle.py uses for the pause flag in `Local\FC3TAA_Cam`.

Caveat: writes from here do NOT produce the `cfg: ...` log lines the HUD setters
emit, so a log captured during a run will not show them. Label captures with the
commands you ran.
"""

import ctypes
import struct
import sys

FILE_MAP_READ = 0x0004
FILE_MAP_WRITE = 0x0002
SHM_NAME = "Local\\FC3TAA_Cfg"
SHM_SIZE = 1024

# Byte offsets (cfg.rs).
OFF_MAGIC = 0
OFF_FLAGS_A = 4
OFF_SHOWDEPTH = 12
OFF_DIAG = 16
OFF_HW = 20
OFF_DT = 24
OFF_POSW = 28
OFF_M11SIGN = 32
MAGIC = 0x46434366

# FLAGS_A bits (cfg.rs:94-110).
FLAGS = {
    "taa": 1 << 0,
    "pass": 1 << 1,
    "blit": 1 << 2,
    "rb": 1 << 3,
    "rawdepth": 1 << 4,
    "cleardepth": 1 << 5,
    "histcopy": 1 << 6,
    "nostate": 1 << 7,
    "cam": 1 << 8,
    "camsel": 1 << 9,
    "jitter": 1 << 10,
    "camprov": 1 << 11,
    "verbose": 1 << 12,
    "dump": 1 << 13,
    "cbread": 1 << 14,
    "cbcan": 1 << 15,
    "dumpgate": 1 << 16,
}

DIAG_NAMES = {0: "off", 1: "const", 2: "pass", 3: "vb"}

k32 = ctypes.windll.kernel32
k32.CreateFileMappingW.restype = ctypes.c_void_p
k32.CreateFileMappingW.argtypes = [
    ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32,
    ctypes.c_uint32, ctypes.c_uint32, ctypes.c_wchar_p,
]
k32.MapViewOfFile.restype = ctypes.c_void_p
k32.MapViewOfFile.argtypes = [
    ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_size_t,
]
INVALID_HANDLE = ctypes.c_void_p(-1).value


class Section:
    def __init__(self):
        self.h = k32.CreateFileMappingW(INVALID_HANDLE, None, 0x04, 0, SHM_SIZE, SHM_NAME)
        if not self.h:
            raise SystemExit(
                f"cannot open {SHM_NAME} (err={ctypes.get_last_error()}) -- "
                "is the game running with the proxy loaded?"
            )
        self.p = k32.MapViewOfFile(self.h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SHM_SIZE)
        if not self.p:
            raise SystemExit(f"MapViewOfFile failed (err={ctypes.get_last_error()})")
        self.view = ctypes.cast(self.p, ctypes.POINTER(ctypes.c_uint32))

    def word(self, byte_off):
        return self.view[byte_off // 4]

    def set_word(self, byte_off, v):
        self.view[byte_off // 4] = v & 0xFFFFFFFF

    def f32(self, byte_off):
        return struct.unpack("<f", struct.pack("<I", self.word(byte_off)))[0]

    def set_f32(self, byte_off, v):
        self.set_word(byte_off, struct.unpack("<I", struct.pack("<f", v))[0])


def main(argv):
    if not argv:
        raise SystemExit(__doc__)
    s = Section()
    cmd = argv[0]

    if cmd == "get":
        magic = s.word(OFF_MAGIC)
        print(f"magic={'OK' if magic == MAGIC else hex(magic)}")
        flags = s.word(OFF_FLAGS_A)
        on = [n for n, b in FLAGS.items() if flags & b]
        print(f"flags on: {' '.join(on) if on else '(none)'}")
        print(f"showdepth={s.f32(OFF_SHOWDEPTH):g}")
        print(f"diag={DIAG_NAMES.get(s.word(OFF_DIAG), '?')}")
        print(f"hw={s.f32(OFF_HW):g}")
        print(f"dt={s.f32(OFF_DT):g}")
        print(f"posw={s.f32(OFF_POSW):g}")
        print(f"m11sign={s.f32(OFF_M11SIGN):g}")
        return 0

    if len(argv) != 3:
        raise SystemExit(__doc__)
    kind, name, val = argv

    if kind == "flag":
        if name not in FLAGS:
            raise SystemExit(f"unknown flag {name!r}; want one of {sorted(FLAGS)}")
        bit = FLAGS[name]
        flags = s.word(OFF_FLAGS_A)
        on = val.lower() in ("1", "on", "true")
        s.set_word(OFF_FLAGS_A, (flags | bit) if on else (flags & ~bit))
        now = bool(s.word(OFF_FLAGS_A) & bit)
        print(f"flag {name} -> {'on' if now else 'off'} (readback {'OK' if now == on else 'MISMATCH'})")
        return 0

    if kind == "f32":
        offsets = {"showdepth": OFF_SHOWDEPTH, "hw": OFF_HW, "dt": OFF_DT,
                   "posw": OFF_POSW, "m11sign": OFF_M11SIGN}
        if name not in offsets:
            raise SystemExit(f"unknown f32 {name!r}; want one of {sorted(offsets)}")
        v = float(val)
        if name == "hw":
            v = max(0.0, min(1.0, v))
        s.set_f32(offsets[name], v)
        print(f"{name} -> {s.f32(offsets[name]):g} (readback {'OK' if abs(s.f32(offsets[name]) - v) < 1e-6 else 'MISMATCH'})")
        return 0

    raise SystemExit(f"unknown command {kind!r}; want get|flag|f32")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))