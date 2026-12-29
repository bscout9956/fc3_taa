"""Read back candidate addresses; keep those whose current (X, Y) is within tol of
the target position (i.e. they tracked the player's movement). Read-only.

usage: readback.py PID listfile X2 Y2 TOL outfile
"""
import ctypes
import struct
import sys
from ctypes import wintypes

PID = int(sys.argv[1])
LIST = sys.argv[2]
X2, Y2 = float(sys.argv[3]), float(sys.argv[4])
TOL = float(sys.argv[5])
OUT = sys.argv[6]

k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
                                ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
k.CloseHandle.argtypes = [ctypes.c_void_p]

h = k.OpenProcess(0x0010 | 0x0400, False, PID)
if not h:
    raise SystemExit('OpenProcess failed')

def rd(a, n):
    b = ctypes.create_string_buffer(n)
    got = ctypes.c_size_t()
    if not k.ReadProcessMemory(h, ctypes.c_void_p(a), b, n, ctypes.byref(got)):
        return None
    return b.raw[:got.value]

kept = []
total = 0
for line in open(LIST):
    line = line.strip()
    if not line:
        continue
    a = int(line, 16)
    total += 1
    d = rd(a, 8)
    if not d:
        continue
    cx, cy = struct.unpack('<2f', d)
    if abs(cx - X2) <= TOL and abs(cy - Y2) <= TOL:
        kept.append((a, cx, cy))

k.CloseHandle(h)
print(f'total={total} kept={len(kept)} target=({X2},{Y2}) tol={TOL}')
with open(OUT, 'w') as f:
    for a, _, _ in kept:
        f.write(f'0x{a:x}\n')
print(f'wrote {OUT}')
for a, cx, cy in kept[:80]:
    print(f'  0x{a:x}  cur=({cx:.5f},{cy:.5f})')