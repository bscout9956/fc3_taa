"""Build a visual comparison and measure grayscale levels away from RTSS."""
import json
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw


def main():
    directory = Path(__file__).resolve().parent / "range-fix"
    panels = (
        ("scene", "Game view"),
        ("raw", "Raw depth"),
        ("linearized-200", "Linearized depth at 200 world units"),
        ("linearized", "Linearized depth at 24 world units"),
    )
    width, height, margin = 640, 360, 12
    canvas = Image.new("RGB", (2 * width + 3 * margin, 2 * (height + 24 + margin) + margin), "#171d24")
    draw = ImageDraw.Draw(canvas)
    metrics = {}
    for index, (stem, label) in enumerate(panels):
        sample = Image.open(directory / f"{stem}.png").convert("RGB")
        assert sample.size == (1280, 720)
        x = margin + index % 2 * (width + margin)
        y = margin + index // 2 * (height + 24 + margin)
        draw.text((x, y + 2), label, fill="white")
        canvas.paste(sample.resize((width, height), Image.Resampling.LANCZOS), (x, y + 24))
        if stem != "scene":
            rgb = np.asarray(sample)[60:680, 40:1240]
            assert np.equal(rgb[:, :, 0], rgb[:, :, 1]).mean() > .995
            metrics[stem] = {"gray_percentiles_5_50_95": np.percentile(rgb[:, :, 0], [5, 50, 95]).tolist()}
    canvas.save(directory / "comparison.png")
    (directory / "metrics.json").write_text(json.dumps(metrics, indent=2) + "\n")
    print(json.dumps(metrics, indent=2))


if __name__ == "__main__":
    main()
