"""Scan committed readable private memory for an exact 12-byte float triple.

usage: scan_xyz.py PID X Y Z [outfile]
Writes one address per line to outfile (0x-prefixed); prints count and samples.
Read-only.
"""
import ctypes
import struct
import sys
import time
from ctypes import wintypes

PID = int(sys.argv[1])
X, Y, Z = float(sys.argv[2]), float(sys.argv[3]), float(sys.argv[4])
OUT = sys.argv[5] if len(sys.argv) > 5 else None

k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.VirtualQueryEx.restype = ctypes.c_size_t
k.VirtualQueryEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
                                ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
k.CloseHandle.argtypes = [ctypes.c_void_p]


class MBI(ctypes.Structure):
    _fields_ = [('BaseAddress', ctypes.c_ulonglong), ('AllocationBase', ctypes.c_ulonglong),
                ('AllocationProtect', wintypes.DWORD), ('PartitionId', wintypes.WORD),
                ('RegionSize', ctypes.c_ulonglong), ('State', wintypes.DWORD),
                ('Protect', wintypes.DWORD), ('Type', wintypes.DWORD)]


h = k.OpenProcess(0x0010 | 0x0400, False, PID)
if not h:
    raise SystemExit('OpenProcess failed')

pattern = struct.pack('<3f', X, Y, Z)
found = []
addr = 0
buf = ctypes.create_string_buffer(4 * 1024 * 1024 + 16)
t0 = time.time()
regions = 0
mb = 0.0
while addr < 0x7FFF0000:
    mbi = MBI()
    if not k.VirtualQueryEx(h, ctypes.c_void_p(addr), ctypes.byref(mbi), ctypes.sizeof(mbi)):
        break
    base = mbi.BaseAddress
    size = mbi.RegionSize
    # committed private, readable (not NOACCESS/GUARD), not the 64-bit hole
    if mbi.State == 0x1000 and mbi.Type == 0x20000 and (mbi.Protect & 0xEE) and not (mbi.Protect & 0x100):
        regions += 1
        mb += size / (1024 * 1024)
        pos = 0
        while pos < size:
            chunk = min(len(buf) - 16, size - pos)
            got = ctypes.c_size_t()
            if k.ReadProcessMemory(h, ctypes.c_void_p(base + pos), buf, chunk + 16, ctypes.byref(got)) and got.value:
                data = bytes(buf[:got.value])
                start = 0
                while True:
                    i = data.find(pattern, start)
                    if i < 0:
                        break
                    a = base + pos + i
                    found.append(a)
                    start = i + 1
            pos += chunk
    addr = base + size
    if addr == 0:
        break

k.CloseHandle(h)
sec = time.time() - t0
print(f'pattern=({X},{Y},{Z}) regions={regions} scanned={mb:.1f}MB sec={sec:.2f} matches={len(found)}')
aligned = [a for a in found if a % 4 == 0]
print(f'aligned={len(aligned)} unaligned={len(found) - len(aligned)}')
if OUT:
    with open(OUT, 'w') as f:
        for a in found:
            f.write(f'0x{a:x}\n')
    print(f'wrote {OUT}')
for a in found[:40]:
    print(f'  0x{a:x}{" (aligned)" if a % 4 == 0 else ""}')