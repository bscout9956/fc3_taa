"""Measure blade trails and phase-repeat matches in the same-camera fan A/B."""
import argparse
import json
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

from static_ab import pairs, rgb


def erode(mask):
    padded = np.pad(mask, ((0, 0), (1, 1), (1, 1)))
    _, h, w = mask.shape
    return np.logical_and.reduce([padded[:, y:y+h, x:x+w] for y in range(3) for x in range(3)])


def exam(directory, crop, adaptive):
    paths, phases, rows, poses = pairs(directory)
    assert all("branch=motion-grid" in row and "placement=pre-ui" in row for row in rows)
    assert all(f"adaptive_ready={str(adaptive).lower()}" in row for row in rows)
    raw = np.stack([rgb(path, "raw", crop) for path in paths])
    out = np.stack([rgb(path, "pre-ui-resolved", crop) for path in paths])
    luma = np.array([.2126, .7152, .0722])
    raw_luma, out_luma = raw @ luma, out @ luma
    ceiling = np.stack([np.percentile(raw_luma[phases == phase], 80, axis=0) for phase in range(4)])
    deficit = ceiling[phases] - raw_luma
    covered = erode(deficit >= 8)
    clear = erode(np.abs(deficit) <= 3)
    newly_clear = covered[:-1] & clear[1:]
    trail = np.maximum(raw_luma[1:] - out_luma[1:], 0)
    previous_contrast = deficit[:-1][newly_clear]
    assert len(previous_contrast) > 100, "fan motion was not captured"
    counts = newly_clear.sum(axis=(1, 2))
    # Choose the clearest blade transition for the screenshot, independently
    # of which resolve left more or less residual.
    show = int(np.argmax(counts))
    metrics = {
        "newly_uncovered_pixel_samples": int(len(previous_contrast)),
        "mean_dark_trail_luma8": float(trail[newly_clear].mean()),
        "trail_as_fraction_of_previous_blade_contrast": float(trail[newly_clear].sum() / previous_contrast.sum()),
        "fraction_of_newly_clear_pixels_darkened_at_least_4": float((trail[newly_clear] >= 4).mean()),
    }
    if adaptive:
        # The first seven captures have live history that precedes the capture.
        # Reconstruct the shader's gate for the remaining captured frames.
        delta = np.abs(raw[4:].astype(np.int16) - raw[:-4])
        matched = (delta <= 1).all(axis=-1)
        same_phases = matched[3:] & matched[2:-1] & matched[1:-2] & matched[:-3]
        metrics["newly_uncovered_pixels_passing_phase_repeat_fraction"] = float(same_phases[newly_clear[6:]].mean())
    mask = newly_clear[show]
    return metrics, poses, (raw[show], raw[show + 1], out[show + 1], mask), paths[show + 1]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trial", type=Path)
    args = parser.parse_args()
    crop = np.s_[35:175, 300:555]
    results = {}
    canvas = Image.new("RGB", (3 * 510 + 48, 2 * 312 + 14), "#171d24")
    labels = ImageDraw.Draw(canvas)
    poses = []
    for i, (name, directory) in enumerate((("Motion clarity", args.trial), ("Adaptive motion grid", args.trial / "motion-grid"))):
        stats, camera, (before, after, result, mask), selected = exam(directory, crop, bool(i))
        results[name] = stats
        poses.extend(camera)
        Image.fromarray(rgb(selected, "resolved")).save(args.trial / f"fan-{i}-720p.png")
        for col, (label, image) in enumerate((("Previous raw frame", before), ("Newly exposed ceiling", after), ("Resolved", result))):
            x, y = 12 + col * 522, 8 + i * 312
            labels.text((x, y), f"{name} - {label}", fill="white")
            dim = np.round(255 * (image / 255) ** .6).astype(np.uint8)
            if col == 1:
                dim[mask] = [249, 114, 44]
            canvas.paste(Image.fromarray(dim).resize((510, 280), Image.Resampling.NEAREST), (x, y + 18))
    results["max_camera_component_change"] = float(np.abs(np.asarray(poses) - poses[0]).max())
    assert results["max_camera_component_change"] < .001
    (args.trial / "fan-metrics.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))
    canvas.save(args.trial / "fan-comparison.png")


if __name__ == "__main__":
    main()
