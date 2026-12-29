import ctypes
import mmap
import struct
import sys
from ctypes import wintypes

pid = int(sys.argv[1])
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
k.CreateToolhelp32Snapshot.restype = ctypes.c_void_p
k.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
k.Module32First.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
k.Module32Next.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
k.CloseHandle.argtypes = [ctypes.c_void_p]

class MODULEENTRY32(ctypes.Structure):
    _fields_ = [
        ('dwSize', wintypes.DWORD), ('th32ModuleID', wintypes.DWORD),
        ('th32ProcessID', wintypes.DWORD), ('GlblcntUsage', wintypes.DWORD),
        ('ProccntUsage', wintypes.DWORD), ('modBaseAddr', ctypes.c_void_p),
        ('modBaseSize', wintypes.DWORD), ('hModule', ctypes.c_void_p),
        ('szModule', ctypes.c_char * 256), ('szExePath', ctypes.c_char * 260),
    ]

snap = k.CreateToolhelp32Snapshot(0x18, pid)
entry = MODULEENTRY32()
entry.dwSize = ctypes.sizeof(entry)
if not k.Module32First(snap, ctypes.byref(entry)):
    raise OSError(ctypes.get_last_error())
engine_base = None
while True:
    name = entry.szModule.decode(errors='replace')
    base = entry.modBaseAddr
    if name == 'FC3_d3d11.dll':
        engine_base = base
        print(f'engine base=0x{base:x} size=0x{entry.modBaseSize:x} path={entry.szExePath.decode(errors="replace")}')
    if not k.Module32Next(snap, ctypes.byref(entry)):
        break
k.CloseHandle(snap)
if engine_base is None:
    raise RuntimeError('FC3_d3d11.dll not found')

h = k.OpenProcess(0x0010 | 0x0400, False, pid)
if not h:
    raise OSError(ctypes.get_last_error())

def read(addr, size):
    buf = ctypes.create_string_buffer(size)
    got = ctypes.c_size_t()
    if not k.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, size, ctypes.byref(got)):
        return None
    return buf.raw[:got.value]

for name, rva in [
    ('editor-ingame', 0x282ae8c), ('objmgr', 0x282aec4),
    ('camera', 0x282ae94), ('ctx', 0x2829bf0),
]:
    raw = read(engine_base + rva, 4)
    value = struct.unpack('<I', raw)[0] if raw else None
    print(f'{name} rva=0x{rva:x} addr=0x{engine_base+rva:x} value={value and hex(value)}')
    if name == 'camera' and value:
        for off, size in [(0x0, 0x20), (0x60, 0x20), (0x90, 0x20), (0xc4, 0x20)]:
            raw = read(value + off, size)
            if raw:
                words = struct.unpack('<' + 'I' * (size // 4), raw)
                floats = struct.unpack('<' + 'f' * (size // 4), raw)
                print(f'  camera+0x{off:x}: words={[hex(x) for x in words]} floats={floats}')

m = mmap.mmap(-1, 1024, tagname='Local\\FC3TAA_Cam')
b = m[:]
print('shared state/pause', struct.unpack_from('<2I', b, 132))
print('shared camera', struct.unpack_from('<16f', b, 8))
print('shared res=0x%x frame=%d next=%d pubframe=%d' % (
    struct.unpack_from('<Q', b, 88)[0], struct.unpack_from('<I', b, 96)[0],
    struct.unpack_from('<I', b, 100)[0], struct.unpack_from('<I', b, 100)[0]))
m.close()
k.CloseHandle(h)
