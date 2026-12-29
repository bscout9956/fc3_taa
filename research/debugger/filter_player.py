"""Filter position candidates by the FCE object layout.

For a candidate address `a` holding (X, Y) as adjacent floats, the FCE layout puts
X/Y/Z at obj+0x2c/0x30/0x34, so obj = a-0x2c, the player flag byte is at obj+0x40
= a+0x14, and Z is the float at a+8.

usage: filter_player.py PID listfile ZEXPECT TOL outfile
Read-only. Prints candidates grouped by evidence.
"""
import ctypes
import struct
import sys
from ctypes import wintypes

PID = int(sys.argv[1])
LIST = sys.argv[2]
ZEXPECT = float(sys.argv[3])
TOL = float(sys.argv[4])
OUT = sys.argv[5]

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


flagged = []
zok = []
both = []
total = 0
for line in open(LIST):
    line = line.strip()
    if not line:
        continue
    a = int(line, 16)
    total += 1
    head = rd(a, 12)          # X, Y, Z floats
    flagb = rd(a + 0x14, 1)   # byte at obj+0x40 if obj = a-0x2c
    if head is None:
        continue
    x, y, z = struct.unpack('<3f', head)
    flag = flagb[0] if flagb else None
    has_flag = bool(flag)
    has_z = abs(z - ZEXPECT) <= TOL
    if has_flag:
        flagged.append((a, x, y, z, flag))
    if has_z:
        zok.append((a, x, y, z, flag))
    if has_flag and has_z:
        both.append((a, x, y, z, flag))

k.CloseHandle(h)
print(f'total={total} flagged(a+0x14!=0)={len(flagged)} zok(|z-{ZEXPECT}|<={TOL})={len(zok)} both={len(both)}')
print('--- BOTH (strongest: player flag + Z match) ---')
for a, x, y, z, flag in both[:40]:
    print(f'  0x{a:x}  xyz=({x:.5f},{y:.5f},{z:.5f}) flag={flag}')
print('--- FLAGGED only ---')
for a, x, y, z, flag in flagged[:40]:
    print(f'  0x{a:x}  xyz=({x:.5f},{y:.5f},{z:.5f}) flag={flag}')
print('--- ZOK only (first 40) ---')
for a, x, y, z, flag in zok[:40]:
    print(f'  0x{a:x}  xyz=({x:.5f},{y:.5f},{z:.5f}) flag={flag}')

with open(OUT, 'w') as f:
    for a, _, _, _, _ in both:
        f.write(f'0x{a:x}\n')
print(f'wrote {OUT} ({len(both)} addresses)')