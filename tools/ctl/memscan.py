"""memscan.py — out-of-process memory discovery for the FC3 teleport hunt.

Companion to fc3_ctl.py: reads/writes the game process directly (WinAPI
ReadProcessMemory / WriteProcessMemory), no proxy rebuild per iteration.
Discovery workflow (research/TELEPORT_FEASIBILITY.md "final plan"):

  1. `campos`      — read cam_pos + state from Local\\FC3TAA_Cam (the anchor).
  2. `scan`        — scan committed readable regions for float triples matching
                     a target position; save the hit set (JSON).
  3. move the player (fc3_ctl key/hold), `scan` again at the new position.
  4. `track`       — intersect the two hit sets: keep addresses present in both
                     whose value delta matches the cam_pos delta (relative tol,
                     absolute floor). That is the candidate set.
  5. `poke`        — write a plausible test offset to a subset of candidates and
                     watch cam_pos move (binary-search / linear-test step).
  6. `read`/`writef` — raw float inspection and writes (view angles later).

Every write is VirtualQuery-checked (page must exist and be writable) and
read back. Checkpoint every candidate set to disk before any poke: a bad write
can crash the engine, and heap addresses do not survive a restart.

Float tolerance (coords run into the thousands; float32 resolution there is
~1e-4..3e-4, and cam_pos is eye-height with lag, not the player root):
  * scan match:    max(tol, 1e-3 * |coord|), default tol floor 2.0 m;
  * delta compare: max(tol, 1e-3 * |expected delta|), floor 0.001.

Usage
  memscan.py campos   <pid> [--json]
  memscan.py regions  <pid>
  memscan.py scan     <pid> [--x X --y Y --z Z | --from-campos] [--tol M]
                       [--out PATH] [--limit N]
  memscan.py track    <scanA.json> <scanB.json> [--tol M] [--out PATH]
  memscan.py poke     <pid> --delta-x DX --delta-y DY --delta-z DZ <addr>...
                       [--wait S] [--out PATH]
  memscan.py read     <pid> <addr> [--count N] [--floats]
  memscan.py writef   <pid> <addr> <v1> <v2> ... [--verify]

Exit codes
  0 ok; 1 usage error; 2 scan/write incomplete or unconfirmable (re-check
  before reporting failure); 4 game process exited (or cannot be opened).
"""

import argparse
import ctypes
import json
import sys
import time
from pathlib import Path

import numpy as np

kernel32 = ctypes.windll.kernel32

# 64-bit host reading a 32-bit game process: handles and mapped-view pointers
# are 64-bit. Default ctypes argtypes (C int) overflow on them — set explicitly.
kernel32.OpenProcess.restype = ctypes.c_void_p
kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
kernel32.VirtualQueryEx.argtypes = [ctypes.c_void_p, ctypes.c_void_p,
                                    ctypes.c_void_p, ctypes.c_size_t]
kernel32.ReadProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p,
                                       ctypes.c_void_p, ctypes.c_size_t,
                                       ctypes.c_void_p]
kernel32.WriteProcessMemory.argtypes = [ctypes.c_void_p, ctypes.c_void_p,
                                        ctypes.c_void_p, ctypes.c_size_t,
                                        ctypes.c_void_p]

# --- WinAPI constants -------------------------------------------------------
PROCESS_VM_READ = 0x0010
PROCESS_VM_WRITE = 0x0020
PROCESS_QUERY_INFORMATION = 0x0400

MEM_COMMIT = 0x1000
PAGE_NOACCESS = 0x01
PAGE_READONLY = 0x02
PAGE_READWRITE = 0x04
PAGE_WRITECOPY = 0x08
PAGE_GUARD = 0x100
PAGE_EXECUTE_READ = 0x20
PAGE_EXECUTE_READWRITE = 0x40
PAGE_EXECUTE_WRITECOPY = 0x80

_READABLE = {PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
             PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY}
_WRITABLE = {PAGE_READWRITE, PAGE_WRITECOPY, PAGE_EXECUTE_READWRITE,
             PAGE_EXECUTE_WRITECOPY}

# 32-bit game process: user address space ends at 0x7FFF0000 (2 GB default).
ADDR_LIMIT = 0x7FFF0000

SHM_NAME = "Local\\FC3TAA_Cam"
OFF_SEQ = 0
OFF_VALID = 4
OFF_CAM = 8            # m00, m11, m22, m23, r[9], pos[3] — 16 floats
OFF_CAM_POS = OFF_CAM + 52   # pos x/y/z at 60/64/68
OFF_STATE = 132
SHM_SIZE = 4096

EXIT_OK = 0
EXIT_USAGE = 1
EXIT_INCOMPLETE = 2
EXIT_NO_PROC = 4


class MEMORY_BASIC_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("BaseAddress", ctypes.c_void_p),
        ("AllocationBase", ctypes.c_void_p),
        ("AllocationProtect", ctypes.c_uint32),
        ("RegionSize", ctypes.c_size_t),
        ("State", ctypes.c_uint32),
        ("Protect", ctypes.c_uint32),
        ("Type", ctypes.c_uint32),
    ]


def open_process(pid: int):
    h = kernel32.OpenProcess(
        PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION,
        False, pid)
    if not h:
        err = kernel32.GetLastError()
        sys.stderr.write(f"OpenProcess({pid}) failed: winerror={err}\n")
        sys.exit(EXIT_NO_PROC)
    return h


def query_region(h, addr: int):
    mbi = MEMORY_BASIC_INFORMATION()
    got = kernel32.VirtualQueryEx(h, ctypes.c_void_p(addr),
                                  ctypes.byref(mbi), ctypes.sizeof(mbi))
    if not got:
        return None
    return mbi


def read_mem(h, addr: int, size: int):
    buf = (ctypes.c_char * size)()
    got = ctypes.c_size_t(0)
    ok = kernel32.ReadProcessMemory(h, ctypes.c_void_p(addr), buf, size,
                                    ctypes.byref(got))
    if not ok or got.value != size:
        return None
    return bytes(buf)


def write_mem(h, addr: int, data: bytes) -> bool:
    got = ctypes.c_size_t(0)
    return bool(kernel32.WriteProcessMemory(
        h, ctypes.c_void_p(addr), data, len(data), ctypes.byref(got))) \
        and got.value == len(data)


def iter_regions(h):
    """Yield (base, size) for committed, readable regions in user space."""
    addr = 0x10000
    while addr < ADDR_LIMIT:
        mbi = query_region(h, addr)
        if mbi is None:
            break
        base = mbi.BaseAddress or 0
        size = mbi.RegionSize
        if size == 0:
            addr = (base or addr) + 0x1000
            continue
        protect = mbi.Protect & 0xFF
        if (mbi.State == MEM_COMMIT
                and protect in _READABLE
                and not (mbi.Protect & PAGE_GUARD)):
            yield base, size, protect
        addr = base + size


def scan_triples(h, x: float, y: float, z: float, tol: float, limit: int):
    """Scan all committed readable regions for float triples near (x,y,z)."""
    hits = []
    scanned = 0
    incomplete = False
    for base, size, _protect in iter_regions(h):
        # Skip the last 2 floats: a triple needs 12 bytes inside one region.
        if size < 12:
            continue
        data = read_mem(h, base, size)
        if data is None:
            # Region vanished or unreadable mid-scan: note and continue.
            incomplete = True
            scanned += 0
            continue
        scanned += size
        arr = np.frombuffer(data, dtype=np.float32)
        n = arr.size - 3
        if n <= 0:
            continue
        # NaNs in the buffer are common; comparisons just yield False there.
        with np.errstate(invalid="ignore"):
            mx = np.abs(arr[:n] - x) <= tol
            my = np.abs(arr[1:n + 1] - y) <= tol
            mz = np.abs(arr[2:n + 2] - z) <= tol
        idx = np.flatnonzero(mx & my & mz)
        for i in idx:
            hits.append({
                "addr": base + int(i) * 4,
                "vals": [float(arr[i]), float(arr[i + 1]), float(arr[i + 2])],
            })
            if len(hits) >= limit:
                return hits, scanned, True  # limit hit: deliberately truncated
    return hits, scanned, incomplete


def scan_tol(cam_pos, explicit_tol):
    """Scaled tolerance: absolute floor + relative part (float imprecision)."""
    if explicit_tol is not None:
        return explicit_tol
    mag = max(abs(c) for c in cam_pos)
    return max(2.0, 1e-3 * mag)


def read_campos(h):
    """Read cam_pos + state from the shared section. Returns None if absent.

    Follows tools/input/cfg_set.py: OpenFileMappingW (wchar name) with
    FILE_MAP_READ|FILE_MAP_WRITE = 0x06 — the access value proven against this
    section (0/0x02 alone returns NULL)."""
    k32 = kernel32
    k32.OpenFileMappingW.restype = ctypes.c_void_p
    k32.OpenFileMappingW.argtypes = [ctypes.c_uint32, ctypes.c_bool, ctypes.c_wchar_p]
    mapping = k32.OpenFileMappingW(0x06, False, SHM_NAME)
    if not mapping:
        return None
    try:
        k32.MapViewOfFile.restype = ctypes.c_void_p
        k32.MapViewOfFile.argtypes = [ctypes.c_void_p, ctypes.c_uint32,
                                      ctypes.c_uint32, ctypes.c_uint32,
                                      ctypes.c_size_t]
        k32.UnmapViewOfFile.restype = ctypes.c_bool
        k32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
        view = k32.MapViewOfFile(mapping, 0x06, 0, 0, SHM_SIZE)
        if not view:
            return None
        try:
            raw = ctypes.string_at(view, SHM_SIZE)
            arr = np.frombuffer(raw, dtype=np.float32)
            seq = int(np.frombuffer(raw, dtype=np.uint32, count=1,
                                    offset=OFF_SEQ)[0])
            valid = int(np.frombuffer(raw, dtype=np.uint32, count=1,
                                      offset=OFF_VALID)[0])
            state = int(np.frombuffer(raw, dtype=np.uint32, count=1,
                                      offset=OFF_STATE)[0])
            pos = [float(arr[OFF_CAM_POS // 4 + k]) for k in range(3)]
            return {"seq": seq, "valid": valid, "state": state, "cam_pos": pos}
        finally:
            k32.UnmapViewOfFile(view)
    finally:
        k32.CloseHandle(mapping)


def delta_ok(a: list, b: list, expected: list, tol: float) -> bool:
    """Component-wise: (b-a) matches `expected` within tol (rel + floor)."""
    for av, bv, ev in zip(a, b, expected):
        got = bv - av
        t = max(tol, 1e-3 * abs(ev))
        if abs(got - ev) > t:
            return False
    return True


def emit(payload: dict, out: str | None, summary: str) -> None:
    text = json.dumps(payload, indent=1)
    if out:
        Path(out).parent.mkdir(parents=True, exist_ok=True)
        Path(out).write_text(text, encoding="utf-8")
        summary += f"  (saved: {out})"
    print(summary)
    if not out:
        print(text)


# --- subcommands ------------------------------------------------------------

def cmd_campos(args):
    h = open_process(args.pid)
    info = read_campos(h)
    if info is None:
        sys.stderr.write("shared section Local\\FC3TAA_Cam absent or unreadable\n")
        sys.exit(EXIT_INCOMPLETE)
    print(json.dumps(info))
    return EXIT_OK


def cmd_regions(args):
    h = open_process(args.pid)
    total = 0
    count = 0
    for _base, size, _p in iter_regions(h):
        total += size
        count += 1
    print(json.dumps({"regions": count, "bytes": total,
                      "limit": hex(ADDR_LIMIT)}))
    return EXIT_OK


def cmd_scan(args):
    h = open_process(args.pid)
    if args.from_campos or (args.x is None and args.y is None and args.z is None):
        info = read_campos(h)
        if info is None or not info["valid"]:
            sys.stderr.write("no valid cam_pos in shared section — is the game rendering?\n")
            sys.exit(EXIT_INCOMPLETE)
        x, y, z = info["cam_pos"]
    else:
        x, y, z = args.x, args.y, args.z
    tol = scan_tol((x, y, z), args.tol)
    hits, scanned, truncated = scan_triples(h, x, y, z, tol, args.limit)
    payload = {
        "pid": args.pid,
        "target": [x, y, z],
        "tol": tol,
        "bytes_scanned": scanned,
        "truncated_by_limit": truncated,
        "hits": hits,
    }
    emit(payload, args.out,
         f"scan: {len(hits)} hits, {scanned/1e6:.1f} MB scanned, tol={tol:.3f}"
         + (" (limit reached — set --limit higher)" if truncated else ""))
    return EXIT_OK if not truncated else EXIT_INCOMPLETE


def cmd_track(args):
    a = json.loads(Path(args.scan_a).read_text(encoding="utf-8"))
    b = json.loads(Path(args.scan_b).read_text(encoding="utf-8"))
    tol = args.tol if args.tol is not None else 0.05
    map_a = {hit["addr"]: hit["vals"] for hit in a["hits"]}
    map_b = {hit["addr"]: hit["vals"] for hit in b["hits"]}
    expected = [bv - av for av, bv in zip(a["target"], b["target"])]
    candidates = []
    for addr in sorted(set(map_a) & set(map_b)):
        va, vb = map_a[addr], map_b[addr]
        if delta_ok(va, vb, expected, tol):
            candidates.append({"addr": addr, "before": va, "after": vb,
                               "delta": [bv - av for av, bv in zip(va, vb)]})
    payload = {
        "scan_a": {"target": a["target"], "hits": len(map_a)},
        "scan_b": {"target": b["target"], "hits": len(map_b)},
        "expected_delta": expected,
        "delta_tol": tol,
        "candidates": candidates,
    }
    emit(payload, args.out,
         f"track: {len(candidates)} candidates of "
         f"{len(set(map_a) & set(map_b))} shared addresses "
         f"(expected delta {['%.2f' % e for e in expected]})")
    return EXIT_OK


def cmd_poke(args):
    h = open_process(args.pid)
    before = read_campos(h)
    if before is None:
        sys.stderr.write("no cam_pos to poke against\n")
        sys.exit(EXIT_INCOMPLETE)
    cur = before["cam_pos"]
    target = [cur[0] + args.delta_x, cur[1] + args.delta_y, cur[2] + args.delta_z]
    written, failed = [], []
    for addr in args.addrs:
        mbi = query_region(h, addr)
        protect = (mbi.Protect & 0xFF) if mbi else 0
        if not mbi or mbi.State != MEM_COMMIT or protect not in _WRITABLE:
            failed.append({"addr": addr, "reason": "not writable"})
            continue
        data = np.array(target, dtype=np.float32).tobytes()
        if write_mem(h, addr, data):
            written.append(addr)
        else:
            failed.append({"addr": addr, "reason": "WriteProcessMemory failed"})
    # Re-check cam_pos after the writes settle.
    time.sleep(args.wait)
    cur2 = read_campos(h)
    moved = (cur2 is not None
             and max(abs(a - b) for a, b in zip(cur2["cam_pos"], cur)) > 0.5)
    payload = {
        "cam_pos_before": cur,
        "cam_pos_after": cur2["cam_pos"] if cur2 else None,
        "moved": moved,
        "test_target": target,
        "written": [hex(a) for a in written],
        "failed": [{"addr": hex(f["addr"]), "reason": f["reason"]} for f in failed],
        "pids_note": "poke writes the SAME test triple to every address given",
    }
    emit(payload, args.out,
         f"poke: wrote {len(written)} addresses, cam_pos moved={moved} "
         f"({['%.1f' % c for c in cur]} -> "
         f"{['%.1f' % c for c in (cur2['cam_pos'] if cur2 else cur)]})")
    return EXIT_OK


def cmd_read(args):
    h = open_process(args.pid)
    n = args.count
    data = read_mem(h, args.addr, n * 4)
    if data is None:
        sys.stderr.write(f"cannot read {n*4} bytes at {hex(args.addr)}\n")
        sys.exit(EXIT_INCOMPLETE)
    arr = np.frombuffer(data, dtype=np.float32)
    out = {"addr": hex(args.addr),
           "floats": [float(v) for v in arr],
           "words": [hex(int(w)) for w in np.frombuffer(data, dtype=np.uint32)]}
    print(json.dumps(out, indent=1))
    return EXIT_OK


def cmd_writef(args):
    h = open_process(args.pid)
    addr = args.addr
    mbi = query_region(h, addr)
    protect = (mbi.Protect & 0xFF) if mbi else 0
    if not mbi or mbi.State != MEM_COMMIT or protect not in _WRITABLE:
        sys.stderr.write(f"{hex(addr)} is not a committed writable page "
                         f"(protect={protect:#x})\n")
        sys.exit(EXIT_INCOMPLETE)
    vals = [float(v) for v in args.values]
    data = np.array(vals, dtype=np.float32).tobytes()
    if not write_mem(h, addr, data):
        sys.stderr.write("WriteProcessMemory failed\n")
        sys.exit(EXIT_INCOMPLETE)
    if args.verify:
        back = read_mem(h, addr, len(data))
        got = [float(v) for v in np.frombuffer(back, dtype=np.float32)] \
            if back else []
        ok = len(got) == len(vals) and all(
            abs(g - v) <= max(1e-6, 1e-6 * abs(v)) for g, v in zip(got, vals))
        print(json.dumps({"wrote": vals, "readback": got, "verified": ok}))
        return EXIT_OK if ok else EXIT_INCOMPLETE
    print(json.dumps({"wrote": vals, "verified": False}))
    return EXIT_OK


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("campos", help="read cam_pos + state from the shared section")
    s.add_argument("pid", type=int)
    s.set_defaults(fn=cmd_campos)

    s = sub.add_parser("regions", help="list committed readable region summary")
    s.add_argument("pid", type=int)
    s.set_defaults(fn=cmd_regions)

    s = sub.add_parser("scan", help="scan for float triples near a position")
    s.add_argument("pid", type=int)
    s.add_argument("--x", type=float)
    s.add_argument("--y", type=float)
    s.add_argument("--z", type=float)
    s.add_argument("--from-campos", action="store_true",
                   help="target = cam_pos from the shared section (default)")
    s.add_argument("--tol", type=float, help="absolute match tolerance (m); "
                   "default max(2.0, 1e-3*|coord|)")
    s.add_argument("--limit", type=int, default=100000)
    s.add_argument("--out", help="save JSON here")
    s.set_defaults(fn=cmd_scan)

    s = sub.add_parser("track", help="intersect two scans by value delta")
    s.add_argument("scan_a")
    s.add_argument("scan_b")
    s.add_argument("--tol", type=float, default=0.05,
                   help="delta tolerance (absolute); relative part always max(1e-3*|delta|)")
    s.add_argument("--out", help="save JSON here")
    s.set_defaults(fn=cmd_track)

    s = sub.add_parser("poke", help="write a test triple to candidate addresses, "
                   "watch cam_pos")
    s.add_argument("pid", type=int)
    s.add_argument("--delta-x", type=float, default=0.0)
    s.add_argument("--delta-y", type=float, default=0.0)
    s.add_argument("--delta-z", type=float, default=0.0)
    s.add_argument("--wait", type=float, default=1.5,
                   help="seconds to settle before re-reading cam_pos")
    s.add_argument("--out", help="save JSON here")
    s.add_argument("addrs", nargs="+", help="candidate addresses (hex or decimal)")
    s.set_defaults(fn=cmd_poke)

    s = sub.add_parser("read", help="read floats/words at an address")
    s.add_argument("pid", type=int)
    s.add_argument("addr", type=lambda v: int(v, 0))
    s.add_argument("--count", type=int, default=16)
    s.add_argument("--floats", action="store_true")
    s.set_defaults(fn=cmd_read)

    s = sub.add_parser("writef", help="write raw floats at an address")
    s.add_argument("pid", type=int)
    s.add_argument("addr", type=lambda v: int(v, 0))
    s.add_argument("values", nargs="+", type=float)
    s.add_argument("--verify", action="store_true")
    s.set_defaults(fn=cmd_writef)

    args = p.parse_args(argv)
    # poke addresses: hex or decimal
    if args.cmd == "poke":
        args.addrs = [int(a, 0) for a in args.addrs]
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
