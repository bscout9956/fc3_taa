"""Read-only scan of float values, then track the same addresses after a turn."""
import json
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "ctl"))
import memscan as ms

mode, pid, path = sys.argv[1:4]
h = ms.open_process(int(pid))
if mode == "scan":
    target, tolerance = map(float, sys.argv[4:6])
    hits = []
    for base, size, _ in ms.iter_regions(h):
        data = ms.read_mem(h, base, size - size % 4)
        if not data:
            continue
        values = np.frombuffer(data, dtype=np.float32)
        with np.errstate(invalid="ignore"):
            indices = np.flatnonzero(np.abs(values - target) <= tolerance)
        hits.extend([base + int(i) * 4, float(values[i])] for i in indices)
    Path(path).write_text(json.dumps(hits), encoding="utf-8")
    print(f"{len(hits)} scalar matches")
elif mode == "track":
    minimum = float(sys.argv[4])
    hits = json.loads(Path(path).read_text(encoding="utf-8"))
    changed = []
    for addr, before in hits:
        data = ms.read_mem(h, addr, 4)
        if data:
            after = float(np.frombuffer(data, dtype=np.float32)[0])
            if np.isfinite(after) and abs(after - before) >= minimum:
                changed.append([addr, before, after])
    out = path + ".changed.json"
    Path(out).write_text(json.dumps(changed), encoding="utf-8")
    print(f"{len(changed)} changed values saved to {out}")
else:
    raise SystemExit("mode must be scan or track")
