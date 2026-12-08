#!/usr/bin/env python3
"""Faithful Python port of taaproxy/src/camera.rs `decode`, for offline analysis.

The Rust decode is the authority on what counts as a camera. This mirrors it guard
for guard so a logged CBREAD payload can be tested without rebuilding or running
the game. `--selftest` validates the port against `head=[...]` values recorded in
real logs, which is the only reason to trust it on a payload that decodes to nothing.

Usage:
  camdecode.py --selftest
  camdecode.py <logfile>                          # decode every payload, report rejects
  camdecode.py --group <logfile> <vs|ps> <slot>   # timeline of one slot
  camdecode.py --cost <logfile>                   # readback cost distribution
"""
import glob
import os
import re
import struct
import sys
from collections import defaultdict

POS_IDX = 152
ORTHO_TOL = 1e-3

# frame=, seq= and ms= are each optional: older logs predate them, and seq= was added
# after frame= proved unreliable. Each is its own group so a log missing any of them
# still parses, and seq= lets reads be ordered when frame= stalls.
LINE = re.compile(
    r"\[(\d+)\]\s+\[[^\]]+\]\s+taa: \[cbread\]\s+(?P<label>.+?)"
    r"\s+cb=(?P<cb>0x[0-9a-f]+)"
    r"(?:\s+frame=(?P<frame>\d+))?"
    r"(?:\s+seq=(?P<seq>\d+))?"
    r"(?:\s+ms=(?P<ms>\d+))?"
    r"\s+bytes=(?P<bytes>\d+)\s+hex=(?P<hex>[0-9a-f]*)"
)
SLOT = re.compile(r"(vs|ps)slot(\d+)")


def norm3(v):
    return (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]) ** 0.5


def dot3(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def decode(f, m11_sign=1.0):
    """Returns (ok, camera-or-reason). Mirrors camera.rs::decode exactly."""
    if len(f) < POS_IDX + 4:
        return False, "short"
    if f[POS_IDX + 3] != 1.0:
        return False, "pos_w"
    if f[3] != 0.0 or f[7] != 0.0 or f[15] != 0.0:
        return False, "w_col"

    head = [[f[r * 4], f[r * 4 + 1], f[r * 4 + 2]] for r in range(4)]
    m00 = norm3(head[0])
    m11_abs = norm3(head[1])
    n3 = dot3(head[3], head[3])
    if not (m00 > 1e-4 and m11_abs > 1e-4 and n3 > 1e-8):
        return False, "norms"

    m22 = -dot3(head[2], head[3]) / n3
    m23 = f[11]
    if not (abs(m23) < 1.0 and abs(m22) > 1e-4):
        return False, "m22m23"

    pos = [f[POS_IDX], f[POS_IDX + 1], f[POS_IDX + 2]]
    if pos[0] == 0.0 and pos[1] == 0.0 and pos[2] == 0.0:
        return False, "identity"

    s = m11_sign
    r = [
        [head[0][0] / m00, head[0][1] / m00, head[0][2] / m00],
        [s * head[1][0] / m11_abs, s * head[1][1] / m11_abs, s * head[1][2] / m11_abs],
        [-head[3][0], -head[3][1], -head[3][2]],
    ]
    for i in range(3):
        if abs(norm3(r[i]) - 1.0) > ORTHO_TOL:
            return False, "ortho_norm"
        for j in range(i + 1, 3):
            if abs(dot3(r[i], r[j])) > ORTHO_TOL:
                return False, "ortho_dot"
    return True, {"m00": m00, "m11": s * m11_abs, "m22": m22, "m23": m23,
                  "r": r, "pos": pos}


def parse(line):
    m = LINE.search(line)
    if not m:
        return None
    sm = SLOT.search(m.group("label"))
    hexs = m.group("hex")
    try:
        buf = bytes.fromhex(hexs)
    except ValueError:
        return None
    return {
        "ts": int(m.group(1)),
        "label": m.group("label"),
        "cb": m.group("cb"),
        "frame": int(m.group("frame")) if m.group("frame") else None,
        "ms": int(m.group("ms")) if m.group("ms") else None,
        "bytes": int(m.group("bytes")),
        "buf": buf,
        "stage": sm.group(1) if sm else "?",
        "slot": int(sm.group(2)) if sm else -1,
    }


def to_floats(buf):
    n = len(buf) // 4
    return list(struct.unpack_from("<%df" % n, buf, 0)) if n else []


HEAD_LINE = re.compile(r"head=\[([0-9a-f ]+)\]")
VAL_LINE = re.compile(r"m00=([-\d.]+)\s+m11=([-\d.]+)")


def selftest():
    """Validate the port against head=... values recorded by the Rust decode."""
    logs = sorted(glob.glob("C:/vibedev/fc3_taa/logs/*.log"),
                  key=os.path.getmtime, reverse=True)
    checked = mismatch = 0
    for path in logs[:14]:
        with open(path, "r", errors="replace") as fh:
            for line in fh:
                if "OK pos=" not in line:
                    continue
                hm, vm = HEAD_LINE.search(line), VAL_LINE.search(line)
                if not (hm and vm):
                    continue
                bits = [int(x, 16) for x in hm.group(1).split()]
                if len(bits) < 8:
                    continue
                f = [struct.unpack("<f", struct.pack("<I", b))[0] for b in bits]
                # head= carries 8 floats, so only rows 0 and 1 are recoverable.
                head = [[f[r * 4], f[r * 4 + 1], f[r * 4 + 2]] for r in range(2)]
                m00, m11 = norm3(head[0]), norm3(head[1])
                e00, e11 = float(vm.group(1)), float(vm.group(2))
                checked += 1
                if abs(abs(m00) - abs(e00)) > 2e-4 or abs(abs(m11) - abs(e11)) > 2e-4:
                    mismatch += 1
                    if mismatch <= 5:
                        print(f"  MISMATCH {os.path.basename(path)}: "
                              f"py m00={m00:.6f} m11={m11:.6f} vs log {e00:.6f} {e11:.6f}")
    print(f"selftest: checked {checked} logged decodes, {mismatch} mismatches")
    return 1 if mismatch else 0


def iter_payloads(path):
    with open(path, "r", errors="replace") as fh:
        for line in fh:
            if "[cbread]" not in line or "hex=" not in line:
                continue
            p = parse(line)
            if p:
                yield p


def timeline(path, want_stage, want_slot, show=200):
    rows = [(p, *decode(to_floats(p["buf"]))) for p in iter_payloads(path)]
    rows = [(p, ok, info) for p, ok, info in rows
            if p["stage"] == want_stage and p["slot"] == want_slot]
    if not rows:
        print(f"no payloads for {want_stage}slot{want_slot}")
        return
    t0 = rows[0][0]["ts"]
    print(f"{want_stage}slot{want_slot}: {len(rows)} reads")
    print()
    print("=== timeline (dt from first read) ===")
    for p, ok, info in rows[:show]:
        if ok:
            q = info["pos"]
            detail = (f"OK m00={info['m00']:.6f} m11={info['m11']:.6f} "
                      f"pos=({q[0]:.1f},{q[1]:.1f},{q[2]:.1f})")
        else:
            f = to_floats(p["buf"])
            pw = f[POS_IDX + 3] if len(f) > POS_IDX + 3 else None
            detail = f"reject={info} f[{POS_IDX+3}]={pw}"
        print(f"  +{(p['ts'] - t0) / 1000.0:8.3f}s {p['label'][:28]:28s} "
              f"frame={p['frame']} {detail}")
    print()
    print("=== distinct cb pointers ===")
    bycb = defaultdict(lambda: [0, 0, None, None])
    for p, ok, info in rows:
        e = bycb[p["cb"]]
        e[0] += 1
        e[1] += 1 if ok else 0
        if e[2] is None:
            e[2] = p["ts"]
        e[3] = p["ts"]
    for cb, (n, g, first, last) in sorted(bycb.items(), key=lambda kv: -kv[1][0]):
        print(f"  cb={cb}: n={n} ok={g} first=+{(first - t0) / 1000.0:.3f}s "
              f"last=+{(last - t0) / 1000.0:.3f}s")


def cost(path, show=15):
    """Readback cost. Every read is a forced GPU sync, so this is the Phase 2 number."""
    ms = defaultdict(list)
    allms = []
    for p in iter_payloads(path):
        if p["ms"] is None:
            continue
        ms[(p["stage"], p["slot"])].append(p["ms"])
        allms.append(p["ms"])
    if not allms:
        print("no ms= values in this log (predates the timing change)")
        return
    allms.sort()
    n = len(allms)
    print(f"reads with timing: {n}")
    print(f"  min={allms[0]}ms  median={allms[n // 2]}ms  "
          f"p90={allms[int(n * 0.9)]}ms  max={allms[-1]}ms  total={sum(allms)}ms")
    print()
    print("=== per (stage,slot), slowest first ===")
    for key in sorted(ms, key=lambda k: -sum(ms[k]) / len(ms[k]))[:show]:
        v = sorted(ms[key])
        print(f"  {key[0]}slot{key[1]}: n={len(v)} median={v[len(v) // 2]}ms "
              f"max={v[-1]}ms total={sum(v)}ms")


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--selftest":
        sys.exit(selftest())
    if len(sys.argv) >= 4 and sys.argv[1] == "--group":
        timeline(sys.argv[2], sys.argv[3], int(sys.argv[4]))
        return
    if len(sys.argv) >= 3 and sys.argv[1] == "--cost":
        cost(sys.argv[2])
        return
    if len(sys.argv) < 2:
        sys.exit("usage: camdecode.py --selftest | --cost <log> | "
                 "--group <log> <vs|ps> <slot> | <logfile>")
    path = sys.argv[1]

    ok = []
    rejects = defaultdict(int)
    per_group = defaultdict(lambda: {"n": 0, "ok": 0, "why": defaultdict(int)})
    frames_with_camera = defaultdict(set)
    total = 0

    for p in iter_payloads(path):
        total += 1
        f = to_floats(p["buf"])
        good, info = decode(f)
        g = per_group[(p["stage"], p["slot"])]
        g["n"] += 1
        if good:
            g["ok"] += 1
            ok.append((p, info))
            if p["frame"] is not None:
                frames_with_camera[(p["stage"], p["slot"])].add(p["frame"])
        else:
            rejects[info] += 1
            g["why"][info] += 1

    print(f"payloads={total}  decoded_as_camera={len(ok)}")
    print()
    print("=== rejection reasons ===")
    for why, n in sorted(rejects.items(), key=lambda kv: -kv[1]):
        print(f"  {why}: {n}")
    print()
    print("=== per (stage,slot) ===")
    for key in sorted(per_group, key=lambda k: -per_group[k]["n"]):
        g = per_group[key]
        top = sorted(g["why"].items(), key=lambda kv: -kv[1])[:3]
        print(f"  {key[0]}slot{key[1]}: n={g['n']} ok={g['ok']} "
              f"frames_with_camera={len(frames_with_camera.get(key, ()))} top_rejects={top}")
    print()
    if ok:
        print("=== camera decodes (first 25) ===")
        for p, info in ok[:25]:
            q = info["pos"]
            print(f"  frame={p['frame']} {p['label'][:30]:30s} cb={p['cb']} "
                  f"m00={info['m00']:.6f} m11={info['m11']:.6f} "
                  f"m22={info['m22']:.6f} m23={info['m23']:.6f} "
                  f"pos=({q[0]:.1f},{q[1]:.1f},{q[2]:.1f})")
        print()
        print("=== distinct camera positions seen ===")
        pos = defaultdict(int)
        for p, info in ok:
            q = info["pos"]
            pos[(round(q[0], 1), round(q[1], 1), round(q[2], 1))] += 1
        for k, v in sorted(pos.items(), key=lambda kv: -kv[1])[:15]:
            print(f"  pos={k}: {v}")
    else:
        print("NO PAYLOAD DECODED AS A CAMERA.")


if __name__ == "__main__":
    main()