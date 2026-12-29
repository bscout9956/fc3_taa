import ctypes
import struct
from ctypes import wintypes

pid = 26080
base = 0x5bab0000
old_addresses = [0x1011ab60, 0x11b0d050, 0x11b0d118, 0x11b36810, 0x12080630, 0x120806b0, 0x124c0f08, 0x124c1968, 0x124c1b68, 0x1256d468]
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
h = k.OpenProcess(0x0010 | 0x0400, False, pid)
for old in old_addresses:
    addr = base + (old - 0x10000000)
    buf = ctypes.create_string_buffer(12)
    got = ctypes.c_size_t()
    ok = k.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, 12, ctypes.byref(got))
    if ok:
        print(f'old=0x{old:x} new=0x{addr:x} xyz={struct.unpack("<3f", buf.raw[:12])}')
    else:
        print(f'old=0x{old:x} new=0x{addr:x} read failed error={ctypes.get_last_error()}')
k.CloseHandle(h)
