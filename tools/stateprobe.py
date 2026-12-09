"""stateprobe.py — runtime probe of FC3 engine state candidates.

Static RE (INPUT_INVENTORY.md, phases 1-6) left these runtime-testable hypotheses:

  H1  The 53-slot .text-pointer run at rdata rva 0x2048c78 (Ghidra 0x12048c78) is a
      vtable/callback table of the game-state controller; some heap object starts
      with a pointer to it. FUN_10ee8b50 (pending-state query: flags +0x60/61/62 =
      EndOfGame/GameLoad/Pause) sits at its slot +0xa8.
  H2  Globals used by state dispatch hold live object pointers that change with state:
      DAT_1282a5bc (vtable dispatch in FUN_10f69780), DAT_1282a640 (vtable call),
      DAT_1288bed0 / DAT_1287ee5c (state/API name objects).
  H3  The state-class name objects (static .data) are initialized at runtime; their
      content differs between "never registered" and "registered".

The probe dumps all of these for one game state. Run it at the main menu, then
after entering the world, and diff: any candidate that flips with state is the
detector signal.

Usage: stateprobe.py <pid> [--out probe.json] [--scan]
  --scan also heap-scans for pointers to the candidate table (slower).
"""

import argparse
import ctypes
import ctypes.wintypes as wt
import json
import struct
import sys

kernel32 = ctypes.windll.kernel32

# Ghidra addresses (image base 0x10000000). rva = ghidra - 0x10000000.
GLOBALS = {
    "DAT_1282a5bc": 0x1282A5BC,
    "DAT_1282a640": 0x1282A640,
    "DAT_1288bed0_pause_name": 0x1288BED0,
    "DAT_1287ee5c_mainmenu_name": 0x1287EE5C,
    "DAT_1287ef58_inprogress_name": 0x1287EF58,
    "DAT_12887768_gameload_name": 0x12887768,
    "DAT_12889034_endofgame_name": 0x12889034,
}
CANDIDATE_TABLE_RVA = 0x2048C78  # H1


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


def read_u32(h, addr):
    buf = ctypes.c_uint32()
    got = ctypes.c_size_t()
    if kernel32.ReadProcessMemory(h, ctypes.c_void_p(addr), ctypes.byref(buf), 4,
                                  ctypes.byref(got)) and got.value == 4:
        return buf.value
    return None


def read_dwords(h, addr, n):
    buf = ctypes.create_string_buffer(4 * n)
    got = ctypes.c_size_t()
    if kernel32.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, 4 * n,
                                  ctypes.byref(got)) and got.value == 4 * n:
        return list(struct.unpack(f"<{n}I", buf.raw))
    return None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("pid", type=int)
    ap.add_argument("--out", default="")
    ap.add_argument("--scan", action="store_true")
    args = ap.parse_args()

    h = kernel32.OpenProcess(0x0010 | 0x0400, False, args.pid)
    if not h:
        print(f"OpenProcess failed err={ctypes.get_last_error()}")
        return 2

    base = module_base(args.pid, "FC3_d3d11.dll")
    if not base:
        print("FC3_d3d11.dll not loaded")
        return 2
    print(f"module base 0x{base:x}")
    # ASLR: loaded address = base + (ghidra_addr - 0x10000000)
    result = {"pid": args.pid, "module_base": base, "globals": {}}

    for name, gaddr in GLOBALS.items():
        addr = base + (gaddr - 0x10000000)
        v = read_u32(h, addr)
        result["globals"][name] = f"0x{v:x}" if v is not None else None
        print(f"  {name} @0x{addr:x} = {v if v is None else hex(v)}")

    table_addr = base + CANDIDATE_TABLE_RVA
    words = read_dwords(h, table_addr, 8)
    result["candidate_table_head"] = [f"0x{w:x}" for w in words] if words else None
    print(f"  candidate table @0x{table_addr:x}: "
          f"{[hex(w) for w in words] if words else 'unreadable'}")

    if args.scan:
        # Heap scan for pointers to the candidate table (H1).
        sys.path.insert(0, r"C:\vibedev\fc3_taa\tools")
        from vtscan import readable_regions
        regions, sh = readable_regions(args.pid)
        pat = struct.pack("<I", table_addr)
        hits = []
        buf = ctypes.create_string_buffer(1 << 20)
        rd = ctypes.c_size_t()
        for rbase, rsize in regions:
            if rsize > (1 << 28):
                continue
            off = 0
            while off < rsize:
                chunk = min(1 << 20, rsize - off)
                if not kernel32.ReadProcessMemory(sh, ctypes.c_void_p(rbase + off),
                                                  buf, chunk, ctypes.byref(rd)):
                    break
                data = buf.raw[:rd.value]
                i = data.find(pat)
                while i >= 0:
                    hits.append(rbase + off + i)
                    i = data.find(pat, i + 1)
                off += chunk
        result["table_ptr_hits"] = [f"0x{x:x}" for x in hits[:64]]
        print(f"  heap pointers to candidate table: {len(hits)}"
              f"{(' e.g. ' + hex(hits[0])) if hits else ''}")
        kernel32.CloseHandle(sh)

    kernel32.CloseHandle(h)
    if args.out:
        with open(args.out, "w") as f:
            json.dump(result, f, indent=1)
        print(f"wrote {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())