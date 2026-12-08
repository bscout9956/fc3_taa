#!/usr/bin/env python3
"""Offline fingerprint search over CBREAD hex payloads in a proxy log.

The camera's projection constants are build-independent: m22 and m23 derive from
the near/far planes (near=0.1, far=7692), so a buffer carrying them is carrying
the camera regardless of which build produced the log. This scans every logged
payload for that signature and reports where it appears and whether it moves.

Usage: cbfingerprint.py <logfile> [--near-tol 1e-4] [--show N]
"""
import re
import struct
import sys
from collections import defaultdict

# near=0.1, far=7692 -> these are the projection endpoints we measured.
# |m23/m22| = near, |m23/(1+m22)| = far. Solve for the pair.
M22 = -1.000013
M23 = -0.100001

LINE = re.compile(
    r"\[(\d+)\]\s+\[[^\]]+\]\s+taa: \[cbread\]\s+(b\d+)\s+(hook\s+(vs|ps)slot(\d+)|frame=(\d+)\s+(vs|ps)slot(\d+))"
    r"\s+cb=(0x[0-9a-f]+)\s+bytes=(\d+)\s+hex=([0-9a-f]*)"
)


def parse_args(argv):
    if not argv:
        sys.exit("usage: cbfingerprint.py <logfile> [--near-tol T] [--show N]")
    log = argv[0]
    tol = 1e-4
    show = 12
    i = 1
    while i < len(argv):
        if argv[i] == "--near-tol":
            tol = float(argv[i + 1])
            i += 2
        elif argv[i] == "--show":
            show = int(argv[i + 1])
            i += 2
        else:
            sys.exit(f"unknown arg {argv[i]}")
    return log, tol, show


def floats(buf):
    n = len(buf) // 4
    return list(struct.unpack_from("<%df" % n, buf, 0)) if n else []


def main():
    log, tol, show = parse_args(sys.argv[1:])
    hits = []
    payloads = defaultdict(list)  # (stage, slot) -> [(ts, cb, nfloat, buf)]
    total = 0

    with open(log, "r", errors="replace") as f:
        for line in f:
            if "[cbread]" not in line or "hex=" not in line:
                continue
            m = LINE.search(line)
            if not m:
                continue
            total += 1
            ts = int(m.group(1))
            burst = m.group(2)
            if m.group(4):
                stage, slot = m.group(4), int(m.group(5))
            else:
                stage, slot = m.group(7), int(m.group(8))
            cb = m.group(9)
            nbytes = int(m.group(10))
            buf = bytes.fromhex(m.group(11))
            if len(buf) != nbytes:
                continue
            key = (stage, slot)
            payloads[key].append((ts, burst, cb, buf))

            fv = floats(buf)
            for i, v in enumerate(fv):
                if abs(v - M22) > tol:
                    continue
                # m22 and m23 are adjacent in row-major, 4 apart in column-major.
                for off, layout in ((1, "row-major"), (4, "col-major")):
                    if i + off < len(fv) and abs(fv[i + off] - M23) <= tol:
                        hits.append((ts, burst, stage, slot, cb, i * 4, layout, v, fv[i + off]))

    print(f"parsed {total} cbread payloads across {len(payloads)} (stage,slot) groups")
    print(f"signature m22~{M22} m23~{M23} tol={tol}")
    print(f"hits: {len(hits)}")
    print()

    if hits:
        print("=== signature hits (first %d) ===" % show)
        for h in hits[:show]:
            ts, burst, stage, slot, cb, boff, layout, a, b = h
            print(f"  ts={ts} {burst} {stage}slot{slot} cb={cb} byte_off={boff} {layout} m22={a:.6f} m23={b:.6f}")
        print()
        by = defaultdict(int)
        for h in hits:
            by[(h[2], h[3])] += 1
        print("=== hits grouped by (stage,slot) ===")
        for k, v in sorted(by.items(), key=lambda kv: -kv[1]):
            print(f"  {k[0]}slot{k[1]}: {v}")
        print()
        # Does the signature-bearing content change over time?
        print("=== distinct payloads carrying the signature ===")
        sig = defaultdict(set)
        for h in hits:
            sig[(h[2], h[3], h[5])].add(h)
        for k, v in sorted(sig.items(), key=lambda kv: -len(kv[1]))[:show]:
            print(f"  {k[0]}slot{k[1]} off={k[2]}: {len(v)} distinct readings")
    else:
        print("NO SIGNATURE HITS — the logged CBs do not carry the projection pair.")

    print()
    print("=== payload variety per (stage,slot) ===")
    for key in sorted(payloads, key=lambda k: -len(payloads[k])):
        entries = payloads[key]
        uniq = len({e[3] for e in entries})
        sizes = sorted({len(e[3]) for e in entries})
        ts0, ts1 = entries[0][0], entries[-1][0]
        span = (ts1 - ts0) / 1000.0
        print(
            f"  {key[0]}slot{key[1]}: n={len(entries)} distinct={uniq} "
            f"sizes={sizes[:4]}{'...' if len(sizes) > 4 else ''} span={span:.1f}s"
        )

    print()
    print("=== most-volatile groups: does content change frame to frame? ===")
    for key in sorted(payloads, key=lambda k: -len({e[3] for e in payloads[k]}))[:show]:
        entries = payloads[key]
        prev = None
        changes = 0
        first_change_ts = None
        for e in entries:
            if prev is not None and e[3] != prev:
                changes += 1
                if first_change_ts is None:
                    first_change_ts = e[0]
            prev = e[3]
        span = (entries[-1][0] - entries[0][0]) / 1000.0
        rate = changes / span if span > 0 else 0
        print(f"  {key[0]}slot{key[1]}: {changes} changes over {span:.1f}s ({rate:.1f}/s)")


if __name__ == "__main__":
    main()