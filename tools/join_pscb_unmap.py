"""Join PSSetConstantBuffers cb pointers with Map/Unmap res pointers.

If a buffer bound to a PS constant slot also appears as Map/Unmap res, its
dumped bytes are pixel-shader constant data (candidate view/projection).
"""
import re
import sys
from collections import Counter, defaultdict

LOG = r"C:\vibedev\fc3_taa\logs\proxy.log"

pscbs = set()          # cb pointers bound via PSSetConstantBuffers
map_res = defaultdict(set)   # map_type -> set of res pointers
unmap_res = defaultdict(set) # map_type -> set of res pointers
map_data = defaultdict(set)  # map_type -> set of data pointers

re_pscb = re.compile(r"pscbs slot=(\d+) n=(\d+) cb=0x([0-9a-f]+)")
re_map = re.compile(r"\] map res=0x([0-9a-f]+) sub=(\d+) type=(\d+) flags=(\d+) data=0x([0-9a-f]+)")
re_unmap = re.compile(r"\] unmap res=0x([0-9a-f]+) sub=(\d+) type=(\d+) data=0x([0-9a-f]+)")

n_pscb = 0
with open(LOG, "r", errors="replace") as f:
    for line in f:
        m = re_pscb.search(line)
        if m:
            pscbs.add(m.group(3))
            n_pscb += 1
            continue
        m = re_map.search(line)
        if m:
            map_res[int(m.group(3))].add(m.group(1))
            map_data[int(m.group(3))].add(m.group(5))
            continue
        m = re_unmap.search(line)
        if m:
            unmap_res[int(m.group(3))].add(m.group(1))

def prefixes(ptrs):
    return Counter(p[:4] for p in ptrs)

print(f"pscbs lines: {n_pscb}, unique cb ptrs: {len(pscbs)}")
print("cb prefix histogram:", dict(prefixes(pscbs)))
for t in sorted(map_res):
    res = map_res[t]
    inter = res & pscbs
    print(f"type={t}: map res uniq={len(res)}  intersect with pscb cb = {len(inter)}")
    if inter:
        print("   intersecting res:", sorted(inter)[:20])
    print(f"   res prefixes: {dict(prefixes(res))}")
    print(f"   data prefixes: {dict(prefixes(map_data[t]))}")
for t in sorted(unmap_res):
    res = unmap_res[t]
    print(f"unmap type={t}: res uniq={len(res)} intersect pscb={len(res & pscbs)}")