"""Probe the LOADED FC3_d3d11.dll in the running game: where is the real
FCS_Server_ExecuteConsole export, and what are its bytes?

Usage: python probe_console_export.py <pid>
Reads the process module list (Toolhelp32), parses the in-memory PE export
directory, and dumps the prologue at the export address plus the bytes at the
Ghidra-researched RVA 0xeeb400 for comparison.
"""
import ctypes
import ctypes.wintypes as wt
import struct
import sys

pid = int(sys.argv[1])
Ghidra_PROLOGUE = bytes([0x55, 0x8b, 0xec, 0x51, 0x8b, 0x4d, 0x08, 0xc7,
                         0x00, 0x00, 0x00, 0x00, 0x85, 0xc9, 0x74, 0x14])
Ghidra_RVA = 0xeeb400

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
    print("module: %s base=0x%x size=0x%x" % (me.szModule.decode("ascii", "replace"),
                                              me.modBaseAddr or 0, me.modBaseSize))
    if name == "fc3_d3d11.dll":
        base = me.modBaseAddr
        size = me.modBaseSize
    first = kernel32.Module32Next(snap, ctypes.byref(me))
kernel32.CloseHandle(snap)

if not base:
    print("FATAL: FC3_d3d11.dll not in module list")
    sys.exit(1)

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
    return struct.unpack("<I", b)[0] if b else None


# Parse the in-memory PE: DOS header -> NT headers -> optional header data dirs
dos = rd(base, 0x40)
lfanew = struct.unpack("<I", dos[0x3C:0x40])[0]
nt = rd(base + lfanew, 0x300)
magic = struct.unpack("<H", nt[24:26])[0]
dd_off = 24 + (96 if magic == 0x10B else 112)
exp_rva = struct.unpack("<I", nt[dd_off:dd_off + 4])[0]
ed = rd(base + exp_rva, 0x28)
name_rva = struct.unpack("<I", ed[12:16])[0]
ordinal_base = struct.unpack("<I", ed[16:20])[0]
n_funcs = struct.unpack("<I", ed[20:24])[0]
n_names = struct.unpack("<I", ed[24:28])[0]
addr_rva = struct.unpack("<I", ed[28:32])[0]
names_rva = struct.unpack("<I", ed[32:36])[0]
ords_rva = struct.unpack("<I", ed[36:40])[0]
print("dll name rva=0x%x ordinal_base=%d funcs=%d names=%d" % (name_rva, ordinal_base, n_funcs, n_names))


def rd_str(va, maxlen=128):
    b = rd(va, maxlen)
    z = b.find(b"\x00")
    return (b[:z] if z >= 0 else b).decode("ascii", "replace")


print("dll name: %r" % rd_str(base + name_rva))
addr_tab = struct.unpack("<%dI" % n_funcs, rd(base + addr_rva, n_funcs * 4))
name_tab = struct.unpack("<%dI" % n_names, rd(base + names_rva, n_names * 4))
ord_tab = struct.unpack("<%dH" % n_names, rd(base + ords_rva, n_names * 2))

target = None
console_exports = []
for i in range(n_names):
    nm = rd_str(base + name_tab[i])
    idx = ord_tab[i]
    fva = base + addr_tab[idx] if idx < n_funcs and addr_tab[idx] else 0
    if "console" in nm.lower():
        console_exports.append((nm, fva))
    if nm == "FCS_Server_ExecuteConsole":
        target = fva

print("console exports in LOADED module:")
for nm, fva in sorted(console_exports):
    print("  0x%08x  %s" % (fva, nm))

if target is None:
    print("FATAL: FCS_Server_ExecuteConsole not exported in loaded module")
    sys.exit(1)

print("export address: 0x%08x (base 0x%08x + rva 0x%x)" % (target, base, target - base))
b = rd(target, 32)
print("bytes at export:      %s" % ", ".join("0x%02x" % x for x in b))
print("ghidra prologue:      %s" % ", ".join("0x%02x" % x for x in Ghidra_PROLOGUE))
print("match: %s" % (b[:16] == Ghidra_PROLOGUE))

g = rd(base + Ghidra_RVA, 32)
print("bytes at base+0x%x:   %s" % (Ghidra_RVA, ", ".join("0x%02x" % x for x in g)))
print("match: %s" % (g[:16] == Ghidra_PROLOGUE))

# Where does the name resolve by the same parse the bridge uses? Also check the
# manager global slot contents at base+0x2829ba8.
mgr_slot = base + 0x2829ba8
mgr = rd_u32(mgr_slot)
print("manager slot 0x%x -> 0x%x" % (mgr_slot, mgr or 0))
kernel32.CloseHandle(proc)