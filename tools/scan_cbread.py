"""Scan bind-time constant-buffer readback payloads for camera matrices.

These lines come from the SetConstantBuffers hook, not from Map/Unmap, so the
scanner's own regexes do not cover them:

    [ts] [d3d11.dll] taa: [cbread] b2 hook vsslot0 cb=0xee1c258 bytes=192 hex=...

Every 4-byte-aligned 4x4 window is classified with the same projection/view tests
the Map/Unmap scanner uses, then grouped by matrix content so a matrix seen in
several buffers aggregates into one candidate. Matrices that differ between
samples of the same buffer are the camera; a constant one is the projection.

Usage: scan_cbread.py LOG [--burst N] [--kind proj|view|both] [--top N]
"""

import re
import struct
import sys
from collections import defaultdict

sys.path.insert(0, "C:/vibedev/fc3_taa/tools")
from scan_proj_matrices import classify, fov_score  # noqa: E402

LINE_RE = re.compile(
    r"\[cbread\] b(?P<burst>\d+) hook (?P<stage>vs|ps)slot(?P<slot>\d+)"
    r" cb=(?P<cb>0x[0-9a-f]+) bytes=(?P<nbytes>\d+) hex=(?P<hex>[0-9a-f]+)"
)


def floats(hexstr):
    """Little-endian float32 list; a trailing odd byte is dropped."""
    n = len(hexstr) // 8
    raw = bytes.fromhex(hexstr[: n * 8])
    return list(struct.unpack(f"<{n}f", raw))


def windows(f):
    """Yield (offset, 16 floats) for every 4-byte-aligned 4x4 window."""
    for off in range(0, len(f) - 15):
        yield off, f[off:off + 16]


def main():
    args = sys.argv[1:]
    log = None
    burst = None
    kind = "both"
    top = 12
    i = 0
    while i < len(args):
        a = args[i]
        if a == "--burst":
            burst = int(args[i + 1]); i += 2
        elif a == "--kind":
            kind = args[i + 1]
            if kind not in ("proj", "view", "both"):
                raise SystemExit(f"bad --kind {kind!r}")
            i += 2
        elif a == "--top":
            top = int(args[i + 1]); i += 2
        else:
            log = a; i += 1
    if not log:
        raise SystemExit("need a log path")

    stats = defaultdict(lambda: {"res": set(), "slots": set(), "n": 0,
                                 "samples": [], "off": set()})
    lines = 0
    payloads = 0
    with open(log, "r", errors="replace") as fh:
        for line in fh:
            m = LINE_RE.search(line)
            if not m:
                continue
            if burst is not None and int(m.group("burst")) != burst:
                continue
            lines += 1
            f = floats(m.group("hex"))
            if len(f) < 16:
                continue
            payloads += 1
            cb = m.group("cb")
            slot = f"{m.group('stage')}{m.group('slot')}"
            for off, w in windows(f):
                if max(abs(v) for v in w) > 1e6:
                    continue
                got = classify(w)
                if not got:
                    continue
                k, orient = got
                if kind != "both" and k != kind:
                    continue
                key = (tuple(round(v, 6) for v in w), k, orient)
                s = stats[key]
                s["res"].add(cb)
                s["slots"].add(slot)
                s["off"].add(off)
                s["n"] += 1
                s["samples"].append(w)

    print(f"== {log}\npayload_lines={lines} windows_scanned={payloads} "
          f"unique_keys={len(stats)}")
    if not stats:
        print("no candidates")
        return

    # Rank by how many distinct buffers the matrix appears in, then by sample count.
    ranked = sorted(stats.items(),
                    key=lambda kv: (len(kv[1]["res"]), kv[1]["n"]), reverse=True)
    for key, s in ranked[:top]:
        w = key[0]
        extra = ""
        if key[1] == "proj":
            fov, inv_aspect = fov_score(list(w), key[2])
            extra = f" fov~{fov:.1f}deg inv_aspect~{inv_aspect:.4f}"
        # Does this matrix differ across its own samples? A moving camera does.
        first = s["samples"][0]
        varies = any(any(abs(a - b) > 1e-6 for a, b in zip(first, o))
                     for o in s["samples"][1:])
        print(f"  [{key[1]}/{key[2]}] distinct_res={len(s['res'])} "
              f"samples={s['n']} slots={sorted(s['slots'])} "
              f"offs={sorted(s['off'])[:8]} varies={varies}{extra}")
        print(f"      [{', '.join(str(round(v, 6)) for v in w)}]")
        if varies:
            for o in s["samples"][1:4]:
                print(f"      then [{', '.join(str(round(v, 6)) for v in o)}]")


if __name__ == "__main__":
    main()