"""Locate the camera matrix in bind-time constant-buffer readback.

Two things sank the earlier attempts, both fixed here:

* Filtering was per-buffer. Large cbuffer tails are uninitialised and read back as
  NaN, so a whole-buffer finiteness test threw away 957 of 1679 samples whose
  first 16 floats were perfectly good. Windows are filtered individually now.
* Ranking was by distinct-resource count, which favours constant padding. A camera
  matrix is the buffer content that *moves*, so rank by how much a window changes
  across the time-ordered samples of the same slot.

Usage: find_camera.py LOG [--slot vs0] [--top N] [--min-distinct N]
"""

import math
import re
import struct
import sys
from collections import defaultdict

sys.path.insert(0, "C:/vibedev/fc3_taa/tools")
from scan_proj_matrices import classify  # noqa: E402

LINE_RE = re.compile(
    r"\[cbread\] b(?P<burst>\d+) hook (?P<stage>vs|ps)slot(?P<slot>\d+)"
    r" cb=(?P<cb>0x[0-9a-f]+) bytes=(?P<nbytes>\d+) hex=(?P<hex>[0-9a-f]+)"
)

LIMIT = 1e6


def floats(hexstr):
    n = len(hexstr) // 8
    return list(struct.unpack(f"<{n}f", bytes.fromhex(hexstr[: n * 8])))


def usable(w):
    """Finite and bounded — a NaN anywhere disqualifies the whole window."""
    return all(math.isfinite(v) and abs(v) < LIMIT for v in w)


def main():
    args = sys.argv[1:]
    log = None
    only_slot = None
    top = 10
    min_distinct = 3
    i = 0
    while i < len(args):
        a = args[i]
        if a == "--slot":
            only_slot = args[i + 1]; i += 2
        elif a == "--top":
            top = int(args[i + 1]); i += 2
        elif a == "--min-distinct":
            min_distinct = int(args[i + 1]); i += 2
        else:
            log = a; i += 1
    if not log:
        raise SystemExit("need a log path")

    groups = defaultdict(list)  # "vs0" -> [(ts, cb, floats), ...]
    total = kept = 0
    with open(log, "r", errors="replace") as fh:
        for line in fh:
            m = LINE_RE.search(line)
            if not m:
                continue
            total += 1
            f = floats(m.group("hex"))
            if len(f) < 16:
                continue
            key = f"{m.group('stage')}{m.group('slot')}"
            if only_slot and key != only_slot:
                continue
            groups[key].append((int(line[1:14]), m.group("cb"), f))
            kept += 1

    print(f"payloads={total} usable_for_slot={kept} slots={len(groups)}")

    cands = []
    for slot, samples in groups.items():
        # Windows keyed by their offset within the buffer; buffers of differing
        # length are kept apart so an offset means the same thing throughout.
        by_len = defaultdict(lambda: defaultdict(list))
        for ts, cb, f in samples:
            for off in range(0, len(f) - 15):
                w = f[off:off + 16]
                if not usable(w):
                    continue
                by_len[len(f)][off].append((ts, cb, w))

        for blen, offs in by_len.items():
            for off, entries in offs.items():
                distinct = {tuple(w) for _, _, w in entries}
                if len(distinct) < min_distinct:
                    continue
                # Motion: largest jump between consecutive samples of one buffer.
                motion = 0.0
                for j in range(len(entries) - 1):
                    if entries[j][1] != entries[j + 1][1]:
                        continue
                    a, b = entries[j][2], entries[j + 1][2]
                    motion = max(motion, max(abs(p - q) for p, q in zip(a, b)))
                nres = len({cb for _, cb, _ in entries})
                cands.append({"slot": slot, "off": off, "len": blen,
                              "n": len(entries), "distinct": len(distinct),
                              "res": nres, "motion": motion,
                              "first": entries[0][2], "last": entries[-1][2]})

    # Most-distinct first: a camera matrix takes a new value nearly every frame.
    cands.sort(key=lambda d: (d["distinct"], d["motion"]), reverse=True)
    print(f"candidate windows={len(cands)}")
    for d in cands[:top]:
        got = classify(d["last"])
        print(f"  {d['slot']} off={d['off']} buflen={d['len']} "
              f"samples={d['n']} distinct={d['distinct']} res={d['res']} "
              f"motion={d['motion']:.6g} class={got[0] if got else '-'}")
        print(f"      first [{', '.join(f'{v:.6g}' for v in d['first'])}]")
        print(f"      last  [{', '.join(f'{v:.6g}' for v in d['last'])}]")


if __name__ == "__main__":
    main()