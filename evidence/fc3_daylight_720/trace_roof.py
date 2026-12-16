"""Identify native pass captures containing the roof silhouette."""
import json
from pathlib import Path
import re
import sys

import numpy as np
from PIL import Image, ImageDraw


def rgb(path, fmt, height, width):
    if fmt in (24, 26):
        data = np.fromfile(path, dtype="<u4").reshape(height, width)
        if fmt == 24:
            return np.stack([(data >> (10 * i)) & 1023 for i in range(3)], axis=-1) / 1023
        values = []
        for offset, mantissa in ((0, 6), (11, 6), (22, 5)):
            code = data >> offset
            exponent = ((code >> mantissa) & 31).astype(np.int32)
            integer = (code & ((1 << mantissa) - 1)) / (1 << mantissa)
            values.append(np.where(exponent == 0, integer * 2 ** -14,
                                   (1 + integer) * np.exp2(exponent - 15)))
        return np.stack(values, axis=-1)
    rgba = np.fromfile(path, dtype="u1").reshape(height, width, 4)
    order = [0, 1, 2] if fmt in (27, 28, 29) else [2, 1, 0]
    return rgba[:, :, order] / 255


def depth(path, fmt, crop):
    packed = np.fromfile(path, dtype="<u4").reshape(720, 1280)[crop]
    return packed.view("<f4") if fmt in (39, 40, 41) else (packed & 0xffffff) / 16777215


def fit(values, sky):
    roof, outside = np.median(values[~sky]), np.median(values[sky])
    if not np.isfinite(outside + roof) or np.isclose(outside, roof, atol=1e-7):
        return 0.0, np.zeros_like(sky)
    threshold = (outside + roof) / 2
    boundary = values > threshold if outside > roof else values < threshold
    # Balanced score so a filled or cleared surface cannot score well by area alone.
    return float((boundary[sky].mean() + (~boundary)[~sky].mean()) / 2), boundary


def main():
    trace = Path(sys.argv[1])
    reference = np.array(Image.open(sys.argv[2]).convert("RGB"))
    summary, panels, roof_panels, draw_masks, depth_masks, depth_samples = {}, [], [], [], [], []
    for phase in range(4):
        lines = (trace / f"phase-{phase}.txt").read_text().splitlines()
        x0, y0, x1, y1 = (int(c) for c in re.search(r"crop=([0-9,]+)", lines[0])[1].split(","))
        crop = np.s_[y0:y1, x0:x1]
        source = reference[crop].astype(np.float32)
        sky = (source[..., 2] > 120) & (source[..., 2] - source[..., 0] > 35)
        assert 0.1 < sky.mean() < 0.9, "choose a crop containing both sky and opaque roof"
        names = {int(line.split()[0]): line for line in lines[1:]}
        results = {"color": [], "depth": []}
        draw_samples = {}
        for path in sorted(trace.glob(f"phase-{phase}-event-*.bin")):
            entry = re.search(r"event-(\d+)-(color|depth)-(\d+)", path.stem)
            if entry is None:
                continue
            index, kind, fmt = entry.groups()
            index, fmt = int(index), int(fmt)
            data = rgb(path, fmt, y1-y0, x1-x0) if kind == "color" else depth(path, fmt, crop)
            if kind == "color" and " native-" in names[index]:
                draw_samples[index] = data
            values = data[..., 2] if kind == "color" else data
            score, boundary = fit(values, sky)
            if score >= .85:
                results[kind].append((score, index, names[index], data, boundary))
        summary[phase] = {"header": lines[0], "events": len(lines)-1,
                          "draw_callbacks": sum(" draw " in line for line in lines[1:]),
                          "native_draw_callbacks": sum(bool(re.search(r" native-\S+-after ", line)) for line in lines[1:]),
                          "command_lists": sum(" command-list " in line for line in lines[1:]),
                          "matching_color_events": [(a,b,c) for a,b,c,_,_ in results["color"]],
                          "matching_depth_events": [(a,b,c) for a,b,c,_,_ in results["depth"]]}
        candidates = []
        for before, raw in draw_samples.items():
            tag = names[before].split()[1]
            after = before + 1
            if not tag.endswith("-before") or after not in draw_samples or names[after].split()[1] != tag.removesuffix("-before") + "-after":
                continue
            changed = np.abs(raw - draw_samples[after]).max(axis=2) > .012
            score = float((changed[~sky].mean() + (~changed)[sky].mean()) / 2)
            if score >= .70:
                candidates.append((score, before, after, int(changed.sum()), names[before]))
        candidates.sort(reverse=True)
        summary[phase]["native_draw_roof_candidates"] = candidates[:12]
        geometry = next((candidate for candidate in candidates
                         if "native-indexed-" in candidate[4] and " dsv=0x0 " not in candidate[4]), None)
        if geometry:
            _, before, after, _, event = geometry
            summary[phase]["roof_geometry_draw"] = {"before": before, "after": after, "state": event}
            changed = np.abs(draw_samples[before] - draw_samples[after]).max(axis=2) > .012
            draw_masks.append(changed)
            overlay = np.clip(draw_samples[after] * 255, 0, 255).astype(np.uint8)
            overlay[changed] = [232, 135, 67]
            for label, tile in [("before draw", draw_samples[before] * 255),
                                ("after draw", draw_samples[after] * 255),
                                ("draw mask", overlay)]:
                roof_panels.append((f"Phase {phase} · {label}", np.clip(tile, 0, 255).astype(np.uint8)))
        panels.append((f"Phase {phase} · final daylight roof", source.astype(np.uint8)))
        first_depth = next(iter(results["depth"]), None)
        if first_depth:
            depth_samples.append(first_depth[3])
            depth_masks.append(first_depth[4])
        for kind in ("depth", "color"):
            # The back buffer can still hold the previous image on frame entry.
            first = next((item for item in results[kind] if kind == "depth" or not first_depth
                          or item[1] >= first_depth[1]), None)
            if first is None:
                panels.append((f"Phase {phase} · no matching {kind} capture", np.zeros_like(source, dtype=np.uint8)))
            else:
                score, index, _, data, mask = first
                image = (np.clip(data, 0, 1) * 255).astype(np.uint8) if kind == "color" else np.repeat((mask[..., None] * 255).astype(np.uint8), 3, axis=2)
                panels.append((f"Phase {phase} · {kind} at event {index}", image))
    (trace / "silhouette-events.json").write_text(json.dumps(summary, indent=2) + "\n")
    def save_sheet(tiles, filename):
        h, w = (side * 2 for side in tiles[0][1].shape[:2])
        canvas = Image.new("RGB", (3 * (w + 12) + 12, (len(tiles) // 3) * (h + 25) + 12), "#171d24")
        draw = ImageDraw.Draw(canvas)
        for i, (label, colors) in enumerate(tiles):
            x, y = 12 + i % 3 * (w + 12), 6 + i // 3 * (h + 25)
            draw.text((x, y), label, fill="white")
            canvas.paste(Image.fromarray(colors).resize((w, h), Image.Resampling.NEAREST), (x, y + 19))
        canvas.save(trace / filename)

    save_sheet(panels, "silhouette-trace.png")
    if roof_panels:
        save_sheet(roof_panels, "roof-geometry-draw.png")
        geometry_summary = {"per_phase": {phase: data.get("roof_geometry_draw") for phase, data in summary.items()},
                            "changed_pixel_mask_delta_vs_first_draw": [int(np.count_nonzero(mask != draw_masks[0])) for mask in draw_masks]}
        (trace / "roof-geometry-draw.json").write_text(json.dumps(geometry_summary, indent=2) + "\n")
        print(geometry_summary)
    for phase, values in summary.items():
        print(phase, values["events"], "events", values["draw_callbacks"], "draws",
              values["native_draw_callbacks"], "native draws",
              "first matching depth/color", [next(iter(values[f"matching_{k}_events"]), None) for k in ("depth", "color")])
    if len(depth_masks) == 4:
        metrics = {"coverage_changes_vs_phase_0": [int(np.count_nonzero(m != depth_masks[0])) for m in depth_masks],
                   "depth_payload_changes_vs_phase_0": [int(np.count_nonzero(sample != depth_samples[0])) for sample in depth_samples]}
        (trace / "depth-coverage.json").write_text(json.dumps(metrics, indent=2) + "\n")
        print(metrics)


if __name__ == "__main__":
    main()
