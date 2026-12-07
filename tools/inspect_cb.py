"""Inspect join-dump CB contents: score every 4x4 float window (4-byte
aligned) for projection/view matrix structure under both D3D row-major and
column-major conventions. Prints hits, or the best-scoring window per dump
when no hit is found.
"""
import re
import struct
import sys
from pathlib import Path

DUMPS = Path(r"C:\vibedev\fc3_taa\logs\join_dumps")

def score(w):
    """w = flat 16 floats, row-major indexing w[r*4+c]. Returns (score, tag)."""
    best = (0.0, "")
    def cand(s, t):
        nonlocal best
        if s > best[0]:
            best = (s, t)
    # --- row-major LH perspective (D3D): row3 = [0,0,k,0], w[2][3]=1
    if abs(w[2*4+3] - 1.0) < 1e-4 and abs(w[3*4+3]) < 1e-4:
        k = w[3*4+2]
        if 0.0001 < abs(k) < 1e6 and abs(w[3*4]) < 1e-4 and abs(w[3*4+1]) < 1e-4:
            cand(3.0, "rowmaj-persp")
    # --- column-major perspective (GL/DXVK): col3 = [0,0,1,0], w[3*4+2]=1
    if abs(w[3*4+2] - 1.0) < 1e-4 and abs(w[3*4+3]) < 1e-4 and abs(w[2*4+3]) < 1e-4:
        cand(3.0, "colmaj-persp")
    # --- affine: last row [x,y,z,1] with sane magnitudes
    if abs(w[3*4+3] - 1.0) < 1e-4:
        m = max(abs(w[3*4]), abs(w[3*4+1]), abs(w[3*4+2]))
        if m < 1e5:
            cand(2.0, "affine-row")
    # --- affine column: last col [x,y,z,1]
    if abs(w[3*4+3] - 1.0) < 1e-4:
        cand(1.5, "affine-col")
    # --- diagonal-ish with plausible focal values in [0.5, 4]
    d = (abs(w[0]), abs(w[5]), abs(w[10]))
    if all(0.3 < v < 5.0 for v in d):
        cand(2.5, "focal-diag")
    return best

def main():
    show_all = "--all" in sys.argv
    for path in sorted(DUMPS.glob("cb_*.txt")):
        txt = path.read_text()
        header = txt.splitlines()[0]
        blocks = re.findall(r"# (unmap|usr) data=(\S+) len=(\d+)\n([0-9a-f]+)", txt)
        for bi, (kind, data, ln, hx) in enumerate(blocks):
            fl = struct.unpack(f"<{len(hx)//8}f", bytes.fromhex(hx))
            hits = []
            best = (0.0, "", None)
            for off in range(0, len(fl) - 15, 1):  # 4-byte granularity
                w = fl[off:off+16]
                s, tag = score(w)
                if s >= 2.0:
                    hits.append((off*4, tag, s))
                if s > best[0]:
                    best = (s, tag, off*4)
            if hits or show_all or best[0] >= 1.5:
                print(f"== {path.name} [{header[2:]}] dump#{bi} {kind} data={data} len={ln}")
                if hits:
                    seen = set()
                    for byte_off, tag, s in hits:
                        key = (tag, byte_off)
                        if key in seen:
                            continue
                        seen.add(key)
                        w = fl[byte_off//4:byte_off//4+16]
                        print(f"   HIT byte={byte_off} {tag} score={s}")
                        for r in range(4):
                            print("      " + " ".join(f"{v:12.6g}" for v in w[r*4:r*4+4]))
                elif best[2] is not None:
                    print(f"   best: byte={best[2]} {best[1]} score={best[0]}")
                    w = fl[best[2]//4:best[2]//4+16]
                    for r in range(4):
                        print("      " + " ".join(f"{v:12.6g}" for v in w[r*4:r*4+4]))
            if show_all:
                print(f"   -- full dump#{bi} {data}:")
                for i in range(0, len(fl), 8):
                    print(f"   {i*4:5d}: " + " ".join(f"{v:11.5g}" for v in fl[i:i+8]))

if __name__ == "__main__":
    main()