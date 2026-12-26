"""Count a SHOWDEPTH=5 rejection-reason map into a histogram.

Byte-exact match against the ReasonColor tuples in tools/hlsl/taa_resolve.hlsl (mirrored in
readback_reason_hist in taaproxy/src/taa.rs). Pixels that match no tuple are reported as
"unmatched" -- black is both R_SKY and an undrawn render target, so an all-black frame is
ambiguous and the count is printed separately rather than folded into "sky".

Usage: python hist_reason.py <png> [--json]
"""
import sys

import numpy as np
from PIL import Image

NAMES = ["accept", "sky", "recon", "prevw", "oob", "prevsky", "depth", "skydir", "skyhit"]
COLORS = [
    (0, 255, 0),      # accept  green
    (0, 0, 0),        # sky     black
    (255, 0, 255),    # recon   magenta
    (255, 0, 0),      # prevw   red
    (0, 0, 255),      # oob     blue
    (0, 255, 255),    # prevsky cyan
    (255, 255, 0),    # depth   yellow
    (255, 255, 255),  # skydir  white   -- accepted sky
    (255, 102, 0),    # skyhit  orange  -- sky direction landed on geometry
]


def main() -> int:
    path = sys.argv[1]
    as_json = "--json" in sys.argv[2:]
    a = np.asarray(Image.open(path).convert("RGB"))
    total = a.shape[0] * a.shape[1]
    counts = {}
    for name, color in zip(NAMES, COLORS):
        m = np.all(a == np.array(color, dtype=a.dtype), axis=2)
        counts[name] = int(m.sum())
    matched = sum(counts.values())
    counts["unmatched"] = total - matched

    if as_json:
        print(",".join(f"{n}:{counts[n]}" for n in NAMES + ["unmatched"]))
        return 0

    print(f"{path}  {total:,} px")
    for name, _ in zip(NAMES + ["unmatched"], COLORS + [None]):
        c = counts[name]
        print(f"  {name:10s} {c:>12,}  {100.0 * c / total:6.2f}%")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())