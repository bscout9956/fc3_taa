import ctypes
import mmap
import struct
import time
from ctypes import wintypes

import sys
pid = int(sys.argv[1]) if len(sys.argv) > 1 else 26080
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.VirtualQueryEx.restype = ctypes.c_size_t
k.VirtualQueryEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
class MBI(ctypes.Structure):
    _fields_ = [('BaseAddress', ctypes.c_ulonglong), ('AllocationBase', ctypes.c_ulonglong), ('AllocationProtect', wintypes.DWORD), ('PartitionId', wintypes.WORD), ('RegionSize', ctypes.c_ulonglong), ('State', wintypes.DWORD), ('Protect', wintypes.DWORD), ('Type', wintypes.DWORD)]

m = mmap.mmap(-1, 1024, tagname=r'Local\FC3TAA_Cam')
vals = struct.unpack_from('<16f', m[:], 8)
m.close()
patterns = {
    'matrix13': struct.pack('<13f', *vals[:13]),
    'full16': struct.pack('<16f', *vals),
}
h = k.OpenProcess(0x0010 | 0x0400, False, pid)
found = {name: [] for name in patterns}
addr = 0
buf = ctypes.create_string_buffer(4 * 1024 * 1024)
t0 = time.time()
while addr < 0x7fffffffffff:
    mbi = MBI()
    if not k.VirtualQueryEx(h, ctypes.c_void_p(addr), ctypes.byref(mbi), ctypes.sizeof(mbi)):
        break
    base = mbi.BaseAddress
    size = mbi.RegionSize
    if mbi.State == 0x1000 and (mbi.Protect & 0xEE) and not (mbi.Protect & 0x100):
        pos = 0
        while pos < size:
            chunk = min(len(buf), size - pos)
            got = ctypes.c_size_t()
            if k.ReadProcessMemory(h, ctypes.c_void_p(base + pos), buf, chunk, ctypes.byref(got)) and got.value:
                data = bytes(buf[:got.value])
                for name, pattern in patterns.items():
                    start = 0
                    while True:
                        i = data.find(pattern, start)
                        if i < 0:
                            break
                        found[name].append(base + pos + i)
                        start = i + 1
            pos += chunk
    addr = base + size
    if addr == 0:
        break
print('vals', vals)
print('seconds', time.time() - t0)
for name, addresses in found.items():
    print(name, len(addresses))
    print('\n'.join(hex(a) for a in addresses))
k.CloseHandle(h)
