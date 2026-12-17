"""Compare an outdoor start/stop turn with one forced primary HUD hook miss."""
import argparse
import json
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

from static_ab import pairs, rgb


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trial", type=Path)
    parser.add_argument("--edge", type=int, nargs=4, required=True, metavar=("X0", "Y0", "X1", "Y1"))
    args = parser.parse_args()
    paths, phases, rows, poses = pairs(args.trial)
    misses = [i for i, row in enumerate(rows) if "hud_fallback=true" in row]
    assert misses == [48], misses
    assert all("placement=pre-ui" in row and "branch=motion-grid" in row for row in rows)
    present_frames = [int(path.stem.split("-frame", 1)[1].split("-", 1)[0]) for path in paths]
    assert np.all(np.diff(present_frames) == 1), "a frame never entered the paired capture"
    ready = np.array(["adaptive_ready=true" in row for row in rows])
    assert ready[:8].all() and not ready[8:38].all() and ready[47:].all()
    assert np.abs(poses[47:] - poses[47]).max() < .001
    assert np.abs(poses[40] - poses[0]).max() > .01, "camera turn did not land"

    x0, y0, x1, y1 = args.edge
    edge = np.s_[y0:y1, x0:x1]
    hud = np.s_[455:657, 100:292]
    world = np.stack([rgb(path, "pre-ui-resolved", edge) for path in paths])
    raw = np.stack([rgb(path, "raw", edge) for path in paths])
    groups = (47, 48, 49)
    instant = np.abs(world[47:51].astype(float)[1:] - world[47:51][:-1]).mean(axis=(1, 2, 3))
    raw_change = np.abs(raw[47:51].astype(float)[1:] - raw[47:51][:-1]).mean(axis=(1, 2, 3))
    settled = np.arange(64) >= 47
    phase_medians = [np.stack([
        np.median(frames[settled & (phases == p)], axis=0) for p in range(4)
    ]) for frames in (raw, world)]
    phase_range = [float(np.ptp(medians, axis=0).mean()) for medians in phase_medians]
    hud_final = np.stack([rgb(paths[i], "resolved", hud) for i in groups])
    hud_world = np.stack([rgb(paths[i], "pre-ui-resolved", hud) for i in groups])
    hud_visible = np.all(np.max(np.abs(hud_final.astype(float) - hud_world), axis=-1) >= 24, axis=0)
    assert hud_visible.sum() > 100, "minimap absent in comparison"
    hud_step = np.abs(hud_final[1:].astype(float) - hud_final[:-1])[:, hud_visible].mean(axis=(1, 2))
    moved = np.flatnonzero(np.abs(np.diff(poses, axis=0))[:, :3, :3].max(axis=(1, 2)) > .00002) + 1
    last_move = int(moved[-1])
    recovery = next(i for i in range(last_move + 1, 48) if ready[i:].all())
    yaw = np.degrees(np.arctan2(poses[:, 0, 2], poses[:, 1, 2]))
    result = {
        "forced_pair": 48,
        "yaw_change_degrees": float((yaw[-1] - yaw[0] + 180) % 360 - 180),
        "last_camera_motion_pair": last_move,
        "adaptive_recovered_at_pair": recovery,
        "adaptive_recovery_frames": recovery - last_move,
        "edge_crop": args.edge,
        "resolved_edge_adjacent_mad_47_through_50": instant.tolist(),
        "raw_edge_adjacent_mad_47_through_50": raw_change.tolist(),
        "hud_adjacent_mad_47_through_49": hud_step.tolist(),
        "hud_pixels_measured": int(hud_visible.sum()),
        "settled_raw_phase_swing_rgb8": phase_range[0],
        "settled_resolved_phase_swing_rgb8": phase_range[1],
    }
    (args.trial / "fallback-metrics.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    canvas = Image.new("RGB", (3 * 334 + 12, 526), "#171d24")
    labels = ImageDraw.Draw(canvas)
    for col, i in enumerate(groups):
        x = 12 + col * 334
        labels.text((x, 8), ("Before", "Forced miss / HUD fallback", "After")[col], fill="white")
        img = Image.fromarray(rgb(paths[i], "resolved"))
        img.save(args.trial / f"fallback-{i}-720p.png")
        canvas.paste(img.resize((320, 180)), (x, 28))
        canvas.paste(Image.fromarray(hud_final[col]), (x, 219))
        detail = Image.fromarray(world[i])
        detail.thumbnail((320, 86), Image.Resampling.NEAREST)
        canvas.paste(detail, (x, 432))
    canvas.save(args.trial / "fallback-comparison.png")

    size = (3 * (x1 - x0), 3 * (y1 - y0))
    animation = []
    for phase in range(4):
        panel = Image.new("RGB", (2 * size[0] + 36, size[1] + 38), "#171d24")
        draw = ImageDraw.Draw(panel)
        for col, title in enumerate(("Raw input", "Motion Grid after stopping")):
            x = 12 + col * (size[0] + 12)
            draw.text((x, 8), f"{title} | phase {phase}", fill="white")
            image = Image.fromarray(np.round(phase_medians[col][phase]).astype(np.uint8))
            panel.paste(image.resize(size, Image.Resampling.NEAREST), (x, 26))
        animation.append(panel)
    swatches = Image.new("RGB", (animation[0].width, 4 * animation[0].height))
    for i, frame in enumerate(animation):
        swatches.paste(frame, (0, i * frame.height))
    palette = swatches.quantize(colors=256)
    animation = [frame.quantize(palette=palette, dither=Image.Dither.NONE) for frame in animation]
    animation[0].save(args.trial / "settled-phases.gif", save_all=True, append_images=animation[1:],
                      duration=250, loop=0)


if __name__ == "__main__":
    main()
