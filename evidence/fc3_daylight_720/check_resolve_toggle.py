"""Measure raw geometry and patch counts before and after the HUD resolve toggle."""
import argparse
import ctypes
import json
from pathlib import Path
import struct
import subprocess
import sys

import numpy as np
from PIL import Image, ImageDraw
from aim import Section


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trial", type=Path)
    parser.add_argument("mode", choices=("on", "off"))
    args = parser.parse_args()
    camera = Section()
    first = struct.unpack("<QQ", ctypes.string_at(camera.p + 112, 16))
    frames = []
    for i in range(12):
        label = f"{args.mode}-{i:02}"
        subprocess.run([sys.executable, str(Path(__file__).with_name("command.py")), str(args.trial),
                        "snapshot", label], check=True, stdout=subprocess.DEVNULL)
        image = np.array(Image.open(args.trial / f"{label}.png"))
        frames.append(image[160:285, 960:1230])
    last = struct.unpack("<QQ", ctypes.string_at(camera.p + 112, 16))
    swing = np.ptp(np.stack(frames), axis=0).max(axis=-1)
    image = np.asarray(frames[0]).copy()
    image[swing >= 5] = [250, 100, 36]
    Image.fromarray(image).save(args.trial / f"{args.mode}-variation.png")
    result = {
        "frames": len(frames),
        "camera_patches": last[0] - first[0],
        "rejected_patch_candidates": last[1] - first[1],
        "pixels_changing_by_5_or_more_levels": int((swing >= 5).sum()),
    }
    (args.trial / f"{args.mode}.json").write_text(json.dumps(result, indent=2) + "\n")
    print(args.mode, result)
    if args.mode == "off":
        panels = [("on", "Resolve enabled"), ("off", "Resolve disabled")]
        canvas = Image.new("RGB", (2 * 540 + 36, 288), "#171d24")
        labels = ImageDraw.Draw(canvas)
        for index, (state, title) in enumerate(panels):
            x = 12 + index * 552
            labels.text((x, 8), title, fill="white")
            sample = Image.open(args.trial / f"{state}-variation.png")
            canvas.paste(sample.resize((540, 250), Image.Resampling.NEAREST), (x, 26))
        canvas.save(args.trial / "toggle-comparison.png")
        assert result["camera_patches"] == 0
    else:
        assert result["camera_patches"] > 0


if __name__ == "__main__":
    main()
