"""Compare the stationary shipping and motion-grid roof captures."""
import argparse
import ast
from collections import Counter
import json
from pathlib import Path
import re

import numpy as np
from PIL import Image, ImageDraw


def pairs(directory):
    paths = sorted(directory.glob("pair-*.txt"))
    assert len(paths) == 64, (directory, len(paths))
    phases = [int(re.search(r"phase([0-3])$", path.stem)[1]) for path in paths]
    assert Counter(phases) == {phase: 16 for phase in range(4)}
    rows = [path.read_text().strip() for path in paths]
    assert all("width=1280 height=720 format=87" in row and "stale=false" in row for row in rows)
    poses = np.array([ast.literal_eval(row.split(" inv_view=")[1]) for row in rows])
    return paths, np.array(phases), rows, poses


def rgb(path, kind, crop=np.s_[:, :]):
    raw = np.memmap(path.with_name(f"{path.stem}-{kind}.bgra"), "u1", "r", shape=(720, 1280, 4))
    return raw[crop][..., [2, 1, 0]]


def average(raw, phases):
    phase_images = np.stack([np.median(raw[phases == phase], axis=0) for phase in range(4)])
    srgb = phase_images / 255.0
    linear = np.where(srgb <= .04045, srgb / 12.92, ((srgb + .055) / 1.055) ** 2.4).mean(axis=0)
    return np.where(linear <= .0031308, linear * 12.92, 1.055 * linear ** (1 / 2.4) - .055) * 255


def panel(image, title, size, canvas, x, y):
    pic = Image.fromarray(np.round(image).clip(0, 255).astype("u1"))
    ImageDraw.Draw(canvas).text((x, y), title, fill="white")
    canvas.paste(pic.resize(size, Image.Resampling.NEAREST), (x, y + 18))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trial", type=Path)
    parser.add_argument("--crop", type=int, nargs=4, required=True)
    parser.add_argument("--clarity-baseline", action="store_true")
    args = parser.parse_args()
    prior = args.trial.parent / "roof-discard-fix"
    sx0, sy0, sx1, sy1 = json.loads((prior / "edge-metrics.json").read_text())["crop_xyxy"]
    x0, y0, x1, y1 = args.crop
    crop = np.s_[y0:y1, x0:x1]
    prev_pairs, prev_phases, _, prev_poses = pairs(prior)
    margin = 12
    saved_window = np.s_[sy0 - margin:sy1 + margin, sx0 - margin:sx1 + margin]
    saved_search = average(np.stack([rgb(path, "raw", saved_window) for path in prev_pairs]), prev_phases)
    saved_ref = saved_search[margin:-margin, margin:-margin]
    ship, sphase, srows, spose = pairs(args.trial)
    grid, gphase, grows, gpose = pairs(args.trial / "motion-grid")
    baseline = "motion-clarity" if args.clarity_baseline else "shipping"
    expected = "configuration=motion-grid placement=pre-ui" if args.clarity_baseline else "configuration=shipping placement=present"
    assert all(expected in row for row in srows)
    assert all("configuration=motion-grid placement=pre-ui" in row for row in grows)
    if args.clarity_baseline:
        assert all("adaptive_ready=false" in row for row in srows)
        assert all("adaptive_ready=true" in row for row in grows)
    pose_delta = float(np.abs(np.concatenate((spose, gpose)) - spose[0]).max())
    assert pose_delta < .001, pose_delta
    raw = np.stack([rgb(path, "raw", crop) for path in grid])
    reference = average(raw, gphase)
    # Restrict the comparison to the opaque roof/sky boundary. A qualifying
    # column has a run of blue sky immediately above a dark roof in the mean.
    r, g, b = reference.transpose(2, 0, 1)
    sky = (b >= 120) & (b - r >= 35) & (b - g >= 25)
    roof = reference.max(axis=2) < 100
    silhouette = sky[:-4] & sky[1:-3] & (roof[2:-2] | roof[3:-1]) & roof[4:]
    edge = np.zeros(sky.shape, dtype=bool)
    for x in np.flatnonzero(silhouette.sum(axis=0) > 0):
        y = np.flatnonzero(silhouette[:, x])[-1] + 2
        edge[max(y - 2, 0):y + 4, x] = True
    assert edge.sum() > 100, "choose a crop with clear sky meeting the opaque roof"
    # Register the two reference averages with an integer translation. Fit once
    # against the current raw reference, independently of either resolve.
    h, w = edge.shape
    best = None
    for top in range(saved_search.shape[0] - h + 1):
        for left in range(saved_search.shape[1] - w + 1):
            match = saved_search[top:top + h, left:left + w]
            score = float(np.abs(match - reference)[edge].mean())
            if best is None or score < best[0]:
                best = score, left, top, match
    registration_error, left, top, aligned_saved = best
    phase_swing = np.ptp(np.stack([np.median(raw[gphase == p], axis=0) for p in range(4)]), axis=0)
    changing_edge = edge & (phase_swing.max(axis=2) >= 4)
    results = {
        "crop_xyxy": args.crop,
        "edge_pixels": int(edge.sum()),
        "phase_changing_edge_pixels": int(changing_edge.sum()),
        "raw_mean_rgb8_phase_swing_at_edge": float(phase_swing[edge].mean()),
        "maximum_camera_component_change_between_trials": pose_delta,
        "previous_reference_camera_position_delta": float(np.linalg.norm(prev_poses[0, :3, 3] - spose[0, :3, 3])),
        "saved_reference_xy_offset_relative_to_current_crop": [sx0 - margin + left - x0, sy0 - margin + top - y0],
        "reference_registration_rgb8_error_at_edge": registration_error,
    }
    shown, phase_views = [], []
    for name, paths, phases, rows, kind in (
        (baseline, ship, sphase, srows, "pre-ui-resolved" if args.clarity_baseline else "resolved"),
        ("motion-grid", grid, gphase, grows, "pre-ui-resolved"),
    ):
        frames = np.stack([rgb(path, kind, crop) for path in paths]).astype(float)
        current = np.stack([rgb(path, "raw", crop) for path in paths])
        error = np.abs(frames - reference)[:, edge, :].mean(axis=(1, 2))
        phase_means = np.stack([np.median(frames[phases == p], axis=0) for p in range(4)])
        phase_views.append(phase_means)
        results[name] = {
            "frames": len(frames),
            "branches": Counter(re.search(r"\bbranch=(\S+)", row)[1] for row in rows),
            "adaptive_ready_frames": sum("adaptive_ready=true" in row for row in rows),
            "median_frame_rgb8_error_at_edge": float(np.median(error)),
            "median_frame_rgb8_error_at_edge_vs_registered_saved_average": float(np.median(
                np.abs(frames - aligned_saved)[:, edge, :].mean(axis=(1, 2)))),
            "per_phase_median_frame_rgb8_error_at_edge": [float(np.median(error[phases == p])) for p in range(4)],
            "mean_rgb8_phase_swing_at_edge": float(np.ptp(phase_means, axis=0)[edge].mean()),
            "fraction_of_phase_changing_edge_output_within_one_level_of_current_raw": float(
                (np.abs(frames - current)[:, changing_edge].max(axis=-1) <= 1).mean()),
        }
        if args.clarity_baseline and name == "motion-grid":
            assert np.array_equal(phases[4:], phases[:-4])
            same_phase = (np.abs(current[4:].astype(np.int16) - current[:-4]) <= 1).all(axis=-1)
            repeat = (same_phase[3:] & same_phase[2:-1] & same_phase[1:-2] & same_phase[:-3])
            repeat &= changing_edge
            srgb = current / 255.0
            linear = np.where(srgb <= .04045, srgb / 12.92, ((srgb + .055) / 1.055) ** 2.4)
            mean = (linear[7:] + linear[6:-1] + linear[5:-2] + linear[4:-3]) * .25
            expected = np.where(mean <= .0031308, mean * 12.92, 1.055 * mean ** (1 / 2.4) - .055) * 255
            result = results[name]
            result["changing_edge_samples_passing_phase_repeat_fraction"] = float(
                repeat[:, changing_edge].mean())
            result["pixel_outputs_matching_rolling_average_on_repeating_edge"] = float(
                (np.abs(frames[7:] - expected).max(axis=-1)[repeat] <= 1.01).mean())
        pick = np.flatnonzero(phases == 0)[len(frames) // 8]
        Image.fromarray(rgb(paths[pick], "resolved")).save(args.trial / f"{name}-720p.png")
        shown.append(frames[pick])

    (args.trial / "metrics.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))
    Image.fromarray(np.round(reference).astype("u1")).save(args.trial / "current-four-phase-average.png")
    Image.fromarray(np.round(saved_ref).astype("u1")).save(args.trial / "saved-four-phase-average.png")
    zoom = 3
    width, height = zoom * max(x1 - x0, sx1 - sx0), zoom * max(y1 - y0, sy1 - sy0)
    canvas = Image.new("RGB", (2 * width + 36, 2 * (height + 30) + 12), "#171d24")
    for index, (image, title) in enumerate(zip(
        [saved_ref, reference, *shown],
        ["Saved four-phase average (prior framing)", "Current four-phase average (matched framing)",
         "Motion clarity, phase 0" if args.clarity_baseline else "Shipping, phase 0", "Motion grid, phase 0"],
    )):
        h, w = image.shape[:2]
        panel(image, title, (zoom * w, zoom * h), canvas, 12 + index % 2 * (width + 12),
              8 + index // 2 * (height + 30))
    canvas.save(args.trial / "comparison.png")
    if args.clarity_baseline:
        animations = []
        width, height = (x1 - x0) * zoom, (y1 - y0) * zoom
        for phase in range(4):
            frame = Image.new("RGB", (2 * width + 36, height + 42), "#171d24")
            for col, title in enumerate(("Motion clarity", "Adaptive motion grid")):
                panel(phase_views[col][phase], f"{title}  |  phase {phase}", (width, height),
                      frame, 12 + col * (width + 12), 8)
            animations.append(frame)
        colors = Image.new("RGB", (frame.width, frame.height * 4))
        for phase, frame in enumerate(animations):
            colors.paste(frame, (0, phase * frame.height))
        palette = colors.quantize(colors=256)
        frames = [frame.quantize(palette=palette, dither=Image.Dither.NONE) for frame in animations]
        frames[0].save(args.trial / "phase-cycle.gif", save_all=True, append_images=frames[1:], duration=250, loop=0)


if __name__ == "__main__":
    main()
