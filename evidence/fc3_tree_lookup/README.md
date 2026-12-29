# Corrected Leaf opt-in and live coverage

The launcher resets FC3_TAA environment variables. Passing the tree-only setting through the parent shell meant it was discarded ahead of game startup. `-TreeVectorsOnly` now sets it after that reset and enables the existing foliage capture route.

At 2560×1440 with Low vegetation and Halton jitter on, all 16 sampled native Leaf draws submitted with history. The [Motion Source view](low-source.jpg) shows foliage vectors covering the canopy. The live and baseline output differed on all 180 paired frames. On average 13.6% of the crop changed by more than one RGB code value. Normal Halton is on the left in the paired clip.

The Low distance sweep recorded a three-instance draw giving way to a two-instance draw. The two-instance draw submitted without prior pose on its first frame, then with history on the next. This confirms the consecutive-history fallback at the observed draw-batch change. The trace does not identify the engine's exact mesh LOD level.

[Low and High comparison](low-high-comparison.png) · [Low clip](low-clip/paired.mp4) · [Distance sweep](lod-clip/paired.mp4) · [Draw gate log](low-and-lod-gates.log) · [Matched draw coverage](low-trace-draw-coverage.json)

At High, all 16 stationary draw samples also submitted with history and all 180 same-frame A/B pairs changed. On average 11.6% of the crop changed by more than one RGB code value, compared with 13.6% at Low. The presets ran separately, so the percentages include variation in camera placement, wind and lighting. Both comparison rows show sharper leaves with vectors at the sampled frames.

In the High distance sweep, the three-instance batch gave way to a two-instance batch without history on its first frame. The two-instance batch resumed using history on the next frame, matching the Low fallback behavior. The logs identify the batch transition rather than the engine's specific LOD levels.

[Low and High comparison](low-high-comparison.png) · [High Motion Source](high-source.jpg) · [High stationary A/B](high-clip/paired.mp4) · [High distance sweep](high-lod-clip/paired.mp4) · [High gate log](high-gates.log)

Vegetation was restored to Low and FC3 was closed.

The paired videos remain in the local capture workspace. The comparison, source views, gate logs, and numerical measurements are retained in Git.
