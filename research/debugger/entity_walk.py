"""Read-only walk of the engine's runtime entity list (Lua/game context).

Static recipe (ghidra_tp5 FUN_11161b10 / FUN_1130b750):
  ctx    = *(engine_base + 0x2829bf0)          (DAT_12829bf0)
  head   = *(ctx + 0x28)                       (list head node)
  node   = *head                               (first node; node+0x00 = next)
  entity = *(node + 0x18)
  player = the unique entity with byte at entity+0x40 != 0

Nothing is written; this only reads via ReadProcessMemory.
"""
import ctypes
import struct
import sys
from ctypes import wintypes

PID = int(sys.argv[1]) if len(sys.argv) > 1 else 18176

k = ctypes.WinDLL('kernel32', use_last_error=True)
k.OpenProcess.restype = ctypes.c_void_p
k.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
k.ReadProcessMemory.restype = wintypes.BOOL
k.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
                                ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
k.CreateToolhelp32Snapshot.restype = ctypes.c_void_p
k.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
k.Module32First.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
k.Module32Next.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
k.CloseHandle.argtypes = [ctypes.c_void_p]


class MODULEENTRY32(ctypes.Structure):
    _fields_ = [('dwSize', wintypes.DWORD), ('th32ModuleID', wintypes.DWORD),
                ('th32ProcessID', wintypes.DWORD), ('GlblcntUsage', wintypes.DWORD),
                ('ProccntUsage', wintypes.DWORD), ('modBaseAddr', ctypes.c_void_p),
                ('modBaseSize', wintypes.DWORD), ('hModule', ctypes.c_void_p),
                ('szModule', ctypes.c_char * 256), ('szExePath', ctypes.c_char * 260)]


def engine_base(pid):
    snap = k.CreateToolhelp32Snapshot(0x18, pid)
    me = MODULEENTRY32()
    me.dwSize = ctypes.sizeof(me)
    if not k.Module32First(snap, ctypes.byref(me)):
        raise SystemExit('no modules')
    while True:
        if me.szModule.decode(errors='replace').lower() == 'fc3_d3d11.dll':
            base = me.modBaseAddr or 0
            k.CloseHandle(snap)
            return base
        if not k.Module32Next(snap, ctypes.byref(me)):
            k.CloseHandle(snap)
            raise SystemExit('FC3_d3d11.dll not found')


h = k.OpenProcess(0x0010 | 0x0400, False, PID)
if not h:
    raise SystemExit('OpenProcess failed')


def rd(addr, size):
    buf = ctypes.create_string_buffer(size)
    got = ctypes.c_size_t()
    if not k.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, size, ctypes.byref(got)):
        return None
    return buf.raw[:got.value]


def u32(addr):
    d = rd(addr, 4)
    return struct.unpack('<I', d)[0] if d and len(d) == 4 else None


base = engine_base(PID)
ctx_addr = base + 0x2829bf0
ctx = u32(ctx_addr)
print(f'pid={PID} engine_base=0x{base:x} ctx_addr=0x{ctx_addr:x} ctx=0x{ctx:x}' if ctx else 'ctx NULL')
if not ctx:
    k.CloseHandle(h)
    raise SystemExit('ctx is NULL')

head_addr = ctx + 0x28
head = u32(head_addr)
print(f'head_addr=0x{head_addr:x} head_node=0x{head:x}')
if not head:
    k.CloseHandle(h)
    raise SystemExit('head NULL')

node = head
seen = set()
entities = []
while node and node not in seen and len(seen) < 8192:
    seen.add(node)
    entity = u32(node + 0x18)
    entities.append(entity)
    node = u32(node + 0x00)  # FUN_106bdd10 advance assumed to be next-at-node+0

print(f'nodes={len(seen)} entities={len(entities)} terminated_node=0x{node:x} head=0x{head:x}')

players = []
for i, ent in enumerate(entities):
    if not ent:
        print(f'[{i}] NULL entity (node walk ended early?)')
        continue
    flag = rd(ent + 0x40, 1)
    flag = flag[0] if flag else None
    pos = rd(ent + 0x20, 32)  # floats +0x20..+0x3c
    floats = struct.unpack('<8f', pos) if pos and len(pos) == 32 else None
    mark = ' <== PLAYER FLAG' if flag else ''
    if flag:
        players.append((i, ent))
    fs = ' '.join(f'{v:10.3f}' for v in floats) if floats else 'unreadable'
    print(f'[{i}] node+0x18=0x{ent:x} flag@+0x40={flag} floats@+0x20..3c=[{fs}]{mark}')

print(f'player candidates={len(players)}')
for i, ent in players:
    print(f'PLAYER entity=0x{ent:x}')
    words = rd(ent, 0x60)
    if words:
        for off in range(0, 0x60, 4):
            w = struct.unpack_from('<I', words, off)[0]
            f = struct.unpack_from('<f', words, off)[0]
            print(f'  +0x{off:02x}: 0x{w:08x} {f!r}')

k.CloseHandle(h)