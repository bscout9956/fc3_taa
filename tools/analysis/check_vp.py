"""Build the projection and view matrices from the decoded camera buffer, and check them.

The buffer at floats 0..15 is P*R with no translation, so the projection is readable
straight off the data rather than hardcoded:

    m00  = |row0 head|          m11 = -|row1 head|   (sign is the open question)
    m22  = -(row2.head . row3.head) / |row3.head|^2
    m23  = float 11             (= zn*zf/(zn-zf), which is -zn for a distant far plane)
    P    = [[m00,0,0,0], [0,m11,0,0], [0,0,m22,m23], [0,0,-1,0]]

and R_row0/1/2 come from the row heads divided by their scales. The view matrix is
V = [R | -R*p] with p at floats 152..154.

What this can and cannot prove. It validates the algebra: VP*(p,1) must come out as
(0,0,m23,0), because the camera sits at the origin of its own view space, and the
derived far plane must be finite and positive. It cannot settle handedness -- which
decoded row is right, up and forward, and the sign of m11 -- because every sign choice
satisfies these invariants. That is settled by rendering: a wrong sign smears, a right
one does not.

Usage: python tools/analysis/check_vp.py LOG 0xADDR [--m11-sign -1] [--limit N]
"""
import math
import re
import struct
import sys

HEX_RE = re.compile(r"hex=([0-9a-f]+)")
POS_IDX = 152


def payloads(path, res):
    seen = {}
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
            bm = re.search(r"bytes=(\d+)/(\d+)", line)
            nb = int(bm.group(1)) if bm else len(data)
            sig = data[:min(len(data), nb)]
            ts = int(line[1:line.find("]")]) if line.startswith("[") else 0
            if sig not in seen or ts < seen[sig][0]:
                seen[sig] = (ts, sig)
    return sorted(seen.values())


def mat_mul(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(4)) for j in range(4)] for i in range(4)]


def mat_vec(m, v):
    return [sum(m[i][k] * v[k] for k in range(4)) for i in range(4)]


def decode(f, m11_sign):
    rows = [list(f[r * 4:r * 4 + 4]) for r in range(4)]
    r0h, r1h, r2h, r3h = (rows[r][:3] for r in range(4))
    m00 = math.sqrt(sum(x * x for x in r0h))
    m11abs = math.sqrt(sum(x * x for x in r1h))
    n3 = sum(x * x for x in r3h)
    # row2.head = m22 * R_row2 and row3.head = -R_row2, so row2.head = -m22 * row3.head.
    m22 = -sum(a * b for a, b in zip(r2h, r3h)) / n3
    m23 = rows[2][3]
    R = [
        [v / m00 for v in r0h],
        [m11_sign * v / m11abs for v in r1h],
        [-v for v in r3h],
    ]
    pos = list(f[POS_IDX:POS_IDX + 3])
    P = [[m00, 0, 0, 0], [0, m11_sign * m11abs, 0, 0],
         [0, 0, m22, m23], [0, 0, -1, 0]]
    t = [-sum(R[i][k] * pos[k] for k in range(3)) for i in range(3)]
    V = [R[0] + [t[0]], R[1] + [t[1]], R[2] + [t[2]], [0, 0, 0, 1]]
    return P, V, mat_mul(P, V), R, pos, m00, m11abs, m22, m23


def det3(R):
    return (R[0][0] * (R[1][1] * R[2][2] - R[1][2] * R[2][1])
            - R[0][1] * (R[1][0] * R[2][2] - R[1][2] * R[2][0])
            + R[0][2] * (R[1][0] * R[2][1] - R[1][1] * R[2][0]))


def main():
    path, res = sys.argv[1], sys.argv[2]
    m11_sign, limit = -1.0, 2
    args = sys.argv[3:]
    i = 0
    while i < len(args):
        if args[i] == "--m11-sign":
            m11_sign = float(args[i + 1]); i += 2
        elif args[i] == "--limit":
            limit = int(args[i + 1]); i += 2
        else:
            i += 1

    for n, (ts, sig) in enumerate(payloads(path, res)[:limit]):
        nf = len(sig) // 4
        if nf <= POS_IDX + 3:
            print(f"payload {n}: too short")
            continue
        f = struct.unpack_from("<" + "f" * nf, sig, 0)
        P, V, VP, R, pos, m00, m11abs, m22, m23 = decode(f, m11_sign)
        print(f"\n=== payload {n} ts={ts}  m11_sign={m11_sign:+.0f} ===")
        print(f"  m00={m00:.8g}  |m11|={m11abs:.8g}  m22={m22:.8g}  m23={m23:.8g}")
        # m23 = zn*zf/(zn-zf) and m22 = zf/(zn-zf); with zn known this pins zf.
        zn = 0.1
        if abs(m22) > 1e-12:
            zf = m22 * zn / (m22 + 1.0) if abs(m22 + 1.0) > 1e-12 else float("inf")
            print(f"  derived zf from m22 (zn={zn}) = {zf:.6g}")
        print(f"  det(R) = {det3(R):+.8f}   (handedness of the decoded rotation)")
        for i2, row in enumerate(R):
            nrm = math.sqrt(sum(x * x for x in row))
            print(f"  R row{i2} = ({row[0]:+.8f}, {row[1]:+.8f}, {row[2]:+.8f})  |.|={nrm:.8f}")

        # Invariant: the camera sits at the origin of its own view space, so
        # VP*(p,1) must be (0, 0, m23, 0).
        got = mat_vec(VP, pos + [1.0])
        want = [0.0, 0.0, m23, 0.0]
        err = max(abs(a - b) for a, b in zip(got, want))
        scale = max(abs(v) for v in want) or 1.0
        print(f"  VP*(p,1) = ({got[0]:+.3e}, {got[1]:+.3e}, {got[2]:+.8f}, {got[3]:+.3e})")
        print(f"  expect    = (0, 0, {want[2]:+.8f}, 0)   max_rel_err={err / scale:.3e}")

        # A point d metres along each decoded row shows which axis is the view axis and
        # which direction is forward. Rows 0 and 1 lie in the camera's image plane, so
        # they must give w == 0 -- that is correct behaviour, not a failure. Only the
        # view axis produces nonzero w, and exactly one of its two directions lands
        # inside the frustum with a positive w.
        print("  --- frustum test: points at d=+/-10 along each R row ---")
        for idx in range(3):
            for d in (10.0, -10.0):
                q = [pos[k] + R[idx][k] * d for k in range(3)]
                clip = mat_vec(VP, q + [1.0])
                w = clip[3]
                if abs(w) < 1e-9:
                    print(f"    row{idx} d={d:+.0f}: w=0 (image plane)")
                    continue
                ndc = [clip[k] / w for k in range(3)]
                inside = all(abs(v) <= 1.0 for v in ndc)
                print(f"    row{idx} d={d:+.0f}: w={w:+.6f}  "
                      f"ndc=({ndc[0]:+.4f}, {ndc[1]:+.4f}, {ndc[2]:+.4f}) in_frustum={inside}")


if __name__ == "__main__":
    main()