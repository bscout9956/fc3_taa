import ctypes
from ctypes import wintypes

DLL = r'Y:\SteamLibrary\steamapps\common\Far Cry 3\bin\d3d11.dll'
PDB = r'C:\vibedev\fc3_taa\target\i686-pc-windows-msvc\release\taamod.pdb'
BASE = 0x10000000
SIZE = 0x30b000

class SymbolInfo(ctypes.Structure):
    _fields_ = [
        ('SizeOfStruct', wintypes.DWORD),
        ('TypeIndex', wintypes.DWORD),
        ('Reserved', ctypes.c_uint64 * 2),
        ('Index', wintypes.DWORD),
        ('Size', wintypes.DWORD),
        ('ModBase', ctypes.c_uint64),
        ('Flags', wintypes.DWORD),
        ('Value', ctypes.c_uint64),
        ('Address', ctypes.c_uint64),
        ('Register', wintypes.DWORD),
        ('Scope', wintypes.DWORD),
        ('Tag', wintypes.DWORD),
        ('NameLen', wintypes.DWORD),
        ('MaxNameLen', wintypes.DWORD),
        ('Name', ctypes.c_char * 1),
    ]

print('SymbolInfo size', ctypes.sizeof(SymbolInfo), 'name offset', SymbolInfo.Name.offset)
CB = ctypes.CFUNCTYPE(wintypes.BOOL, ctypes.c_void_p, ctypes.c_void_p)
results = []

@CB
def callback(info, context):
    si = ctypes.cast(info, ctypes.POINTER(SymbolInfo)).contents
    name = ctypes.string_at(info + SymbolInfo.Name.offset, si.NameLen).decode(errors='replace')
    low = any(x in name.lower() for x in ('camera', 'map', 'note', 'publish', 'unmap', 'thunk'))
    if low:
        results.append((name, si.Address, si.Size, si.Flags))
    return 1

k = ctypes.WinDLL('dbghelp', use_last_error=True)
k.SymInitialize.argtypes = [wintypes.HANDLE, wintypes.LPCSTR, wintypes.BOOL]
k.SymInitialize.restype = wintypes.BOOL
k.SymLoadModuleEx.argtypes = [wintypes.HANDLE, wintypes.HANDLE, wintypes.LPCSTR, wintypes.LPCSTR,
                              ctypes.c_uint64, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
k.SymLoadModuleEx.restype = ctypes.c_uint64
k.SymEnumSymbols.argtypes = [wintypes.HANDLE, ctypes.c_uint64, wintypes.LPCSTR, CB, ctypes.c_void_p]
k.SymEnumSymbols.restype = wintypes.BOOL

h = wintypes.HANDLE(ctypes.windll.kernel32.GetCurrentProcess())
if not k.SymInitialize(h, None, True):
    raise SystemExit('SymInitialize failed: %d' % ctypes.get_last_error())
loaded = k.SymLoadModuleEx(h, None, PDB.encode(), b'taamod', BASE, SIZE, None, 0)
print('loaded', hex(loaded), 'ctypes', ctypes.get_last_error())
if not loaded:
    raise SystemExit('SymLoadModuleEx failed')
ok = k.SymEnumSymbols(h, BASE, None, callback, None)
print('enum', ok, 'ctypes', ctypes.get_last_error(), 'matches', len(results))
for name, address, size, flags in results:
    print('%s address=0x%x rva=0x%x size=%d flags=0x%x' % (name, address, address - BASE, size, flags))
