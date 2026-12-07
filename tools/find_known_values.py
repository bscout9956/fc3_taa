"""Search every hex payload in a proxy log for specific float32 values.

Purpose: the structural scanner can return "nothing found" either because the data
is absent or because the detector is wrong. This is the control experiment -- it
looks for values we already believe are in the data (the known projection
signature) with no structure assumptions at all.

Usage: python tools/find_known_values.py LOG [--targets -2.7905433,-0.10000125] [--tol 0.001] [--ctx 8]
"""
import re
import struct
import sys
from collections import defaultdict

HEX_RE = re.compile(r"hex=([0-9a-f]+)")
BYTES_RE = re.compile(r"bytes=(\d+)/(\d+)")


def parse(path):
    """Yield (ts, res, tag, payload_bytes, reported_bytes)."""
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        for line in fh:
            m = HEX_RE.search(line)
            if not m:
                continue
            hx = m.group(1)
            if len(hx) % 2:
                hx = hx[:-1]
            try:
                data = bytes.fromhex(hx)
            except ValueError:
                continue
            ts = line[1:line.find("]")] if line.startswith("[") else "?"
            res = "?"
            rm = re.search(r"res=(0x[0-9a-f]+)", line)
            if rm:
                res = rm.group(1)
            tag = "usr" if " usr dst=" in line else ("unmap" if "unmap" in line else "?")
            bm = BYTES_RE.search(line)
            nb = int(bm.group(1)) if bm else len(data)
            yield ts, res, tag, data, nb


def main():
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return
    path = args[0]
    targets = [-2.7905433, -0.10000125, 1.56969, 2.7905433]
    tol = 0.001
    ctx = 8
    i = 1
    while i < len(args):
        if args[i] == "--targets":
            targets = [float(x) for x in args[i + 1].split(",")]
            i += 2
        elif args[i] == "--tol":
            tol = float(args[i + 1])
            i += 2
        elif args[i] == "--ctx":
            ctx = int(args[i + 1])
            i += 2
        else:
            i += 1

    print(f"targets={targets} tol={tol}")
    hits = defaultdict(int)          # target -> count of payloads containing it
    examples = defaultdict(list)     # target -> [(ts,res,tag,offset_float_index)]
    n_payloads = 0
    n_floats = 0

    for ts, res, tag, data, nb in parse(path):
        n_payloads += 1
        n = min(len(data), nb)
        nf = n // 4
        n_floats += nf
        if nf < 4:
            continue
        f = struct.unpack_from("<" + "f" * nf, data, 0)
        for t in targets:
            for k in range(nf):
                if abs(f[k] - t) <= tol:
                    hits[t] += 1
                    if len(examples[t]) < 6:
                        examples[t].append((ts, res, tag, k, nb))

    print(f"payloads={n_payloads} floats_scanned={n_floats}")
    for t in targets:
        print(f"\n--- target {t}: {hits[t]} payload-occurrences ---")
        for ts, res, tag, k, nb in examples[t]:
            print(f"  ts={ts} {tag} res={res} float_idx={k} (byte {k*4}) bytes={nb}")


if __name__ == "__main__":
    main()