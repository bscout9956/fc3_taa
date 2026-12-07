"""Find CPU-authored buffer offsets whose contents change while the camera moves.

Everything static (projection, light setups, per-object data) is identical between
samples. Whatever the camera drives has to differ. So: take only the payloads
recorded after the F10 gate opened -- boot and load occupy most of a log's timeline
and comparing them against gameplay conflates the era with camera motion -- then
for each (channel, byte-length, float index) report how wide its value range got.

No structural assumption about matrices: it does not care whether the camera data is
a view matrix, a view-projection, or a position plus direction triple.

Plausibility matters. Raw float32 views of pointer-sized integers and untouched
memory produce values like 4.19e9 and 1e-39, which dominate any range ranking and
are never camera data, so magnitudes outside a generous band are dropped.

Usage: python tools/scan_delta.py LOG [--top N] [--min-range EPS] [--all]
"""
import math
import re
import struct
import sys
from collections import defaultdict

HEX_RE = re.compile(r"hex=([0-9a-f]+)")
MARKER_RE = re.compile(r"### MARKER key=F10 ts_ms=(\d+)")
# res= is the unmap/usr channel, cb= the bind-time readback channel.
RES_RE = re.compile(r"(?:res|cb|dst)=(0x[0-9a-f]+)")


def marker_ts(path):
    last = None
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        for line in fh:
            m = MARKER_RE.search(line)
            if m:
                last = int(m.group(1))
    return last


def channel(line):
    if "cbread" in line:
        return "cbread"
    if "usr dst=" in line:
        return "usr"
    if "unmap" in line:
        return "unmap"
    return "?"


def plausible(v, max_abs):
    """Band wide enough for matrix entries and world translations, narrow enough to
    exclude float32 views of pointers and counters, which otherwise top every ranking."""
    return math.isfinite(v) and 1e-6 < abs(v) < max_abs


def read(path, since):
    out = []
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        for line in fh:
            if "hex=" not in line or not line.startswith("["):
                continue
            try:
                ts = int(line[1:line.find("]")])
            except ValueError:
                continue
            if since is not None and ts < since:
                continue
            m = HEX_RE.search(line)
            hx = m.group(1)
            if len(hx) % 2:
                hx = hx[:-1]
            try:
                data = bytes.fromhex(hx)
            except ValueError:
                continue
            rm = RES_RE.search(line)
            bm = re.search(r"bytes=(\d+)/(\d+)", line)
            nb = int(bm.group(1)) if bm else len(data)
            out.append((ts, channel(line), rm.group(1) if rm else "?", data, nb))
    return out


def main():
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return
    path = args[0]
    top, min_range, max_abs, chan = 25, 1e-4, 1e6, None
    i = 1
    while i < len(args):
        if args[i] == "--top":
            top = int(args[i + 1]); i += 2
        elif args[i] == "--min-range":
            min_range = float(args[i + 1]); i += 2
        elif args[i] == "--max-abs":
            max_abs = float(args[i + 1]); i += 2
        elif args[i] == "--chan":
            chan = args[i + 1]; i += 2
        else:
            i += 1

    since = marker_ts(path)
    print(f"F10 gate at {since}" if since else "no F10 marker; scanning whole log")
    recs = read(path, since)
    print(f"gated payloads={len(recs)}")
    if not recs:
        return

    # (channel, byte length) -> per-float-index statistics
    stats = defaultdict(lambda: defaultdict(list))
    counts = defaultdict(int)
    for ts, ch, res, data, nb in recs:
        if chan is not None and ch != chan:
            continue
        n = min(len(data), nb)
        nf = n // 4
        if nf < 4:
            continue
        counts[(ch, n)] += 1
        f = struct.unpack_from("<" + "f" * nf, data, 0)
        for k in range(nf):
            v = f[k]
            if plausible(v, max_abs):
                stats[(ch, n)][k].append(v)

    rows = []
    for key, per in stats.items():
        for k, vals in per.items():
            if len(vals) < 3:
                continue
            lo, hi = min(vals), max(vals)
            rng = hi - lo
            if rng >= min_range:
                rows.append((rng, key, k, lo, hi, len(vals)))

    rows.sort(reverse=True)
    print(f"{len(rows)} float indices with range >= {min_range}")
    print("\nchannel/size sample counts: "
          + ", ".join(f"{c}/{n}={v}" for (c, n), v in sorted(counts.items())))
    for rng, (ch, n), k, lo, hi, cnt in rows[:top]:
        print(f"\n--- {ch} bytes={n} float_idx={k} (byte {k*4}) "
              f"range={rng:.8g} [{lo:.8g} .. {hi:.8g}] n={cnt} ---")


if __name__ == "__main__":
    main()