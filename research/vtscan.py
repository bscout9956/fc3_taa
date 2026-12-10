"""vtscan.py — scan a live FC3 process for instances of engine classes by vtable.

The state detector's runtime half: engine objects start with a vtable pointer, and
the vtable lives at a fixed RVA in FC3_d3d11.dll. Given the RVAs of the state
classes' vtables (from RE), scan the process heap for objects whose first dword is
one of them — a live instance means that class is active right now.

Usage:
  vtscan.py <pid> --rva 0x1234567 --rva 0x89abcde
  vtscan.py <pid> --name MENU=0x1234567 --name PAUSE=0x2345678
  vtscan.py <pid> --file candidates.txt        # lines: NAME 0xRVA

Module base is resolved from the loaded FC3_d3d11.dll image in the process.
"""

import argparse
import ctypes
import struct
import sys

kernel32 = ctypes.windll.kernel32


def module_base(pid: int, name: str):
    """Bitness-safe module base lookup: EnumProcessModulesEx + GetModuleBaseNameW.

    Toolhelp's Module32First returns 32-bit-layout entries when a 64-bit caller
    enumerates a 32-bit target with TH32CS_SNAPMODULE32 -- pointer fields misalign
    and names come back as garbage. psapi handles both bitnesses correctly.
    """
    psapi = ctypes.windll.psapi
    LIST_MODULES_ALL = 0x03
    h = kernel32.OpenProcess(0x0400 | 0x0010, False, pid)  # QUERY|VM_READ
    if not h:
        return None
    mods = (ctypes.c_void_p * 1024)()
    cb = ctypes.c_ulong()
    if not psapi.EnumProcessModulesEx(h, mods, ctypes.sizeof(mods), ctypes.byref(cb),
                                      LIST_MODULES_ALL):
        kernel32.CloseHandle(h)
        return None
    count = cb.value // ctypes.sizeof(ctypes.c_void_p)
    buf = ctypes.create_unicode_buffer(512)
    base = None
    for i in range(count):
        if psapi.GetModuleBaseNameW(h, mods[i], buf, 512):
            if buf.value.lower() == name.lower():
                base = mods[i]
                break
    kernel32.CloseHandle(h)
    return base


def readable_regions(pid: int):
    """Return (regions, handle) for committed readable non-guard regions.

    The game is 32-bit: MEMORY_BASIC_INFORMATION for a WOW64 target uses the
    32-bit layout (4-byte fields), not the caller's 64-bit one. Pick the layout
    with IsWow64Process instead of assuming the caller's pointer width.
    """
    MEM_COMMIT = 0x1000
    PAGE_READWRITE = 0x04
    PAGE_READONLY = 0x02
    PAGE_GUARD = 0x100
    h = kernel32.OpenProcess(0x0400 | 0x0010, False, pid)
    if not h:
        raise SystemExit(f"OpenProcess({pid}) failed err={ctypes.get_last_error()}")

    wow = ctypes.c_int()
    kernel32.IsWow64Process(h, ctypes.byref(wow))

    if wow.value:
        class MBI(ctypes.Structure):
            _fields_ = [("BaseAddress", ctypes.c_uint32),
                        ("AllocationBase", ctypes.c_uint32),
                        ("AllocationProtect", ctypes.c_uint32),
                        ("PartitionId", ctypes.c_uint16),
                        ("RegionSize", ctypes.c_uint32),
                        ("State", ctypes.c_uint32),
                        ("Protect", ctypes.c_uint32),
                        ("Type", ctypes.c_uint32)]
    else:
        class MBI(ctypes.Structure):
            _fields_ = [("BaseAddress", ctypes.c_void_p),
                        ("AllocationBase", ctypes.c_void_p),
                        ("AllocationProtect", ctypes.c_uint32),
                        ("PartitionId", ctypes.c_uint16),
                        ("RegionSize", ctypes.c_size_t),
                        ("State", ctypes.c_uint32),
                        ("Protect", ctypes.c_uint32),
                        ("Type", ctypes.c_uint32)]

    regions = []
    m = MBI()
    addr = 0
    while kernel32.VirtualQueryEx(h, ctypes.c_void_p(addr), ctypes.byref(m),
                                  ctypes.sizeof(m)):
        ba = m.BaseAddress.value if hasattr(m.BaseAddress, "value") else m.BaseAddress
        if (m.State == MEM_COMMIT and m.RegionSize and
                not (m.Protect & PAGE_GUARD) and
                (m.Protect & (PAGE_READWRITE | PAGE_READONLY))):
            regions.append((ba or 0, m.RegionSize))
        addr = (ba or 0) + m.RegionSize
        if addr >= 0x7FFF0000:
            break
    return regions, h


def scan(pid: int, targets: dict) -> dict:
    """targets: {name: absolute_address}. Returns {name: [object_addresses]}."""
    regions, h = readable_regions(pid)
    found = {k: [] for k in targets}
    pats = {struct.pack("<I", v): k for k, v in targets.items()}
    buf = ctypes.create_string_buffer(1 << 20)
    read = ctypes.c_size_t()
    for base, size in regions:
        if size > (1 << 28):
            continue
        off = 0
        while off < size:
            chunk = min(1 << 20, size - off)
            ok = kernel32.ReadProcessMemory(h, ctypes.c_void_p(base + off), buf,
                                            chunk, ctypes.byref(read))
            if not ok or not read.value:
                break
            data = buf.raw[:read.value]
            for pat, name in pats.items():
                i = data.find(pat)
                while i >= 0:
                    found[name].append(base + off + i)
                    i = data.find(pat, i + 1)
            off += chunk
    return found


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("pid", type=int)
    ap.add_argument("--rva", action="append", default=[],
                    help="vtable RVA in FC3_d3d11.dll (repeatable)")
    ap.add_argument("--name", action="append", default=[],
                    help="NAME=0xRVA pair (repeatable)")
    ap.add_argument("--file", help="file of NAME 0xRVA lines")
    args = ap.parse_args()

    targets = {}
    for spec in args.name:
        n, v = spec.split("=")
        targets[n] = 0x10000000 + int(v, 16)
    for v in args.rva:
        targets.setdefault(f"rva_{int(v, 16):x}", 0x10000000 + int(v, 16))
    if args.file:
        for line in open(args.file):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            n, v = line.split()
            targets[n] = 0x10000000 + int(v, 16)
    if not targets:
        ap.error("no targets given")

    base = module_base(args.pid, "FC3_d3d11.dll")
    if not base:
        print("FC3_d3d11.dll not loaded in the process")
        return 2
    print(f"module base = 0x{base:x}")
    # RVAs are image-relative with image base 0x10000000; the loaded image sits
    # elsewhere (ASLR), so translate: loaded_addr = base + (rva_target - 0x10000000)
    loaded = {k: base + (v - 0x10000000) for k, v in targets.items()}
    found = scan(args.pid, loaded)
    for k, addrs in found.items():
        print(f"{k}: {len(addrs)} instance(s)" +
              (f" e.g. 0x{addrs[0]:x}" if addrs else ""))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())