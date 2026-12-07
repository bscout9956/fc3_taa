"""Join VSSetConstantBuffers/PSSetConstantBuffers cb pointers with Map/Unmap
res pointers and UpdateSubresource dst pointers.

Answers: which CBs bound to a shader stage have their contents captured by the
proxy's hex dumps (join hit), and which are blind spots (bound but never
dumped -> created via CreateBuffer initial data or updated via
CopySubresourceRegion, neither hooked).

For every join hit, the last few dumped 1024-byte payloads are written to
logs/join_dumps/<res>.txt (one hex line per dump, chronological) so the raw
structure can be inspected without re-scanning the giant log.
"""
import os
import re
from collections import Counter, defaultdict

LOG = r"C:\vibedev\fc3_taa\logs\proxy.log"
OUT = r"C:\vibedev\fc3_taa\logs\join_dumps"

re_vscb = re.compile(r"vscbs slot=(\d+) n=(\d+) cb=0x([0-9a-f]+)")
re_pscb = re.compile(r"pscbs slot=(\d+) n=(\d+) cb=0x([0-9a-f]+)")
re_map = re.compile(r"\] map res=0x([0-9a-f]+) sub=(\d+) type=(\d+) flags=(\d+) data=0x([0-9a-f]+)")
re_unmap = re.compile(r"\] unmap res=0x([0-9a-f]+) sub=(\d+) type=(\d+) data=0x([0-9a-f]+) hex=([0-9a-f]+)")
re_usr = re.compile(r"\] usr dst=0x([0-9a-f]+) sub=(\d+) row=(\d+) depth=(\d+) hex=([0-9a-f]+)")

vs_cb = defaultdict(set)    # cb -> slots
ps_cb = defaultdict(set)
map_res = defaultdict(set)     # type -> res
map_data = defaultdict(set)    # type -> data
unmap_dumps = defaultdict(list)  # res -> [(data, hex)] chronological
usr_dumps = defaultdict(list)    # dst -> [(hex)] chronological
n_vs = n_ps = n_map = n_unmap = n_usr = 0

with open(LOG, "r", errors="replace") as f:
    for line in f:
        if "vscbs" in line:
            m = re_vscb.search(line)
            if m:
                vs_cb[m.group(3)].add(int(m.group(1)))
                n_vs += 1
            continue
        if "pscbs" in line:
            m = re_pscb.search(line)
            if m:
                ps_cb[m.group(3)].add(int(m.group(1)))
                n_ps += 1
            continue
        if "hex=" in line:
            m = re_unmap.search(line)
            if m:
                unmap_dumps[m.group(1)].append((m.group(4), m.group(5)))
                n_unmap += 1
                continue
            m = re_usr.search(line)
            if m:
                usr_dumps[m.group(1)].append(m.group(4))
                n_usr += 1
            continue
        m = re_map.search(line)
        if m:
            n_map += 1
            map_res[int(m.group(3))].add(m.group(1))
            map_data[int(m.group(3))].add(m.group(5))

all_cb = set(vs_cb) | set(ps_cb)
dumped_map_res = {r for s in map_res.values() for r in s}
dumped_usr_res = set(usr_dumps)

join_map = all_cb & dumped_map_res
join_usr = all_cb & dumped_usr_res
blind = all_cb - dumped_map_res - dumped_usr_res

print(f"vscb lines={n_vs} uniq cb={len(vs_cb)} | pscb lines={n_ps} uniq cb={len(ps_cb)}")
print(f"map lines={n_map} unmap dumps={n_unmap} usr dumps={n_usr}")
print(f"bound cb (vs|ps): {len(all_cb)}")
print(f"  dumped via Map/Unmap:   {len(join_map)}")
print(f"  dumped via UpdateSubres:{len(join_usr)}")
print(f"  BLIND (bound, no dump): {len(blind)}")
print(f"  blind prefixes: {dict(Counter(p[:4] for p in blind))}")
print(f"  vs-only cb: {len(set(vs_cb) - set(ps_cb))}  ps-only: {len(set(ps_cb) - set(vs_cb))}  both: {len(set(vs_cb) & set(ps_cb))}")

os.makedirs(OUT, exist_ok=True)
written = 0
for res in sorted(join_map | join_usr):
    path = os.path.join(OUT, f"cb_{res}.txt")
    with open(path, "w") as out:
        out.write(f"# res={res} vs_slots={sorted(vs_cb.get(res, []))} ps_slots={sorted(ps_cb.get(res, []))}\n")
        for data, hx in unmap_dumps.get(res, [])[-6:]:
            out.write(f"# unmap data={data} len={len(hx)//2}\n{hx}\n")
        for hx in usr_dumps.get(res, [])[-6:]:
            out.write(f"# usr len={len(hx)//2}\n{hx}\n")
    written += 1
print(f"wrote {written} join-dump files to {OUT}")