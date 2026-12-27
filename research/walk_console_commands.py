"""Walk the live console command list in the running game.

Layout (derived from Ghidra passes 3/5, static registrations FUN_11b72d00 /
FUN_11b72b60, and node ctor/dtor FUN_10069160/FUN_100691d0):

    head  = [module + 0x2829bac]            (DAT_12829bac, LIFO stack head)
    node:
      +0x00  vtable   (known: base+0x1f3d9e0 / base+0x1f3d9e8 / base+0x1f3d9f0)
      +0x04  name pointer (ANSI .rdata string for static registrations)
      +0x08  refcount ptr or 0
      +0x0c  "above" pointer (node pushed on top of this one)
      +0x10  next link (walk from head: head -> +0x10 -> ... -> 0)
      +0x14  payload word (ctor param_2: int / double / handler?)
      +0x18  0

Usage: python walk_console_commands.py <pid>
"""
import ctypes
import ctypes.wintypes as wt
import struct
import sys

pid = int(sys.argv[1])
MGR_RVA = 0x2829ba8
HEAD_RVA = 0x2829bac
VT_RVAS = {0x1F3D9E0: "vtA", 0x1F3D9F0: "vtC"}

kernel32 = ctypes.windll.kernel32

TH32CS_SNAPMODULE = 0x00000008
TH32CS_SNAPMODULE32 = 0x00000010


class MODULEENTRY32(ctypes.Structure):
    _fields_ = [
        ("dwSize", wt.DWORD),
        ("th32ModuleID", wt.DWORD),
        ("th32ProcessID", wt.DWORD),
        ("GlblcntUsage", wt.DWORD),
        ("ProccntUsage", wt.DWORD),
        ("modBaseAddr", ctypes.c_void_p),
        ("modBaseSize", wt.DWORD),
        ("hModule", wt.HMODULE),
        ("szModule", ctypes.c_char * 256),
        ("szExePath", ctypes.c_char * 260),
    ]


snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)
if snap == wt.HANDLE(-1).value:
    print("FATAL: CreateToolhelp32Snapshot failed")
    sys.exit(1)

me = MODULEENTRY32()
me.dwSize = ctypes.sizeof(MODULEENTRY32)
base = None
size = None
first = kernel32.Module32First(snap, ctypes.byref(me))
while first:
    name = me.szModule.decode("ascii", "replace").lower()
    if name == "fc3_d3d11.dll":
        base = me.modBaseAddr
        size = me.modBaseSize
    first = kernel32.Module32Next(snap, ctypes.byref(me))
kernel32.CloseHandle(snap)

if not base:
    print("FATAL: FC3_d3d11.dll not in module list")
    sys.exit(1)
print("module base=0x%08x size=0x%x" % (base, size))

proc = kernel32.OpenProcess(0x0410, False, pid)  # VM_READ | VM_WRITE
if not proc:
    print("FATAL: OpenProcess failed err=%d" % kernel32.GetLastError())
    sys.exit(1)


def rd(addr, n):
    buf = ctypes.create_string_buffer(n)
    got = ctypes.c_size_t()
    ok = kernel32.ReadProcessMemory(proc, ctypes.c_void_p(addr), buf, n, ctypes.byref(got))
    if not ok:
        return None
    return buf.raw[: got.value]


def rd_u32(addr):
    b = rd(addr, 4)
    return struct.unpack("<I", b)[0] if b and len(b) == 4 else None


def try_ascii(b):
    z = b.find(b"\x00")
    s = (b[:z] if z >= 0 else b)
    if s and all(32 <= c < 127 for c in s):
        return s.decode("ascii")
    return None


def try_wide(b):
    # utf-16le up to a NUL pair; require printable
    out = []
    for i in range(0, len(b) - 1, 2):
        c = struct.unpack("<H", b[i:i + 2])[0]
        if c == 0:
            break
        if not (32 <= c < 127):
            return None
        out.append(chr(c))
    return "".join(out) if out else None


mgr = rd_u32(base + MGR_RVA)
head = rd_u32(base + HEAD_RVA)
print("manager slot 0x%x -> 0x%x" % (base + MGR_RVA, mgr or 0))
print("list head   0x%x -> 0x%x" % (base + HEAD_RVA, head or 0))


def str_obj_inline(obj, maxlen=96):
    """String object layout seen in FUN_1163bcd0/FUN_10069240:
    [+0x00 refcount, +0x04 length, ..., +0x0c char data inline]."""
    if not obj:
        return ""
    rc = rd_u32(obj)
    if rc == 0:
        return ""
    b = rd(obj + 0xC, maxlen)
    if b is None:
        return ""
    z = b.find(b"\x00")
    s = b[:z] if z >= 0 else b
    return s.decode("ascii", "replace")


# ---- manager flat dispatch array (mgr+0x8c ptr, mgr+0x90 count) ----
print()
print("=== manager flat array (primary dispatch table) ===")
if mgr:
    arr = rd_u32(mgr + 0x8C)
    cnt = rd_u32(mgr + 0x90)
    print("mgr+0x8c arr=0x%x  mgr+0x90 count=%s" % (arr or 0, cnt))
    if arr and cnt and cnt < 100000:
        array_names = set()
        for i in range(cnt):
            e = rd(arr + i * 8, 8)
            if e is None or len(e) < 8:
                print("entry %d UNREADABLE" % i)
                break
            name_obj, node = struct.unpack("<2I", e)
            nname = ""
            if node:
                nb = rd(node + 4, 96)
                if nb:
                    z = nb.find(b"\x00")
                    nname = (nb[:z] if z >= 0 else nb).decode("ascii", "replace")
            ename = str_obj_inline(name_obj)
            array_names.add(nname)
            tag = ""
            if i < 5 or i >= cnt - 3:
                print("  [%3d] node=0x%08x node_name=%r entry_name=%r" % (i, node, nname, ename))
            elif i == 5:
                print("  ...")
        print("array entries: %d, distinct node names: %d" % (cnt, len(array_names)))
        for probe in ("screenshot", "screenshot_with_hud", "stats", "draw_method",
                      "set_debug_fov", "console_dump_elements", "dumpConsoleCommands"):
            print("  probe %-24r in array: %s" % (probe, probe in array_names))
else:
    print("manager null - not initialized?")

if not head:
    print("LIST EMPTY - no commands registered yet (main menu? not in world?)")
    kernel32.CloseHandle(proc)
    sys.exit(0)

print("%-4s %-10s %-6s %-28s %-28s %s" % ("#", "node", "vt", "name(ascii)", "name(wide)", "w2 w3 w4 w5 w6"))
seen = set()
n = head
count = 0
bad = 0
while n and count < 1024:
    if n in seen:
        print("%-4d %-10x CYCLE at 0x%x - stopping" % (count, n, n))
        break
    seen.add(n)
    w = rd(n, 0x1C)
    if w is None or len(w) < 0x1C:
        print("%-4d %-10x UNREADABLE" % (count, n))
        bad += 1
        break
    vt, name_ptr, w2, w3, w4, w5, w6 = struct.unpack("<7I", w)
    vt_tag = ""
    if vt - base in VT_RVAS:
        vt_tag = VT_RVAS[vt - base]
    elif base <= vt < base + size:
        vt_tag = "mod+0x%x" % (vt - base)
    name_a = name_w = ""
    if name_ptr:
        nb = rd(name_ptr, 96)
        if nb:
            name_a = try_ascii(nb) or ""
            name_w = try_wide(nb) or ""
    w5s = ""
    if w5 and base <= w5 < base + size:
        w5s = "w5=code rva 0x%x" % (w5 - base)
    print("%-4d 0x%08x %-6s %-28r %-28r %08x %08x %08x %08x %08x %s"
          % (count, n, vt_tag, name_a, name_w, w2, w3, w4, w5, w6, w5s))
    count += 1
    n = w4

print("--- walked %d node(s), %d unreadable ---" % (count, bad))
kernel32.CloseHandle(proc)
