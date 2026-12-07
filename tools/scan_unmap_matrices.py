"""Scan unmap 1024-byte hex dumps for projection/view matrix float patterns.

Matcher: every 4-byte-aligned 16-float window must have
  >=5 exact zeros, >=1 float == 1.0f, >=1 negative float, all finite, |v| <= 1e4.
Reports deduped windows with first-seen timestamp, data pointer, byte offset.
"""
import re
import struct
import sys
from collections import OrderedDict

LOG = r"C:\vibedev\fc3_taa\logs\proxy.log"

line_re = re.compile(r"\[(\d+)\] unmap res=(\S+) sub=(\d+) type=(\d+) data=(\S+)( hex=([0-9a-f]+))?")

def decode_windows(data: bytes):
    n = len(data)
    results = []
    for off in range(0, n - 63, 4):
        floats = struct.unpack_from("<16f", data, off)
        if not all(abs(v) <= 1e4 and v == v and abs(v) != float("inf") for v in floats):
            continue
        zeros = sum(1 for v in floats if v == 0.0)
        has_one = any(v == 1.0 for v in floats)
        has_neg = any(v < 0.0 for v in floats)
        if zeros >= 5 and has_one and has_neg:
            results.append((off, floats))
    return results

def main():
    seen = OrderedDict()  # window key -> first info
    total_lines = 0
    with open(LOG, "r", errors="replace") as f:
        for line in f:
            m = line_re.match(line)
            if not m:
                continue
            total_lines += 1
            hexs = m.group(7)
            if not hexs:
                continue
            ts, res, sub, typ, data_ptr = m.group(1), m.group(2), m.group(3), m.group(4), m.group(5)
            data = bytes.fromhex(hexs)
            for off, floats in decode_windows(data):
                key = tuple(floats)
                if key not in seen:
                    seen[key] = {
                        "ts": ts, "data": data_ptr, "off": off,
                        "count": 1, "floats": floats,
                    }
                else:
                    seen[key]["count"] += 1
    print(f"unmap lines with hex: {total_lines}")
    print(f"unique matrix-like windows: {len(seen)}")
    # Rank by repeat count
    ranked = sorted(seen.values(), key=lambda d: -d["count"])
    for d in ranked[:40]:
        fmt = ", ".join(f"{v:g}" for v in d["floats"])
        print(f"x{d['count']:<5} ts={d['ts']} data={d['data']} off={d['off']}: [{fmt}]")

if __name__ == "__main__":
    main()