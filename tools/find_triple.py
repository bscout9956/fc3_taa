"""Find which channel and resources carry a given float triple, e.g. the camera position.

The camera position is the most reliable anchor available: it is a known-ish value
that changes every frame, so locating it tells us whether a buffer is reachable on
the CPU upload path (unmap / UpdateSubresource) or only at bind time (cbread).

Usage: python tools/find_triple.py LOG --near 1254.892,184.883,110.612 [--tol 2.0]
"""
import re
import struct
import sys
from collections import defaultdict

HEX_RE = re.compile(r"hex=([0-9a-f]+)")
RES_RE = re.compile(r"(?:res|cb|dst)=(0x[0-9a-f]+)")


def channel(line):
    if "cbread" in line:
        return "cbread"
    if "usr dst=" in line:
        return "usr"
    if "unmap" in line:
        return "unmap"
    return "?"


def main():
    args = sys.argv[1:]
    path = args[0]
    near = [1254.892, 184.883, 110.612]
    tol = 2.0
    i = 1
    while i < len(args):
        if args[i] == "--near":
            near = [float(x) for x in args[i + 1].split(",")]; i += 2
        elif args[i] == "--tol":
            tol = float(args[i + 1]); i += 2
        else:
            i += 1

    hits = defaultdict(lambda: defaultdict(int))  # channel -> (res, bytes) -> count
    where = defaultdict(list)
    n = 0
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        for line in fh:
            if "hex=" not in line:
                continue
            m = HEX_RE.search(line)
            hx = m.group(1)
            if len(hx) % 2:
                hx = hx[:-1]
            try:
                data = bytes.fromhex(hx)
            except ValueError:
                continue
            ch = channel(line)
            rm = RES_RE.search(line)
            res = rm.group(1) if rm else "?"
            bm = re.search(r"bytes=(\d+)/(\d+)", line)
            nb = int(bm.group(1)) if bm else len(data)
            nf = nb // 4
            if nf < 4:
                continue
            n += 1
            f = struct.unpack_from("<" + "f" * nf, data, 0)
            for k in range(nf - 2):
                if (abs(f[k] - near[0]) <= tol and abs(f[k + 1] - near[1]) <= tol
                        and abs(f[k + 2] - near[2]) <= tol):
                    hits[ch][(res, nb)] += 1
                    if len(where[ch]) < 5:
                        where[ch].append((k, res, nb))

    print(f"scanned {n} payloads for triple near {near} +/-{tol}")
    for ch in sorted(hits):
        total = sum(hits[ch].values())
        print(f"\n=== channel {ch}: {total} hits across {len(hits[ch])} (res,bytes) ===")
        for (res, nb), c in sorted(hits[ch].items(), key=lambda kv: -kv[1])[:12]:
            print(f"  res={res} bytes={nb} hits={c}")
        for k, res, nb in where[ch]:
            print(f"  example float_idx={k} (byte {k*4}) res={res} bytes={nb}")


if __name__ == "__main__":
    main()