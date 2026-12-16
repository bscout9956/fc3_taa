# Locked daylight roof-edge jitter test

The campaign time-of-day setter was verified in the existing Amanaki save using
the native functions called by the game's `GetTimeOfDay`, `SetTimeOfDay`, and
`SetTimeScale` Lua bindings. The editor-export probe stopped at its signature
check. The campaign probe set 00:00 and 14:00 and the roof and sky changed
visibly at the same camera pose. The 14:00 readback and scale zero matched
before and after capture. The original time scale was restored to 1.000 before
closing FC3. The DLL used for capture had MD5
`6b17d2a8ba5742975af7f03aaf118dca`.

The campaign map showed no fast-travel markers at this save. The harness
walked out of the Amanaki safehouse and framed a corrugated roof silhouette
from the village. The 1280×720 native capture bypassed TAA and gathered 12
frames in each block, with jitter off, four rook phases, and jitter off again.
Recorded poses differed by at most 0.00004 in one component.

| Roof crop, x=910–977 and y=135–182 | Jitter off before | Four rook phases | Jitter off after |
| --- | ---: | ---: | ---: |
| Median difference between same-phase frames, RGB8 | 0.331 | 0.514 | 0.059 |
| Median difference between different-phase frames, RGB8 | 0.192 | 0.463 | 0.045 |
| Repeatable phase-dependent pixel changes | 0 | 0 | 0 |
| Clean sky-to-roof columns with a boundary change | 2 of 44 | 1 of 44 | 1 of 46 |

A repeatable change requires at least four RGB8 levels of phase swing in one
channel and no more than two levels of within-phase range. Clean columns have
a single contiguous sky-to-roof transition in every frame. The rook block
reported 60 successful buffer patches by its last frame, but the raw roof
staircase showed no measurable phase-dependent coverage on this crop.

- [Midnight and daylight](live/day-night-comparison.png) and [campaign clock transcript](live/transcript.txt).
- [Four raw phases and average](live/edge-comparison.png), [metrics](live/edge-metrics.json), and [native captures](live/).
- [Map as rendered by the game](live/map-ready.png).

The opt-in `tools/launch_game.ps1 -DaylightTest <directory>` control accepts
`read`, `set <hour>`, `hold <hour>`, `release`, and `snapshot <label>` through
`command.py`. Pair it with `-StaticCapture <directory>` to collect the jitter
controls. The clock routines are checked against the installed DX11 build
before use. The game installation's save files and `data_win32/` were left
outside the tool's write path.

## Resolve-on cross-check

The camera was walked back to the same corrugated eave and reframed slightly.
The campaign clock was locked at 14:00 before and after the 1280×720 capture.
Motion grid ran before the HUD on all 64 frames, with 16 raw input samples
per phase taken before the resolve drew. The capture used DLL MD5
`9a9300ad08c723cdc5667ad3217b9065`.

On the clear upper section of the eave, the roof boundary held the same pixel
row in all 135 clean columns across all 64 frames. Different-phase raw samples
differed by 0.0229 RGB8 levels and same-phase samples by 0.0240. The lower
section corresponding to the original bypass crop also showed zero repeatable
phase changes, with all 12 clean columns fixed. The difference between the
two test configurations therefore does not account for the missing phase
signal on this roof.

- [Resolve-on raw phases](crosscheck/edge-comparison.png) and [metrics](crosscheck/edge-metrics.json).
- [Lower eave](crosscheck/lower-eave-comparison.png) and [metrics](crosscheck/lower-eave-metrics.json).
- [Captured view](crosscheck/roof-framed.png) and [clock transcript](crosscheck/transcript.txt).

## Scene depth trace

The opt-in `-RoofTrace` run sampled the same high-contrast roof edge at four
successive phases before motion grid. Its bit-packed D24 scene depth already
contained the matching silhouette when the world target was unbound. The
roof-versus-sky mask matched exactly across all phases, even though some
interior roof depth values differed by up to 65 counts out of 16,777,215. This
puts the phase-invariant edge in the geometry pass and rules out the resolve
or final color composite as its source in this test.

Slot 1 of the vertex stage held camera buffers the jitter hook had patched at
several events in that pass. The pass-level captures cannot show whether the
particular vertex shader used the patched fields. The baseline trace recorded
no ordinary draw callbacks. A read of the live context showed that the D3D11
runtime replaced those draw slots with native entry points after the proxy
installed the vtable hooks. The external frame debugger also conflicted with
the game proxy at startup. The native follow-up targets the runtime entry
points directly for the opt-in trace.

- [Scene depth versus final silhouette](native-trace/trace/silhouette-trace.png) and [depth coverage](native-trace/trace/depth-coverage.json).
- [Matching pass events and camera bindings](native-trace/trace/silhouette-events.json) and [live draw entries](native-trace/trace/live-slots.txt).

### Individual roof draw

The native-entry follow-up observed 423–559 draw calls per traced frame. One
`DrawIndexed` with 480 indices changed the roof's material color while leaving
the sky untouched on all four phases. It used the same vertex shader, the same
full-size depth target, and the same camera buffer in vertex slot 1. That
buffer was in the camera hook's successful-patch list on all four phases.
The mask of pixels changed by the draw differed by 0, 0, 1, and 0 pixels from
phase zero. The corresponding scene depth silhouette differed by the same
counts. This identifies the draw and bound resource. It does not establish
which fields in that resource the vertex shader uses to calculate position.

- [Roof pixels immediately before and after the indexed draw](native-draw/trace/roof-geometry-draw.png).
- [Per-phase draw events and bound buffers](native-draw/trace/roof-geometry-draw.json) and [depth mask counts](native-draw/trace/depth-coverage.json).

### Roof shader inputs and discard upload fix

The 480-index roof draw's vertex shader writes `SV_Position` using four dot
products with `cb1[0]` through `cb1[3]`. Those are `_ViewRotProjectionMatrix`
at byte offset 0 in the 896-byte viewport buffer. The original GPU readbacks
showed zero translation in every phase. The buffer was listed as patched, but
subsequent `WRITE_DISCARD` uploads could replace its contents during the frame.

The clean fix build (`DFE3C707BAE4E3E2D32F74DEFC2C6210`) patches each
`WRITE_DISCARD` upload of a validated 896-byte viewport buffer. The resource
bound at the roof draw received 108–109 successful discard patches per traced
frame. The same save and roof were used at 14:00 with time scale zero. The
camera was matched by heading, then held fixed within the capture. The setup
uses renderer captures at 1280×720. Windows scaled the client to 1600×900.

| Phase | GPU translation in screen pixels | Native depth coverage changes vs. phase 0 |
| --- | --- | ---: |
| 0 | (−0.25, +0.25) | 0 |
| 1 | (+0.25, +0.25) | 34 |
| 2 | (−0.25, −0.25) | 49 |
| 3 | (+0.25, −0.25) | 27 |

The pre-UI motion-grid test captured 16 raw frames per phase. The roof/sky
boundary moved with phase in 61 of 74 clean columns, and 255 pixels in the
crop met the repeatable RGB change threshold. The phase average uses linear
color and the same texel addresses in every phase. This run verifies coverage
and provides a static reference for a subsequent resolve comparison.

- [Original shader disassembly](vertex-capture/trace/phase-0-roof-vs.asm) and [GPU position rows before the fix](vertex-capture/trace/projection-metrics.json)
- [GPU position rows after the fix](roof-discard-fix/trace/projection-metrics.json), [native depth masks](roof-discard-fix/trace/depth-coverage.json), and [draw comparison](roof-discard-fix/trace/roof-geometry-draw.png)
- [Raw phase comparison and average](roof-discard-fix/edge-comparison.png), [raw coverage counts](roof-discard-fix/edge-metrics.json), and [clock transcript](roof-discard-fix/transcript.txt)

### Same-camera static A/B

The clean test build (`5C4960C5C6422756E9A3440310CE6B85`) captured 64 frames
per resolve on the same roof, at 1280×720 and 14:00 with the clock stopped.
Shipping ran first, then the opt-in same-camera command switched to motion
grid and allowed five seconds for history to settle before the second capture.
The camera stayed fixed across both trials. The saved reference was from
a prior launch about 0.09 game units away. Its pixel comparison used an
integer translation fitted to the two raw phase averages, with a remaining
reference-to-reference RGB8 error of 12.56 in the edge band. Pixel-matched
scores use the current raw four-phase average as their reference.

| Roof edge measurement (RGB8 levels) | Shipping | Motion grid |
| --- | ---: | ---: |
| Median frame error against saved average, translated | 14.65 | 15.21 |
| Median frame error against same-camera average | 7.65 | 7.88 |
| Mean phase-to-phase range | 19.17 | 19.86 |

The input range was 20.54. All 64 shipping frames took depth reprojection
at Present. All 64 motion-grid frames used the motion-grid branch before
the game UI. Screenshots show phase 0 from each trial. The metrics use all
four phases and the sky-to-roof boundary crop, away from UI.

- [Comparison and references](roof-static-ab-windowed/comparison.png)
- [Shipping at 720p](roof-static-ab-windowed/shipping-720p.png) and [motion grid at 720p](roof-static-ab-windowed/motion-grid-720p.png)
- [Metrics](roof-static-ab-windowed/metrics.json) and [clock transcript](roof-static-ab-windowed/transcript.txt)

### Adaptive Motion Grid

The clean `4F7BE25D33B0BB91F47224486A452D63` build captured 64 pairs per mode
at each stationary camera pose. The first arm used `-MotionGrid -MotionClarity`.
The campaign comparison command switched to the default adaptive policy of
`-MotionGrid` and allowed the ring to settle before capture. Both arms had
16 samples per phase, and camera metadata was identical between arms. The
clock remained at 14:00 and the renderer captured native 1280×720 pixels.

| Test | Prefer motion clarity | Adaptive Motion Grid |
| --- | ---: | ---: |
| Roof mean phase swing (RGB8) | 19.306 | 0.003 |
| Roof median frame error vs. same-camera average (RGB8) | 7.044 | 0.232 |
| Fan mean dark trail on newly exposed ceiling (luma8) | 0.070 | 0.086 |
| Fan newly exposed samples darkened by at least 4 luma8 | 0.15% | 0.40% |

The roof reference is a linear-light fixed-texel average of four phase
medians. For a second check, the analysis independently reconstructed the
rolling average using the actual consecutive inputs to each adaptive frame.
All examined repeating edge samples matched that output within one RGB8
level per channel. The fan masks follow the blade in each run; its angle was
free-running. Newly uncovered fan pixels usually failed the phase-repeat
check and the depth-checked path handled them. The windowed display setting
used for repeatable camera input was restored after capture.

- [Roof phase animation](adaptive-roof/phase-cycle.gif), [screenshots](adaptive-roof/comparison.png), and [metrics](adaptive-roof/metrics.json)
- [Fan screenshots](adaptive-fan/fan-comparison.png) and [metrics](adaptive-fan/fan-metrics.json)
