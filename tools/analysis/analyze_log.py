import re, sys, struct

path = r"C:\vibedev\fc3_taa\logs\proxy.log"
pat = re.compile(r"hex=([0-9a-f]{192})")

seen = {}
hits = []
with open(path, "r", errors="ignore") as f:
    for lineno, line in enumerate(f, 1):
        m = pat.search(line)
        if not m:
            continue
        h = m.group(1)
        key = (h[:32], line.split("] ")[1][:40])  # dedup by first 16 bytes + prefix shape
        b = bytes.fromhex(h)
        floats = struct.unpack("<24f", b)
        # projection matrix heuristic: -1.0 at float index 9 or 11, rest plausible
        for neg_idx in (9, 11):
            if floats[neg_idx] == -1.0:
                ok = all(abs(v) < 10.0 and not (v != v) for v in floats if v != 0.0)
                nz = sum(1 for v in floats if v == 0.0)
                if ok and nz <= 8:
                    sig = (h, neg_idx)
                    if sig not in seen:
                        seen[sig] = (lineno, line.rstrip()[:100])
                        hits.append((lineno, neg_idx, floats, line.rstrip()))
                    break

print(f"total hex dumps scanned, candidate hits: {len(seen)}")
for lineno, neg_idx, floats, raw in hits[:20]:
    print(f"--- line {lineno} neg@{neg_idx}")
    print("  ", [round(v, 5) for v in floats])
    print("  ", raw[:160])