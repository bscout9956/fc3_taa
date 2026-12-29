import ctypes
import mmap
import struct
import sys
import time
from ctypes import wintypes

pid = int(sys.argv[1])
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.VirtualQueryEx.restype = ctypes.c_size_t
k.VirtualQueryEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
k.CloseHandle.argtypes = [ctypes.c_void_p]

class MBI(ctypes.Structure):
    _fields_ = [('BaseAddress', ctypes.c_ulonglong), ('AllocationBase', ctypes.c_ulonglong), ('AllocationProtect', wintypes.DWORD), ('PartitionId', wintypes.WORD), ('RegionSize', ctypes.c_ulonglong), ('State', wintypes.DWORD), ('Protect', wintypes.DWORD), ('Type', wintypes.DWORD)]

h = k.OpenProcess(0x0010 | 0x0400, False, pid)
m = mmap.mmap(-1, 1024, tagname=r'Local\FC3TAA_Cam')
b = m[:]
m.close()
vals = struct.unpack_from('<16f', b, 8)
pos_pattern = struct.pack('<3f', -vals[10], -vals[11], -vals[12])
print('pid', pid, 'published pos', vals[13:16])

candidates = []
addr = 0
buf = ctypes.create_string_buffer(4 * 1024 * 1024 + 16)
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
            chunk = min(len(buf) - 16, size - pos)
            got = ctypes.c_size_t()
            if k.ReadProcessMemory(h, ctypes.c_void_p(base + pos), buf, chunk + 16, ctypes.byref(got)) and got.value:
                data = bytes(buf[:got.value])
                start = 0
                while True:
                    i = data.find(pos_pattern, start)
                    if i < 0:
                        break
                    pos_addr = base + pos + i
                    buffer_addr = pos_addr - 12
                    if buffer_addr >= 0 and (buffer_addr & 0xfff) == 0:
                        candidates.append((buffer_addr, pos_addr))
                    start = i + 1
            pos += chunk
    addr = base + size
    if addr == 0:
        break

print('seconds', time.time() - t0, 'page-aligned candidates', len(candidates))
for buffer_addr, pos_addr in candidates:
    raw = ctypes.create_string_buffer(624)
    got = ctypes.c_size_t()
    if not k.ReadProcessMemory(h, ctypes.c_void_p(buffer_addr), raw, 624, ctypes.byref(got)):
        print('read failed', hex(buffer_addr), ctypes.get_last_error())
        continue
    f = struct.unpack_from('<156f', raw.raw)
    mbi = MBI()
    region_size = 0
    if k.VirtualQueryEx(h, ctypes.c_void_p(buffer_addr), ctypes.byref(mbi), ctypes.sizeof(mbi)):
        region_size = mbi.RegionSize
    print('buffer=0x%x pos=0x%x region=0x%x len_floats=%d' % (buffer_addr, pos_addr, region_size, len(f)))
    print('  matrix=', f[:16])
    print('  pos=', f[152:155], 'w=', f[155])
k.CloseHandle(h)
