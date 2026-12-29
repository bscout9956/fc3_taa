import ctypes, subprocess
from pathlib import Path
from ctypes import wintypes
base = Path(__file__).resolve().parent
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
p = subprocess.Popen([str(base / 'w32step.exe')], stdout=subprocess.PIPE, text=True)
addr = int(p.stdout.readline().strip().split('=')[1], 16)
h = k.OpenProcess(0x0010 | 0x0400, False, p.pid)
print('pid', p.pid, 'addr', hex(addr), 'handle', h)
for i in range(10):
    line = p.stdout.readline().strip()
    buf = ctypes.c_uint32(); got = ctypes.c_size_t()
    ok = k.ReadProcessMemory(h, ctypes.c_void_p(addr), ctypes.byref(buf), 4, ctypes.byref(got))
    print(line, 'rpm', ok, got.value, hex(buf.value))
p.wait()
