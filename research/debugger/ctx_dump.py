import ctypes, struct, sys
from ctypes import wintypes

PID = int(sys.argv[1]) if len(sys.argv) > 1 else 18176
CTX = int(sys.argv[2], 16) if len(sys.argv) > 2 else 0x10060b00

k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
                                ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
k.VirtualQueryEx.restype = ctypes.c_size_t
k.VirtualQueryEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t]
k.CloseHandle.argtypes = [ctypes.c_void_p]


class MBI(ctypes.Structure):
    _fields_ = [('BaseAddress', ctypes.c_ulonglong), ('AllocationBase', ctypes.c_ulonglong),
                ('AllocationProtect', wintypes.DWORD), ('PartitionId', wintypes.WORD),
                ('RegionSize', ctypes.c_ulonglong), ('State', wintypes.DWORD),
                ('Protect', wintypes.DWORD), ('Type', wintypes.DWORD)]


h = k.OpenProcess(0x0010 | 0x0400, False, PID)
if not h:
    raise SystemExit('OpenProcess failed')


def rd(a, n):
    b = ctypes.create_string_buffer(n)
    got = ctypes.c_size_t()
    if not k.ReadProcessMemory(h, ctypes.c_void_p(a), b, n, ctypes.byref(got)):
        return None
    return b.raw[:got.value]


mbi = MBI()
if k.VirtualQueryEx(h, ctypes.c_void_p(CTX), ctypes.byref(mbi), ctypes.sizeof(mbi)):
    print('ctx=0x%x region base=0x%x size=0x%x state=0x%x protect=0x%x type=0x%x alloc=0x%x'
          % (CTX, mbi.BaseAddress, mbi.RegionSize, mbi.State, mbi.Protect, mbi.Type, mbi.AllocationBase))
else:
    print('ctx=0x%x VirtualQuery FAILED err=%d' % (CTX, ctypes.get_last_error()))

d = rd(CTX, 0x80)
print('bytes:', d.hex() if d else 'UNREADABLE')
if d:
    for off in range(0, len(d), 4):
        w = struct.unpack_from('<I', d, off)[0]
        f = struct.unpack_from('<f', d, off)[0]
        note = ''
        if 0x10000000 <= w < 0x70000000:
            note = ' <- looks like heap/ptr'
        print('  +0x%02x: 0x%08x  %-14g%s' % (off, w, f, note))
k.CloseHandle(h)