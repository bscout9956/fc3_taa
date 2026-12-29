"""Temporarily rotate a traced engine camera's right vector around its view axis."""
import math
import mmap
import struct
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ctl"))
import memscan as ms

pid, obj, duration = int(sys.argv[1]), int(sys.argv[2], 0), float(sys.argv[3])
entry = int(sys.argv[4], 0) if len(sys.argv) > 4 else 0
right_offset = int(sys.argv[5], 0) if len(sys.argv) > 5 else 0x7c
h = ms.open_process(pid)
mapping = mmap.mmap(-1, 4096, tagname=r"Local\FC3TAA_Cam")
rotation = struct.unpack_from("<9f", mapping[:], 24)
original = ms.read_mem(h, obj + right_offset, 12)
if not original:
    raise SystemExit("camera right vector unreadable")
right = struct.unpack("<3f", original)
if max(abs(right[i] - rotation[i]) for i in range(3)) > 0.01:
    raise SystemExit("camera object does not match the published view")
print(f"baseline {rotation}", flush=True)
angle = 0.6
rotated = struct.pack("<3f", *(math.cos(angle) * right[i] + math.sin(angle) * rotation[3 + i] for i in range(3)))
deadline = time.monotonic() + duration
next_sample = time.monotonic() + 0.5
try:
    while time.monotonic() < deadline:
        if not ms.write_mem(h, obj + right_offset, rotated):
            raise RuntimeError("camera vector write failed")
        if entry and not ms.write_mem(h, entry + 4, b"\x00\x00\x00\x00"):
            raise RuntimeError("camera cache invalidation failed")
        if time.monotonic() >= next_sample:
            print(f"view {struct.unpack_from('<9f', mapping[:], 24)}", flush=True)
            next_sample += 0.5
        time.sleep(0.002)
finally:
    ms.write_mem(h, obj + right_offset, original)
    if entry:
        ms.write_mem(h, entry + 4, b"\x00\x00\x00\x00")
    mapping.close()
print("camera vector restored", flush=True)
