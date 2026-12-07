"""Map the non-zero fields of one resource's payloads, and test the VP hypothesis.

Finding: a per-frame 896-byte buffer whose float 152 holds the camera position and
whose first 4x4 rotates with the camera. Its rows normalise to an orthonormal set
scaled by 1.5697 and 2.7905 -- exactly m00 and |m11| of the known projection -- and
float 11 carries -0.10000127, the zn. That is the shape of a combined view*projection
(P*V: row0 of VP is m00 * row0 of V, row1 is m11 * row1 of V), so this script tests
that reading rather than guessing at it again.

Usage: python tools/inspect_vp.py LOG 0xADDR [--limit N] [--m00 1.56969] [--m11 2.79055]
"""
import re
import struct
import sys

HEX_RE = re.compile(r"hex=([0-9a-f]+)")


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
            seen.setdefault(sig, 0)
            seen[sig] += 1
    return sorted(seen.items(), key=lambda kv: -kv[1])


def main():
    path, res = sys.argv[1], sys.argv[2]
    limit = 3
    m00, m11 = 1.56969, 2.79055
    args = sys.argv[3:]
    i = 0
    while i < len(args):
        if args[i] == "--limit":
            limit = int(args[i + 1]); i += 2
        elif args[i] == "--m00":
            m00 = float(args[i + 1]); i += 2
        elif args[i] == "--m11":
            m11 = float(args[i + 1]); i += 2
        else:
            i += 1

    for n, (sig, cnt) in enumerate(payloads(path, res)[:limit]):
        nf = len(sig) // 4
        f = struct.unpack_from("<" + "f" * nf, sig, 0)
        print(f"\n=== payload {n}: {cnt} dumps, {len(sig)} bytes ===")
        nz = [(k, f[k]) for k in range(nf) if f[k] != 0.0]
        for k, v in nz:
            print(f"  [{k:4d}] (byte {k*4:4d})  {v:16.8g}")

        # VP hypothesis on the first 4x4: row r of P*V is p_rr * row r of V, so the
        # first three entries of row0/row1 have norms m00 and |m11|, and row3 is
        # -row2 of V, hence also unit length in its first three entries.
        if nf >= 16:
            rows = [f[r * 4:r * 4 + 4] for r in range(4)]
            print("  --- VP test on floats 0..15 ---")
            for r in range(4):
                head = rows[r][:3]
                nrm = (head[0] ** 2 + head[1] ** 2 + head[2] ** 2) ** 0.5
                print(f"    row{r} head_norm={nrm:12.8g}  w={rows[r][3]:14.8g}")
            print(f"    expect row0={m00}  row1={abs(m11)}  row3=1.0")
            # Orthonormality of the normalised rows.
            unit = []
            for r in range(3):
                head = rows[r][:3]
                nrm = (head[0] ** 2 + head[1] ** 2 + head[2] ** 2) ** 0.5
                unit.append([v / nrm for v in head] if nrm > 1e-9 else head)
            for a in range(3):
                for b in range(a + 1, 3):
                    dot = sum(unit[a][i] * unit[b][i] for i in range(3))
                    print(f"    row{a}·row{b} = {dot: .8f}")


if __name__ == "__main__":
    main()