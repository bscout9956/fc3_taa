import ctypes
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
    _fields_ = [('BaseAddress', ctypes.c_ulonglong), ('AllocationBase', ctypes.c_ulonglong), ('AllocationProtect', wintypes.DWORD), ('PartitionId', wintypes.WORD), ('RegionSize', ctypes.c_ulonglong), ('State', wintypes.DWORD), ('Protect', wintypes.DWORD), ('Type', wintypes.DWORD)]
h = k.OpenProcess(0x0010 | 0x0400, False, pid)
pattern = struct.pack('<I', res)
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
                    found.append(base + pos + i)
                    start = i + 1
            pos += chunk
    addr = base + size
    if addr == 0:
        break
print('pid', pid, 'res', hex(res), 'seconds', time.time() - t0, 'matches', len(found))
for a in found:
    b = ctypes.create_string_buffer(48)
    got = ctypes.c_size_t()
    if not k.ReadProcessMemory(h, ctypes.c_void_p(a - 16), b, 48, ctypes.byref(got)):
        continue
    words = struct.unpack_from('<12I', b.raw)
    print('match=0x%x words=' % a, ' '.join(hex(x) for x in words))
k.CloseHandle(h)
