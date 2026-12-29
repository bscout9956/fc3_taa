"""Tolerance scan: committed private memory where three consecutive float32s are
each within `tol` of (X, Y, Z). numpy-accelerated. Read-only.

usage: loose_scan.py PID X Y [Z|skip] TOL outfile
Z=skip matches consecutive (X,Y) pairs only; otherwise matches (X,Y,Z) triples.
"""
import ctypes
import sys
import time

import numpy as np
from ctypes import wintypes

PID = int(sys.argv[1])
X, Y = float(sys.argv[2]), float(sys.argv[3])
ZARG = sys.argv[4]
TOL = float(sys.argv[5])
OUT = sys.argv[6]
# ZARG == 'skip' -> match consecutive (X, Y) pair only (player field may store a
# different Z, e.g. eye-height offset, than the published camera).
PAIR_ONLY = ZARG == 'skip'
Z = None if PAIR_ONLY else float(ZARG)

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

found = []
addr = 0
t0 = time.time()
regions = 0
mb = 0.0
while addr < 0x7FFF0000:
    mbi = MBI()
    if not k.VirtualQueryEx(h, ctypes.c_void_p(addr), ctypes.byref(mbi), ctypes.sizeof(mbi)):
        break
    base = mbi.BaseAddress
    size = mbi.RegionSize
    if mbi.State == 0x1000 and mbi.Type == 0x20000 and (mbi.Protect & 0xEE) and not (mbi.Protect & 0x100):
        regions += 1
        mb += size / (1024 * 1024)
        # read in 64 MB chunks to bound memory
        CH = 64 * 1024 * 1024
        pos = 0
        while pos < size:
            chunk = min(CH, size - pos)
            buf = ctypes.create_string_buffer(chunk)
            got = ctypes.c_size_t()
            if k.ReadProcessMemory(h, ctypes.c_void_p(base + pos), buf, chunk, ctypes.byref(got)) and got.value:
                n = got.value // 4
                if n >= 2:
                    arr = np.frombuffer(bytes(buf.raw[:n * 4]), dtype='<f4')
                    mx = np.abs(arr - X) <= TOL
                    my = np.abs(arr - Y) <= TOL
                    if PAIR_ONLY:
                        hit = mx[:-1] & my[1:]
                    else:
                        mz = np.abs(arr - Z) <= TOL
                        hit = mx[:-2] & my[1:-1] & mz[2:]
                    idx = np.nonzero(hit)[0]
                    for i in idx:
                        found.append(int(base + pos + 4 * i))
            pos += chunk
    addr = base + size
    if addr == 0:
        break

k.CloseHandle(h)
sec = time.time() - t0
found.sort()
print(f'tol={TOL} regions={regions} scanned={mb:.1f}MB sec={sec:.2f} matches={len(found)}')
aligned = [a for a in found if a % 4 == 0]
print(f'aligned={len(aligned)}')
with open(OUT, 'w') as f:
    for a in found:
        f.write(f'0x{a:x}\n')
print(f'wrote {OUT}')
for a in found[:40]:
    print(f'  0x{a:x}')