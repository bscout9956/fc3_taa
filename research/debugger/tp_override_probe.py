"""Find the live player view and briefly test its quaternion override.

Usage: tp_override_probe.py PID ENGINE_BASE SECONDS
Research-only: this writes the current process's view override fields.
"""
import math
import mmap
import struct
import sys
import time
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ctl"))
import memscan as ms

pid, base, duration = int(sys.argv[1]), int(sys.argv[2], 0), float(sys.argv[3])
h = ms.open_process(pid)


def word(addr):
    raw = ms.read_mem(h, addr, 4)
    return struct.unpack("<I", raw)[0] if raw else 0


def player_position(root):
    pointer = root
    for offset in (0x1C, 0x1F0, 0x38, 0x154, 0x60, 0x18):
        pointer = word(pointer + offset) if pointer else 0
    raw = ms.read_mem(h, pointer + 0x30, 12) if pointer else None
    return struct.unpack("<3f", raw) if raw else None


raw = ms.read_mem(h, base + 0x282B100, 12)
if not raw:
    raise SystemExit("player position global is unreadable")
expected = struct.unpack("<3f", raw)
roots = []
vtable = base + 0x1FB938C
for region, size, _ in ms.iter_regions(h):
    raw = ms.read_mem(h, region, size - size % 4)
    if not raw:
        continue
    for i in np.flatnonzero(np.frombuffer(raw, dtype=np.uint32) == vtable):
        root = region + int(i) * 4 - 0x10
        pos = player_position(root)
        if pos and all(math.isfinite(x) and abs(x - y) < 1 for x, y in zip(pos, expected)):
            roots.append(root)
if len(roots) != 1:
    raise SystemExit(f"expected exactly one player controller, found {len(roots)}")
root = roots[0]
print(f"view={root:#x} position={player_position(root)}", flush=True)
if duration <= 0:
    raise SystemExit(0)
def view_sample():
    mapping = mmap.mmap(-1, 4096, tagname=r"Local\FC3TAA_Cam")
    try:
        return struct.unpack_from("<9f", mapping[:], 24)
    finally:
        mapping.close()

print(f"baseline rotation={view_sample()}", flush=True)
print("beginning 0.6-radian quaternion override", flush=True)
quat = struct.pack("<4f", 0.0, math.sin(0.3), 0.0, math.cos(0.3))
end = time.monotonic() + duration
try:
    next_sample = time.monotonic() + 0.5
    while time.monotonic() < end:
        if not ms.write_mem(h, root + 0x450, quat):
            raise RuntimeError("quaternion write failed")
        if not ms.write_mem(h, root + 0x461, b"\x01\x01"):
            raise RuntimeError("override flag write failed")
        if time.monotonic() >= next_sample:
            flags = ms.read_mem(h, root + 0x461, 2)
            print(f"flags={flags!r} rotation={view_sample()}", flush=True)
            next_sample += 0.5
        time.sleep(0.005)
finally:
    ms.write_mem(h, root + 0x461, b"\x00\x00")
print("override stopped", flush=True)
