"""Recover the pixel translation from the GPU's captured roof projection."""
import argparse
import json
from pathlib import Path

import numpy as np


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace", type=Path)
    args = parser.parse_args()
    draws = json.loads((args.trace / "roof-geometry-draw.json").read_text())["per_phase"]
    results = {}
    for phase, draw in draws.items():
        stem = f"phase-{phase}-event-{draw['before']:04}"
        cb = np.fromfile(args.trace / f"{stem}-cb1.bin", dtype="<f4").reshape(-1, 4)
        assert cb.nbytes == 896
        delta = cb[:2, :3].astype(float) - cb[4:6, :3]
        axis = cb[3, :3].astype(float)
        ndc = (delta @ axis) / (axis @ axis)
        residual = delta - ndc[:, None] * axis
        assert np.abs(residual).max() < 1e-6
        header = (args.trace / f"phase-{phase}.txt").read_text().splitlines()[0]
        results[phase] = {
            "native_draw": draw['before'],
            "screen_offset_px": (ndc * [640, -360]).round(5).tolist(),
            "position_rows": cb[:2].tolist(),
            "native_trace_header": header,
        }
    (args.trace / "projection-metrics.json").write_text(json.dumps(results, indent=2) + "\n")
    for phase, result in results.items():
        print(f"phase {phase}: {result['screen_offset_px']}")


if __name__ == "__main__":
    main()
