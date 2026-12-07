"""Relaxed matrix scanner for proxy.log type-4 CB dumps + UpdateSubresource dumps.

Looks for 4x4 matrix signatures anywhere in the dumped bytes (any float offset):
  Tier A (structural): exact zero/one positions of row- or column-major
         affine or perspective matrices.
  Tier B (loose): >=6 exact zeros, >=1 float in [0.5,6.0] (focal 1/tan(fov/2)
         candidates), >=1 negative float.

Usage: python tools/scan_relaxed.py [logfile]
"""
import re
import struct
import sys
from collections import defaultdict

LOG = sys.argv[1] if len(sys.argv) > 1 else r"C:\vibedev\fc3_taa\logs\proxy.log"

RE_UNMAP = re.compile(r"unmap res=(0x[0-9a-f]+) sub=(\d+) type=4 data=(0x[0-9a-f]+) hex=([0-9a-f]+)")
RE_USR = re.compile(r"usr dst=(0x[0-9a-f]+) sub=(\d+) row=(\d+) depth=(\d+) hex=([0-9a-f]+)")


def to_floats(hexstr):
    raw = bytes.fromhex(hexstr)
    if len(raw) % 4:
        raw = raw[: len(raw) - (len(raw) % 4)]
    return list(struct.unpack("<%df" % (len(raw) // 4), raw))


def classify(w):
    """w = 16 floats. Return 'A-row-affine', 'A-row-persp', 'A-col-*', 'B', or None."""
    z = [i for i, v in enumerate(w) if v == 0.0]
    if len(z) < 6:
        return None
    has_focal = any(0.5 <= abs(v) <= 6.0 for v in w)
    has_neg = any(v < 0.0 for v in w)
    if not (has_focal and has_neg):
        return None
    # Row-major affine: zeros at 3,7,11; w[15] ~ 1
    if w[3] == 0.0 and w[7] == 0.0 and w[11] == 0.0 and abs(w[15] - 1.0) < 1e-2:
        return "A-row-affine"
    # Row-major perspective: zeros at 1,2,4,6,8,9,14; w[13] ~ +-1
    if w[1] == 0.0 and w[2] == 0.0 and w[4] == 0.0 and w[6] == 0.0 and w[8] == 0.0 and w[9] == 0.0 and w[14] == 0.0 and abs(abs(w[13]) - 1.0) < 1e-2:
        return "A-row-persp"
    # Column-major affine: zeros at 12,13,14; w[15] ~ 1
    if w[12] == 0.0 and w[13] == 0.0 and w[14] == 0.0 and abs(w[15] - 1.0) < 1e-2:
        return "A-col-affine"
    # Column-major perspective: zeros at 3,7,11,12?; w[12] ~ +-1 or w[15]~1 w/ w[3],w[7],w[11]==0
    if w[3] == 0.0 and w[7] == 0.0 and w[11] == 0.0 and abs(abs(w[12]) - 1.0) < 1e-2:
        return "A-col-persp"
    return "B"


def main():
    tier_a = defaultdict(list)  # (data, offset) -> [first window floats, count, res, kind]
    tier_b = defaultdict(list)
    n_unmap = n_usr = 0
    with open(LOG, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            m = RE_UNMAP.search(line)
            if m:
                n_unmap += 1
                src, off, data, hexstr = m.group(1), 0, m.group(3), m.group(4)
            else:
                m = RE_USR.search(line)
                if not m:
                    continue
                n_usr += 1
                src, off, data, hexstr = m.group(1), 0, m.group(1), m.group(5)
            fl = to_floats(hexstr)
            for i in range(0, len(fl) - 15):
                w = fl[i : i + 16]
                kind = classify(w)
                if kind is None:
                    continue
                bucket = tier_a if kind.startswith("A") else tier_b
                key = (data, i, kind)
                if key not in bucket:
                    bucket[key] = [w[:], 0, src]
                bucket[key][1] += 1
    print(f"parsed: unmap={n_unmap} usr={n_usr}")
    print(f"tier A keys: {len(tier_a)}  tier B keys: {len(tier_b)}")
    print("\n=== TIER A (structural) — sorted by occurrence count ===")
    for key, (w, cnt, src) in sorted(tier_a.items(), key=lambda kv: -kv[1][1])[:40]:
        data, off, kind = key
        print(f"\n[{kind}] data={data} float_off={off} count={cnt} src={src}")
        for r in range(4):
            print("   " + " ".join(f"{v:12.6g}" for v in w[r * 4 : r * 4 + 4]))
    print("\n=== TIER B (loose) — top 25 by occurrence count ===")
    for key, (w, cnt, src) in sorted(tier_b.items(), key=lambda kv: -kv[1][1])[:25]:
        data, off, kind = key
        print(f"\n[B] data={data} float_off={off} count={cnt} src={src}")
        for r in range(4):
            print("   " + " ".join(f"{v:12.6g}" for v in w[r * 4 : r * 4 + 4]))


if __name__ == "__main__":
    main()