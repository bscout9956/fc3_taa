r"""Read and set the runtime TAA pause from outside the game.

    taa_toggle.py get
    taa_toggle.py on
    taa_toggle.py off

The pause lives in the shared section camera.rs maps as `Local\FC3TAA_Cam`, at
OFF_TAA_OFF = 128, precisely so the two DLL images agree on it. Anything in the same
session can open that section by name, which makes the toggle scriptable: an
experiment that interleaves on/off/on/off can beat scene drift, where one long burst
per condition cannot.

This writes the flag directly, so it does NOT produce the `taa: runtime toggle` log
line -- that is emitted by the key path in taa.rs. Confirm the state by reading it
back here, and confirm the effect on the image, not in the log.
"""

import ctypes
import sys

PAGE_READWRITE = 0x0004 | 0x0020  # FILE_MAP_WRITE | FILE_MAP_READ are for MapViewOfFile
FILE_MAP_READ = 0x0004
FILE_MAP_WRITE = 0x0002
SHM_NAME = "Local\\FC3TAA_Cam"
OFF_TAA_OFF = 128

k32 = ctypes.windll.kernel32
# HANDLE is 64-bit; without these the default c_int return truncates the handle and
# MapViewOfFile then fails on a value that was never a real handle.
k32.CreateFileMappingW.restype = ctypes.c_void_p
k32.CreateFileMappingW.argtypes = [
    ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32,
    ctypes.c_uint32, ctypes.c_uint32, ctypes.c_wchar_p,
]
k32.MapViewOfFile.restype = ctypes.c_void_p
k32.MapViewOfFile.argtypes = [
    ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_size_t,
]

INVALID_HANDLE = ctypes.c_void_p(-1).value


class Section:
    def __init__(self):
        self.h = k32.CreateFileMappingW(INVALID_HANDLE, None, 0x04, 0, 4096, SHM_NAME)
        if not self.h:
            raise SystemExit(
                f"cannot open {SHM_NAME} (err={ctypes.get_last_error()}) — "
                "is the game running with the proxy loaded?"
            )
        self.p = k32.MapViewOfFile(self.h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 4096)
        if not self.p:
            raise SystemExit(f"MapViewOfFile failed (err={ctypes.get_last_error()})")
        self.view = ctypes.cast(self.p, ctypes.POINTER(ctypes.c_uint32))

    def get(self) -> bool:
        return bool(self.view[OFF_TAA_OFF // 4])

    def set(self, paused: bool) -> None:
        self.view[OFF_TAA_OFF // 4] = 1 if paused else 0


def main() -> int:
    cmd = sys.argv[1] if len(sys.argv) > 1 else "get"
    s = Section()
    if cmd == "get":
        print("TAA", "OFF (paused)" if s.get() else "ON")
    elif cmd == "off":
        s.set(True)
        print("TAA -> OFF (paused)", "readback:", s.get())
    elif cmd == "on":
        s.set(False)
        print("TAA -> ON", "readback:", s.get())
    else:
        raise SystemExit(f"unknown command {cmd!r}; want get|on|off")
    return 0


if __name__ == "__main__":
    sys.exit(main())