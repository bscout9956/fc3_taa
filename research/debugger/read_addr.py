import ctypes
import struct
import sys
from ctypes import wintypes

k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
pid = int(sys.argv[1])
addr = int(sys.argv[2], 0)
h = k.OpenProcess(0x0010 | 0x0400, False, pid)
if not h:
    raise OSError(ctypes.get_last_error())
buf = ctypes.create_string_buffer(12)
got = ctypes.c_size_t()
if not k.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, 12, ctypes.byref(got)):
    raise OSError(ctypes.get_last_error())
print(f'pid={pid} addr=0x{addr:x} bytes={got.value} xyz={struct.unpack("<3f", buf.raw[:12])}')
k.CloseHandle(h)
