import ctypes
import math
import struct
import sys
import time
from ctypes import wintypes

pid = int(sys.argv[1])
res = int(sys.argv[2], 16)
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.VirtualQueryEx.restype = ctypes.c_size_t
k.VirtualQueryEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]

class MBI(ctypes.Structure):
    _fields_ = [('BaseAddress', ctypes.c_ulonglong), ('AllocationBase', ctypes.c_ulonglong),
                ('AllocationProtect', wintypes.DWORD), ('PartitionId', wintypes.WORD),
                ('RegionSize', ctypes.c_ulonglong), ('State', wintypes.DWORD),
                ('Protect', wintypes.DWORD), ('Type', wintypes.DWORD)]

h = k.OpenProcess(0x0010 | 0x0400, False, pid)
if not h:
    raise SystemExit('OpenProcess failed')
pattern = struct.pack('<I', res)

def read(addr, size):
    buf = ctypes.create_string_buffer(size)
    got = ctypes.c_size_t()
    if k.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, size, ctypes.byref(got)):
        return buf.raw[:got.value]
    return None

def camera_shape(data):
    if len(data) < 624:
        return None
    f = struct.unpack('<%df' % (len(data) // 4), data[:len(data) // 4 * 4])
    if f[3] != 0.0 or f[7] != 0.0 or f[15] != 0.0:
        return None
    heads = [[f[r * 4 + c] for c in range(3)] for r in range(4)]
    m00 = math.sqrt(sum(x * x for x in heads[0]))
    m11 = math.sqrt(sum(x * x for x in heads[1]))
    if m00 == 0.0 or m11 == 0.0:
        return None
    rows = [[x / m00 for x in heads[0]], [x / m11 for x in heads[1]], [-x for x in heads[3]]]
    for i in range(3):
        if abs(math.sqrt(sum(x * x for x in rows[i])) - 1.0) > 1e-3:
            return None
        for j in range(i + 1, 3):
            if abs(sum(rows[i][c] * rows[j][c] for c in range(3))) > 1e-3:
                return None
    return f, heads, rows

found = []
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
                    i = data.find(pattern, start)
                    if i < 0:
                        break
                    match = base + pos + i
                    context = read(match - 32, 64)
                    if context:
                        words = struct.unpack('<16I', context)
                        for j, p in enumerate(words):
                            if p < 0x10000 or p & 0xfff:
                                continue
                            candidate = read(p, 896)
                            if not candidate:
                                continue
                            shape = camera_shape(candidate)
                            if shape:
                                f, heads, rows = shape
                                found.append((match, j - 8, p, f[152:156], heads))
                    start = i + 1
            pos += chunk
    addr = base + size
    if addr == 0:
        break
print('pid', pid, 'res', hex(res), 'seconds', time.time() - t0, 'camera candidates', len(found))
for match, delta, p, pos, heads in found:
    print('match=0x%x delta=%d data=0x%x pos=%s heads=%s' % (
        match, delta, p, tuple(round(x, 6) for x in pos),
        [[round(x, 6) for x in row] for row in heads]))
k.CloseHandle(h)
