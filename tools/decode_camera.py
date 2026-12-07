"""Decode the FC3 camera from the per-frame buffer, and prove it is the camera.

The 896-byte per-frame buffer decodes exactly as P*R stored without translation:

    row0 = m00 * R_row0            (norm = m00 = 1.56969)
    row1 = m11 * R_row1            (norm = |m11| = 2.79055, m11 negative)
    row2 = m22 * R_row2 + m23*e4   (m22 = -1, m23 = -zn = -0.10000127)
    row3 = -R_row2                 (w entry 0)

so R_row0 = row0/m00, R_row1 = -row1/|m11|, R_row2 = -row3[:3], and the camera
position is floats 152..154. m22 = -1 and m23 = -zn are what a projection with a
very distant far plane reduces to, which is why row2 and row3 heads coincide.

This script checks the two things that would falsify that reading: that the decoded
rows are orthonormal, and that consecutive frames differ by a plausible camera
rotation rather than by unrelated noise.

Usage: python tools/decode_camera.py LOG 0xADDR [--m00 F] [--m11abs F] [--limit N]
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


def decode(f, m00, m11abs):
    rows = [list(f[r * 4:r * 4 + 4]) for r in range(4)]
    r0 = [v / m00 for v in rows[0][:3]]
    r1 = [-v / m11abs for v in rows[1][:3]]
    r2 = [-v for v in rows[3][:3]]
    return [r0, r1, r2], rows


def norm(v):
    return math.sqrt(sum(x * x for x in v))


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def angle_deg(a, b):
    c = max(-1.0, min(1.0, dot(a, b)))
    return math.degrees(math.acos(c))


def main():
    path, res = sys.argv[1], sys.argv[2]
    m00, m11abs, limit = 1.5696855, 2.7905522, 8
    args = sys.argv[3:]
    i = 0
    while i < len(args):
        if args[i] == "--m00":
            m00 = float(args[i + 1]); i += 2
        elif args[i] == "--m11abs":
            m11abs = float(args[i + 1]); i += 2
        elif args[i] == "--limit":
            limit = int(args[i + 1]); i += 2
        else:
            i += 1

    prev = None
    for n, (ts, sig) in enumerate(payloads(path, res)[:limit]):
        nf = len(sig) // 4
        if nf <= POS_IDX + 3:
            print(f"payload {n}: too short ({len(sig)} bytes)")
            continue
        f = struct.unpack_from("<" + "f" * nf, sig, 0)
        R, rows = decode(f, m00, m11abs)
        head_norms = [norm(rows[r][:3]) for r in range(4)]
        pos = list(f[POS_IDX:POS_IDX + 3])
        print(f"\n=== payload {n} ts={ts} ===")
        print(f"  row head norms: " + "  ".join(f"{v:.8g}" for v in head_norms))
        print(f"  m23 (float 11) = {rows[2][3]:.8g}   pos_w (float 155) = {f[POS_IDX+3]:.8g}")
        print(f"  camera pos = ({pos[0]:.4f}, {pos[1]:.4f}, {pos[2]:.4f})")
        print(f"  R row norms: " + "  ".join(f"{norm(r):.8f}" for r in R))
        print(f"  R dots: 0.1={dot(R[0],R[1]): .8f} 0.2={dot(R[0],R[2]): .8f} "
              f"1.2={dot(R[1],R[2]): .8f}")
        if prev is not None:
            prev_R, prev_pos = prev
            d = [angle_deg(a, b) for a, b in zip(prev_R, R)]
            dp = [b - a for a, b in zip(prev_pos, pos)]
            print(f"  rotation delta per row: " + "  ".join(f"{v:.4f}deg" for v in d))
            print(f"  position delta: " + "  ".join(f"{v:+.4f}" for v in dp))
        prev = (R, pos)


if __name__ == "__main__":
    main()