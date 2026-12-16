"""Analyze a selected silhouette in the native zero/rook/zero capture."""
from itertools import combinations
import argparse
import ast
import json
from pathlib import Path
import re

import numpy as np
from PIL import Image, ImageDraw


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("--crop", type=int, nargs=4, required=True, metavar=("X0", "Y0", "X1", "Y1"))
    parser.add_argument("--label", default="edge", help="Output filename stem")
    args = parser.parse_args()
    x0, y0, x1, y1 = args.crop
    assert 0 <= x0 < x1 <= 1280 and 0 <= y0 < y1 <= 720
    results, views, poses = {}, {}, []
    crosscheck = any(args.directory.glob("pair-*-raw.bgra"))
    groups = {"rook": sorted(args.directory.glob("pair-*-raw.bgra"))} if crosscheck else {
        name: sorted(args.directory.glob(f"{name}-*.raw")) for name in ("zero-before", "rook", "zero-after")
    }
    for name, paths in groups.items():
        assert len(paths) == (64 if crosscheck else 12)
        phases = np.array([int(re.search(r"phase(\d)", path.stem)[1]) for path in paths])
        assert all(np.count_nonzero(phases == phase) == len(paths) // 4 for phase in range(4))
        rows = [(path.parent / f"{path.stem.removesuffix('-raw')}.txt").read_text() for path in paths]
        assert all("width=1280 height=720 format=87" in row and "stale=false" in row for row in rows)
        if crosscheck:
            assert all("branch=motion-grid" in row and "placement=pre-ui" in row for row in rows)
        poses.extend(ast.literal_eval(row.split(" inv_view=")[1]) for row in rows)
        raw = np.stack([np.memmap(path, "u1", "r", shape=(720, 1280, 4))[y0:y1, x0:x1, [2, 1, 0]]
                        for path in paths]).astype(np.float32)
        same, different = [], []
        for a, b in combinations(range(len(raw)), 2):
            stats = same if phases[a] == phases[b] else different
            stats.append(float(np.abs(raw[a] - raw[b]).mean()))
        medians = np.stack([np.median(raw[phases == phase], axis=0) for phase in range(4)])
        swing = np.ptp(medians, axis=0).max(axis=2)
        drift = np.stack([np.ptp(raw[phases == phase], axis=0) for phase in range(4)]).max(axis=(0, 3))
        locked = (swing >= 4) & (drift <= 2)
        red, green, blue = raw.transpose(3, 0, 1, 2)
        sky = (blue >= 120) & (blue - red >= 35) & (blue - green >= 25)
        dark = raw.max(axis=3) < 100
        # A clean column has one transition with two adjacent sky pixels and
        # two dark roof pixels in every frame. This excludes overlapping leaves.
        transitions = sky[:, :-3] & sky[:, 1:-2] & dark[:, 2:-1] & dark[:, 3:]
        clean = np.all(transitions.sum(axis=1) == 1, axis=0)
        heights = transitions.argmax(axis=1)[:, clean]
        views[name] = medians, locked
        results[name] = dict(raw_frames=len(paths), same_phase_rgb8_mad=float(np.median(same)),
                             different_phase_rgb8_mad=float(np.median(different)),
                             repeatable_coverage_pixels=int(locked.sum()),
                             clear_roof_columns=int(clean.sum()),
                             clear_columns_with_boundary_movement=int(np.count_nonzero(np.ptp(heights, axis=0))),
                             clear_columns_with_phase_boundary_difference=int(np.count_nonzero(np.ptp(
                                 np.stack([np.median(heights[phases == p], axis=0) for p in range(4)]), axis=0))),
                             max_patch_count=int(re.search(r"patch_ok=(\d+)", rows[-1])[1]))
        if crosscheck:
            for phase in range(4):
                sample = paths[np.flatnonzero(phases == phase)[0]]
                game = np.memmap(sample, "u1", "r", shape=(720, 1280, 4))[:, :, [2, 1, 0]]
                Image.fromarray(game).save(args.directory / f"raw-phase-{phase}.png")
    results["crop_xyxy"] = args.crop
    results["maximum_pose_change"] = float(np.abs(np.asarray(poses) - poses[0]).max())
    assert results["maximum_pose_change"] < .001
    (args.directory / f"{args.label}-metrics.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))

    phases, locked = views["rook"]
    srgb = phases / 255
    linear = np.where(srgb <= .04045, srgb / 12.92, ((srgb + .055) / 1.055) ** 2.4).mean(axis=0)
    average = np.where(linear <= .0031308, linear * 12.92, 1.055 * linear ** (1 / 2.4) - .055) * 255
    overlay = average.astype(np.uint8).copy()
    overlay[locked] = [247, 105, 34]
    zoom = min(3, max(1, 220 // (x1 - x0)))
    w, h = (x1 - x0) * zoom, (y1 - y0) * zoom
    canvas = Image.new("RGB", (3 * (w + 12) + 12, 2 * (h + 28) + 12), "#171d24")
    draw = ImageDraw.Draw(canvas)
    names = ["Rook phase 0", "Rook phase 1", "Rook phase 2", "Rook phase 3", "Phase average", "Repeatable changes"]
    for i, (label, sample) in enumerate(zip(names, [*phases, average, overlay])):
        at = (12 + i % 3 * (w + 12), 8 + i // 3 * (h + 28))
        draw.text(at, label, fill="white")
        canvas.paste(Image.fromarray(sample.astype(np.uint8)).resize((w, h), Image.Resampling.NEAREST),
                     (at[0], at[1] + 18))
    canvas.save(args.directory / f"{args.label}-comparison.png")

    if not crosscheck:
        lighting = Image.new("RGB", (1280, 392), "#171d24")
        labels = ImageDraw.Draw(lighting)
        for i, (hour, filename) in enumerate((("00:00", "silhouette-midnight.png"), ("14:00", "silhouette-daylight.png"))):
            screenshot = Image.open(args.directory / filename).resize((640, 360), Image.Resampling.LANCZOS)
            lighting.paste(screenshot, (i * 640, 32))
            labels.text((i * 640 + 12, 10), hour, fill="white")
        lighting.save(args.directory / "day-night-comparison.png")


if __name__ == "__main__":
    main()
