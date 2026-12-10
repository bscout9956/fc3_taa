"""Scan a live game process for camera structures.

The proxy can only see camera *uploads*, so it has to guess which of several
camera-shaped constant buffers is the rendering camera. This goes at the object
instead: read the process memory and look for the matrices themselves, with the
structure a real view/projection matrix has, rather than for loose float values.

Two searches:

  proj  — a row-major 4x4 whose [0][0] is the horizontal scale, with [0][3] and
          [1][3] zero and [1][1] the vertical scale. The zero w-column is what
          separates a projection from arbitrary data.
  pos   — the camera position as a 4-vector (x, y, z, 1). A view matrix carries
          the player's position, and so does the parameter-provider block.

Usage: memscan.py <pid> --m00 0.804380 --m11 1.430009 [--pos -1924.6 2408.0 189.5]
                  [--tol 0.0005] [--postol 0.06] [--out evidence/memscan.bin]
"""

import argparse
import ctypes
import struct
import sys

import numpy as np

ctypes.windll.kernel32.SetErrorMode(0x0002)  # no "file not found" popups

PROCESS_QUERY_INFORMATION = 0x0400
PROCESS_VM_READ = 0x0010
MEM_COMMIT = 0x1000
# PAGE_READONLY, READWRITE, WRITECOPY, EXECUTE_READ, EXECUTE_READWRITE, EXECUTE_WRITECOPY
READABLE_PROTECT = (0x02, 0x04, 0x08, 0x20, 0x40, 0x80)
MAX_REGION = 512 * 1024 * 1024

k32 = ctypes.windll.kernel32


class MEMORY_BASIC_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("BaseAddress", ctypes.c_void_p),
        ("AllocationBase", ctypes.c_void_p),
        ("AllocationProtect", ctypes.c_uint32),
        ("RegionSize", ctypes.c_ssize_t),
        ("State", ctypes.c_uint32),
        ("Protect", ctypes.c_uint32),
        ("Type", ctypes.c_uint32),
    ]


def readable_regions(pid):
    h = k32.OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, False, pid)
    if not h:
        sys.exit(f"OpenProcess({pid}) failed, err={ctypes.get_last_error()}")
    out = []
    addr = 0x10000
    mbi = MEMORY_BASIC_INFORMATION()
    size = ctypes.c_size_t(ctypes.sizeof(mbi))
    while addr < 0x7FFE0000:
        if not k32.VirtualQueryEx(h, ctypes.c_void_p(addr), ctypes.byref(mbi), size):
            break
        base = mbi.BaseAddress or 0
        rsize = mbi.RegionSize
        if (
            mbi.State == MEM_COMMIT
            and rsize > 0
            and rsize <= MAX_REGION
            and mbi.Protect in READABLE_PROTECT
        ):
            out.append((base, rsize))
        nxt = base + rsize
        if nxt <= addr:
            break
        addr = nxt
    k32.CloseHandle(h)
    return out


def read(pid, addr, size):
    h = k32.OpenProcess(PROCESS_VM_READ, False, pid)
    if not h:
        return None
    buf = (ctypes.c_char * size)()
    got = ctypes.c_size_t()
    ok = k32.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, size, ctypes.byref(got))
    k32.CloseHandle(h)
    if not ok:
        return None
    return buf.raw[: got.value]


def as_f32(raw):
    return np.frombuffer(raw, dtype="<f4")


def scan_proj(pid, regions, m00, m11, tol):
    """Row-major 4x4: [0][0]~m00, [0][3]==0, [1][1]~m11, [1][3]==0."""
    hits = []
    for base, size in regions:
        raw = read(pid, base, size)
        if raw is None or len(raw) < 32:
            continue
        f = as_f32(raw)
        cand = np.nonzero(np.abs(f - np.float32(m00)) < np.float32(tol))[0]
        for i in cand:
            i = int(i)
            if i + 32 > len(f):
                continue
            if f[i + 12] != 0.0 or f[i + 28] != 0.0:
                continue
            if abs(float(f[i + 16]) - m11) > tol:
                continue
            hits.append((base + i * 4, f[i : i + 32].copy()))
    return hits


def scan_pos(pid, regions, pos, tol):
    """(x, y, z, 1) — the camera position carried by a view matrix."""
    hits = []
    px, py, pz = (np.float32(v) for v in pos)
    t = np.float32(tol)
    for base, size in regions:
        raw = read(pid, base, size)
        if raw is None or len(raw) < 16:
            continue
        f = as_f32(raw)
        cand = np.nonzero(np.abs(f - px) < t)[0]
        for i in cand:
            i = int(i)
            if i + 4 >= len(f):
                continue
            if (
                abs(float(f[i + 1]) - py) <= tol
                and abs(float(f[i + 2]) - pz) <= tol
                and f[i + 3] == 1.0
            ):
                hits.append((base + i * 4, f[i : i + 20].copy()))
    return hits


def show(addr, f, width=4):
    print(f"  {addr:#010x}")
    for r in range(0, min(len(f), width * width), width):
        row = f[r : r + width]
        if len(row) < width:
            break
        print("    [" + "  ".join(f"{v:12.6f}" for v in row) + "]")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("pid", type=int)
    ap.add_argument("--m00", type=float, required=True)
    ap.add_argument("--m11", type=float, required=True)
    ap.add_argument("--pos", type=float, nargs=3, default=None)
    ap.add_argument("--tol", type=float, default=0.0005)
    ap.add_argument("--postol", type=float, default=0.06)
    ap.add_argument("--no-pos", action="store_true")
    a = ap.parse_args()

    regions = readable_regions(a.pid)
    total = sum(s for _, s in regions)
    print(f"pid={a.pid} regions={len(regions)} committed_readable={total / 2**20:.0f} MiB")

    ph = scan_proj(a.pid, regions, a.m00, a.m11, a.tol)
    print(f"\n=== projection hits ([0][0]={a.m00}, [1][1]={a.m11}) : {len(ph)} ===")
    for addr, f in ph[:40]:
        show(addr, f)
    if len(ph) > 40:
        print(f"  ... {len(ph) - 40} more")

    if not a.no_pos and a.pos:
        sh = scan_pos(a.pid, regions, a.pos, a.postol)
        print(f"\n=== position hits {a.pos} : {len(sh)} ===")
        for addr, f in sh[:40]:
            show(addr, f, width=5)
        if len(sh) > 40:
            print(f"  ... {len(sh) - 40} more")

    if ph:
        with open("evidence/memscan_proj.bin", "wb") as fh:
            for addr, f in ph:
                fh.write(struct.pack("<Q", addr))
                fh.write(f.tobytes())
        print("\nwrote evidence/memscan_proj.bin")


if __name__ == "__main__":
    main()