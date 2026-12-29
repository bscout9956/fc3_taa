"""Temporarily hold two candidate player roll fields and sample the camera."""
import mmap
import struct
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ctl"))
import memscan as ms

pid, root, seconds = int(sys.argv[1]), int(sys.argv[2], 0), float(sys.argv[3])
h = ms.open_process(pid)
offsets = (0x378, 0x588)
before = [ms.read_mem(h, root + offset, 4) for offset in offsets]
if any(value is None for value in before):
    raise SystemExit("angle fields are unreadable")


def camera():
    mapping = mmap.mmap(-1, 4096, tagname=r"Local\FC3TAA_Cam")
    try:
        return struct.unpack_from("<9f", mapping[:], 24)
    finally:
        mapping.close()


print(f"baseline {camera()}", flush=True)
end = time.monotonic() + seconds
next_sample = time.monotonic() + 0.5
try:
    while time.monotonic() < end:
        for offset in offsets:
            if not ms.write_mem(h, root + offset, struct.pack("<f", 0.7)):
                raise RuntimeError("angle write failed")
        if time.monotonic() >= next_sample:
            print(f"view {camera()}", flush=True)
            next_sample += 0.5
        time.sleep(0.005)
finally:
    for offset, value in zip(offsets, before):
        ms.write_mem(h, root + offset, value)
print("fields restored", flush=True)
