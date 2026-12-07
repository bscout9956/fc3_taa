"""Scan unmap hex dumps for structural 4x4 matrix candidates (projection / view).

Structural detector. Both memory layouts are tried (row-major and column-major),
and within each layout both the final-row and final-column w-vector conventions,
since the transform convention decides which one carries w:

  projection: w vector = [0, 0, +/-1, 0] with the top two rows' w-column entries
              ~ 0, and m[0][0] / m[1][1] in [0.3, 5.0]
  view:       w vector = [0, 0, 0, 1] and upper 3x3 fully orthonormal
              (unit row norms AND pairwise row dot products ~ 0)

A combined view*projection has neither structure, so use --kind generic to rank
arbitrary non-identity windows by distinct-resource repetition instead.

Ranking hints (not gates):
  - fov: m[1][1] = 1/tan(fov/2); FC3 default ~60 deg => ~1.732
  - aspect-consistency: m[0][0]/m[1][1] ~= 9/16
  - distinct-res count: the camera view-projection is per-frame, so it repeats across
    many different CB resources/draws, whereas object matrices differ per draw.

Usage: python tools/scan_proj_matrices.py [logfile ...] [--top N]
       [--kind proj|view|both|generic] [--layout]
"""
import math
import re
import struct
import sys
from collections import defaultdict

LINE_RE = re.compile(
    r"\[(?P<ts>\d+)\]\s+(?:\[(?P<inst>[^\]]+)\]\s+)?"
    # "cb" marks buffers bound at a hooked stage, "cand" the widened set;
    # older logs have no tag at all.
    # the leading space of " res=" is shared: tagged logs read "unmap cb res=" and
    # older untagged ones read "unmap res=", so both match this one pattern.
    r"unmap(?: (?P<tag>cb|cand))? res=(?P<res>\S+) sub=(?P<sub>\d+) type=(?P<type>\d+) data=(?P<data>\S+)"
    r"(?: bytes=(?P<bw>\d+)/(?P<total>\d+))?"
    r"(?: hex=(?P<hex>[0-9a-f]+))?"
)

# UpdateSubresource is the other channel that carries CPU-authored CB contents, and
# a camera matrix uploaded this way never appears in an unmap dump. Its line has no
# `data=` pointer, so that group stays optional and the two regexes are tried in turn.
USR_RE = re.compile(
    r"\[(?P<ts>\d+)\]\s+(?:\[(?P<inst>[^\]]+)\]\s+)?"
    r"usr dst=(?P<res>\S+) sub=(?P<sub>\d+) row=(?P<row>\d+) depth=(?P<depth>\d+)"
    r"(?: bound=(?P<bound>\w+))?"
    r"(?: data=(?P<data>\S+))?"
    r"(?: bytes=(?P<bw>\d+)/(?P<total>\d+))?"
    r"(?: hex=(?P<hex>[0-9a-f]+))?"
)


def match_dump(line):
    return LINE_RE.match(line) or USR_RE.match(line)



def plausible_scale(v):
    return 0.3 <= abs(v) <= 5.0


def is_identity(f, eps=1e-6):
    """Epsilon form: an exact == test lets float noise through as 'not identity'."""
    return all(abs(f[i] - (1.0 if i in (0, 5, 10, 15) else 0.0)) < eps for i in range(16))


def is_all_zero(f, eps=1e-6):
    return max(abs(v) for v in f) < eps


def classify(f):
    """Return ('proj'|'view', orientation) if the 16 floats form a matrix, else None.

    The w-producing row is the logical 4th row in both conventions, so in memory
    it occupies indices [12,13,14,15] (row-major) or [3,7,11,15] (column-major).
    A perspective projection puts its +/-1 in the z column of that row:
    index 14 row-major, index 11 column-major. m[3][3] stays 0.
    """
    for orient in ("row", "col"):
        # group 0 is the logical row 3 in row-major / column 3 in column-major;
        # group 1 is the reverse. Either can be the w-producing vector.
        for base in ((12, 13, 14, 15), (3, 7, 11, 15)):
            w = [f[i] for i in base]
            # The top two rows' w-column entries must be zero in a conventional
            # perspective projection. Index 3/7 is row-major, 12/13 column-major.
            top_w = [f[3], f[7]] if orient == "row" else [f[12], f[13]]
            rows = []
            for r in range(3):
                if orient == "row":
                    rows.append(f[r * 4:r * 4 + 3])
                else:
                    rows.append([f[c * 4 + r] for c in range(3)])
            # projection: w row = [0, 0, +-1, 0]; z column holds the +-1.
            # Only the X/Y axis rows and the near/far row are constrained, so
            # projection jitter (which perturbs m[2][0..1]) still matches.
            if (abs(w[0]) < 1e-6 and abs(w[1]) < 1e-6
                    and abs(w[3]) < 1e-6 and abs(abs(w[2]) - 1.0) < 1e-4
                    and abs(rows[0][1]) < 1e-3 and abs(rows[0][2]) < 1e-3
                    and abs(rows[1][0]) < 1e-3 and abs(rows[1][2]) < 1e-3
                    and abs(top_w[0]) < 1e-3 and abs(top_w[1]) < 1e-3):
                if plausible_scale(f[0]) and plausible_scale(f[5]):
                    return ("proj", orient)
            # view: w vector = [0, 0, 0, 1], upper-left 3x3 fully orthonormal
            if all(abs(x) < 1e-6 for x in w[:3]) and abs(w[3] - 1.0) < 1e-6:
                if is_orthonormal(rows):
                    return ("view", orient)
    return None


def is_orthonormal(rows):
    """Unit norms AND mutually perpendicular rows — norms alone admit [1,0,0]x3."""
    for i in range(3):
        if abs(sum(x * x for x in rows[i]) - 1.0) >= 0.01:
            return False
        for j in range(i + 1, 3):
            if abs(sum(rows[i][k] * rows[j][k] for k in range(3))) >= 0.01:
                return False
    return True


def fov_score(f, orient):
    """Ranking hint: how close m[1][1] is to FC3's ~60 deg FOV, plus aspect check."""
    m11 = f[5]  # m[1][1] is index 5 in either orientation
    if m11 == 0.0:
        return None
    fov = 2.0 * math.atan(1.0 / abs(m11)) * 180.0 / math.pi
    # abs: a negative vertical scale would otherwise report a negative 1/aspect.
    return (fov, abs(f[0] / m11))  # second value is 1/aspect, not aspect


def main():
    args = sys.argv[1:]
    top = 20
    kind = "both"
    layout = False
    logs = []
    i = 0
    while i < len(args):
        a = args[i]
        if a == "--top":
            top = int(args[i + 1])
            i += 2
            continue
        if a == "--kind":
            kind = args[i + 1]
            # A typo like "pro" would silently yield zero candidates, which is
            # indistinguishable from a real negative result.
            if kind not in ("proj", "view", "both", "generic"):
                raise SystemExit(f"bad --kind {kind!r} (want proj|view|both|generic)")
            i += 2
            continue
        if a == "--layout":
            layout = True
            i += 1
            continue
        logs.append(a)
        i += 1
    if not logs:
        logs = [r"C:\vibedev\fc3_taa\logs\proxy.log"]

    if layout:
        for log in logs:
            show_layout(log, top)
        return

    for log in logs:
        scan(log, top, kind)


def show_layout(log, top):
    """Print, per distinct CB resource, the first dump's floats so contents can be eyeballed."""
    seen = {}
    order = []
    with open(log, "r", errors="replace") as fh:
        for line in fh:
            m = match_dump(line)
            if not m:
                continue
            hexs = m.group("hex")
            if not hexs:
                continue
            res = m.group("res")
            if res in seen:
                continue
            try:
                data = bytes.fromhex(hexs)
            except ValueError:
                continue
            seen[res] = (m.group("bw"), data, m.group("ts"))
            order.append(res)
    print(f"== {log}  distinct dumped resources: {len(order)}")
    for res in order[:top]:
        width, data, ts = seen[res]
        n = min(len(data), 64)
        floats = struct.unpack_from(f"<{n // 4}f", data, 0)
        body = " ".join(f"{v:.5g}" for v in floats)
        print(f"  res={res} bytes={width} ts={ts}")
        print(f"      {body}")


def scan(log, top, kind):
    # key: (tuple_of_floats,) -> aggregated stats
    stats = defaultdict(lambda: {
        "count": 0, "res": set(), "data": set(), "offs": set(),
        "first_ts": None, "kind": None, "orient": None,
    })
    lines = 0
    hexed = 0
    windows = 0
    try:
        fh = open(log, "r", errors="replace")
    except OSError as e:
        print(f"!! cannot open {log}: {e}")
        return
    with fh:
        for line in fh:
            lines += 1
            m = match_dump(line)
            if not m:
                continue
            hexs = m.group("hex")
            if not hexs:
                continue
            hexed += 1
            try:
                data = bytes.fromhex(hexs)
            except ValueError:
                continue
            ts, res, data_ptr = m.group("ts"), m.group("res"), m.group("data")
            for off in range(0, max(0, len(data) - 63), 4):
                f = struct.unpack_from("<16f", data, off)
                if not all(math.isfinite(v) and abs(v) <= 1e6 for v in f):
                    continue
                if kind == "generic":
                    # structure-free: rank any non-identity window by repetition.
                    # Safety net so an over-strict classifier cannot fake a negative.
                    # An all-zero window is not identity, so without this check
                    # padding outranks the real camera matrix.
                    if is_identity(f) or is_all_zero(f):
                        continue
                    kindname, orient = "generic", "-"
                else:
                    c = classify(f)
                    if c is None:
                        continue
                    kindname, orient = c
                    if kind != "both" and kind != kindname:
                        continue
                windows += 1
                # off is deliberately NOT part of the key: the same matrix in three
                # different CBs at three different offsets must aggregate into one
                # entry, or the distinct-resource ranking is meaningless.
                key = (tuple(f), kindname, orient)
                s = stats[key]
                s["count"] += 1
                s["res"].add(res)
                s["data"].add(data_ptr)
                s["offs"].add(off)
                if s["first_ts"] is None:
                    s["first_ts"] = ts

    print(f"== {log}")
    print(f"lines={lines} with_hex={hexed} matrix_windows={windows} unique_keys={len(stats)}")
    if not stats:
        print("  (no candidates)")
        return

    rows = []
    for key, s in stats.items():
        f = list(key[0])
        kindname, orient = key[1], key[2]
        hint = fov_score(f, orient) if kindname == "proj" else None
        rows.append((len(s["res"]), s["count"], kindname, orient, hint, f, s))

    # Rank by number of DISTINCT resources sharing the matrix (camera VP repeats across draws)
    rows.sort(key=lambda r: (-r[0], -r[1]))
    for resn, cnt, kindname, orient, hint, f, s in rows[:top]:
        body = ", ".join(f"{v:.6g}" for v in f)
        hinttxt = ""
        if hint:
            hinttxt = f" fov~{hint[0]:.1f}deg inv_aspect~{hint[1]:.3f}"
        offs = ",".join(str(o) for o in sorted(s["offs"]))
        print(f"  [{kindname}/{orient}] distinct_res={resn} dumps={cnt} off={offs}{hinttxt}")
        print(f"      [{body}]")


if __name__ == "__main__":
    main()
