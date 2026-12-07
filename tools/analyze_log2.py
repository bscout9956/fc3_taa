import re, struct

path = r"C:\vibedev\fc3_taa\logs\proxy.log"
pat = re.compile(r"hex=([0-9a-f]{192})")

def plausible(floats):
    # projection-ish: several exact zeros, rest small-ish, no NaN/Inf
    nz = 0
    for v in floats:
        if v != v or abs(v) == float("inf"):
            return False
        if v == 0.0:
            nz += 1
        elif abs(v) > 4.0:
            return False
    return 3 <= nz <= 10

seen = set()
with open(path, "r", errors="ignore") as f:
    for lineno, line in enumerate(f, 1):
        m = pat.search(line)
        if not m:
            continue
        h = m.group(1)
        if h in seen:
            continue
        seen.add(h)
        b = bytes.fromhex(h)
        floats = struct.unpack("<24f", b)
        negs = [i for i, v in enumerate(floats) if v == -1.0]
        if not negs:
            continue
        for i in negs:
            start = i - (i % 4) if i >= 4 else 0
            win = floats[start:start + 16]
            if len(win) == 16 and plausible(win):
                print(f"--- line {lineno} neg@{i} win@{start}")
                print("  ", [round(v, 5) for v in win])
                print("  ", line.rstrip()[:130])
                break
print(f"unique dumps scanned: {len(seen)}")