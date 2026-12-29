import ctypes
import sys
from ctypes import wintypes

pid = int(sys.argv[1])
address = int(sys.argv[2], 0)
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.CreateToolhelp32Snapshot.restype = ctypes.c_void_p
k.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
k.Module32First.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
k.Module32Next.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
k.CloseHandle.argtypes = [ctypes.c_void_p]
class MODULEENTRY32(ctypes.Structure):
    _fields_ = [('dwSize', wintypes.DWORD), ('th32ModuleID', wintypes.DWORD), ('th32ProcessID', wintypes.DWORD), ('GlblcntUsage', wintypes.DWORD), ('ProccntUsage', wintypes.DWORD), ('modBaseAddr', ctypes.c_void_p), ('modBaseSize', wintypes.DWORD), ('hModule', ctypes.c_void_p), ('szModule', ctypes.c_char * 256), ('szExePath', ctypes.c_char * 260)]
snap = k.CreateToolhelp32Snapshot(0x18, pid)
me = MODULEENTRY32()
me.dwSize = ctypes.sizeof(me)
if not k.Module32First(snap, ctypes.byref(me)):
    raise OSError(ctypes.get_last_error())
while True:
    base = me.modBaseAddr or 0
    size = me.modBaseSize
    name = me.szModule.decode(errors='replace')
    if base <= address < base + size:
        print(f'MATCH {name} base=0x{base:x} size=0x{size:x} rva=0x{address-base:x} path={me.szExePath.decode(errors="replace")}')
    if not k.Module32Next(snap, ctypes.byref(me)):
        break
k.CloseHandle(snap)
