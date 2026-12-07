"""Dump every hex payload the log recorded for one resource, as float rows.

Usage: python tools/dump_res.py LOG 0x46c6c0d8 [--limit N] [--off FLOAT] [--rows N]
"""
import re
import struct
import sys

HEX_RE = re.compile(r"hex=([0-9a-f]+)")


def main():
    path, res = sys.argv[1], sys.argv[2]
    limit, off, rows = 6, 0, 16
    args = sys.argv[3:]
    i = 0
    while i < len(args):
        if args[i] == "--limit":
            limit = int(args[i + 1]); i += 2
        elif args[i] == "--off":
            off = int(args[i + 1]) * 4; i += 2
        elif args[i] == "--rows":
            rows = int(args[i + 1]); i += 2
        else:
            i += 1

    seen = []
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        for line in fh:
            if f"res={res}" not in line:
                continue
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
            ts = line[1:line.find("]")]
            bm = re.search(r"bytes=(\d+)/(\d+)", line)
            nb = int(bm.group(1)) if bm else len(data)
            seen.append((ts, data, nb))

    print(f"{res}: {len(seen)} payloads")
    sigs = {}
    for ts, data, nb in seen:
        sig = data[:min(len(data), nb)]
        sigs.setdefault(sig, []).append(ts)
    print(f"distinct payloads: {len(sigs)}")

    for n, (sig, tss) in enumerate(sorted(sigs.items(), key=lambda kv: -len(kv[1]))[:limit]):
        print(f"\n=== payload {n}: {len(tss)} dumps, first ts={tss[0]} last ts={tss[-1]} bytes={len(sig)} ===")
        nf = len(sig) // 4
        f = struct.unpack_from("<" + "f" * nf, sig, 0)
        start = off // 4
        for r in range(start, min(nf, start + rows * 4), 4):
            row = f[r:r + 4]
            print(f"  [{r:3d}] " + "  ".join(f"{v:14.8g}" for v in row))


if __name__ == "__main__":
    main()