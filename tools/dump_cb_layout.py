"""Print float layout of the last type=4 CB dump for selected data pointers."""
import re
import struct
import sys

LOG = r"C:\vibedev\fc3_taa\logs\proxy.log"
line_re = re.compile(r"\[(\d+)\] unmap res=(\S+) sub=(\d+) type=4 data=(\S+) hex=([0-9a-f]+)")

want = set(sys.argv[1:]) if len(sys.argv) > 1 else None
last = {}  # data ptr -> (ts, res, bytes)
with open(LOG, "r", errors="replace") as f:
    for line in f:
        m = line_re.match(line)
        if not m:
            continue
        data_ptr = m.group(4)
        if want and data_ptr not in want:
            continue
        last[data_ptr] = (m.group(1), m.group(2), bytes.fromhex(m.group(5)))

print(f"data pointers seen: {len(last)}")
for ptr, (ts, res, data) in sorted(last.items()):
    print(f"\n=== data={ptr} res={res} ts={ts} len={len(data)} ===")
    for off in range(0, min(len(data), 256), 16):
        floats = struct.unpack_from("<4f", data, off)
        floats8 = struct.unpack_from("<8f", data, off)
        row = " | ".join(f"{v:+.6g}" for v in floats8)
        print(f"  {off:4d}: {row}")