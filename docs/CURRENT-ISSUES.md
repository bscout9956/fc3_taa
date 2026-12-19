# CURRENT-ISSUES — state of the FC3 TAA mod, and what to ask Ghidra

Written 2026-12-08. Purpose: give a fresh session enough context to run a **targeted**
reverse-engineering session in Ghidra without re-deriving anything already established, and
without re-opening leads that are closed.

This file is the *current* picture
only, and it supersedes older conclusions where they disagree.

## 2026-12-15 jitter path and static coverage audit

The implemented jitter injection is **before rasterization**. The Present resolve point-samples current
color at the original UV and uses jitter for history reprojection. Current source and the existing
2560×1440 proxy log establish successful projection-buffer writes and multiple camera-like signatures.
They leave draw-level attribution open. A successful patch counter or a resolving depth SRV cannot
establish which upload version the main depth and color draws consumed.

- The default rook sequence uses four ±0.25-pixel offsets. Halton(2,3) is also available.
  `camera::patch_jitter` converts the phase to NDC as `(2*px/W, 2*py/H)`. On a writable
  `Map`/`Unmap` path, the hook decodes base camera data first, then patches the x/y rows of
  FC3's position-relative projection data before forwarding Unmap. The effective clip displacement
  is `clip.xy += jitterNdc * clip.w`, with z and w unchanged. The
  `UpdateSubresource` camera probe can publish a camera and forwards the upload unchanged.
  The existing viewport hook forwards its arguments unchanged. Game vertex shaders have no jitter patch.
- The patcher deduplicates by resource pointer and camera frame index before decode. A fresh
  `WRITE_DISCARD` upload of the same resource in that frame can therefore bypass the patch.
  Other hazards to verify at draws are multiple cameras or projections, retained constant buffers,
  skipped uploads or Presents, and deferred recording or reuse. The resolve reconstructs the intended
  phase from shared flags, size and frame index. It lacks a record of the actual phase used by a draw.
- D3D UVs and target pixels have y down. NDC has y up. The stored phase in the current code moves
  geometry by `(+px,-py)` screen pixels if the scene viewport matches the shared size. The
  shared dimensions are published from the back-buffer descriptor at Present. Log the actual
  scene viewport origin and extent, color RTV and depth DSV sizes, sample counts, and the mapping
  through post/upscale to the back buffer. A first frame, resize or scene/back-buffer size
  mismatch can make an already-rendered phase disagree with the phase removed at resolve.
- Trace the main depth prepass, opaque world color, and any alpha-tested geometry that shares
  that depth. Use the same phase on corresponding depth and color draws. Identify alternate
  viewports, shadow maps, reflections, sky, full-screen post passes, and HUD/composite draws
  by bindings and draw order. Keep the first experiment to stable opaque geometry. Present
  reads the final game back buffer after game post/UI and before the proxy HUD. Verify the FXAA
  override or capture upstream of it. Depth publication and back-buffer size alone establish
  neither coverage nor correct reprojection.
- Depth reprojection removes the current NDC offset, reconstructs from current depth and base
  camera, and projects through the previous jittered VP. The cyclic path uses a VP for each
  raw texture but also resamples each through a linear sampler onto the current jittered grid.
  The no-depth fallback has a concrete contract gap. It uses `(jPrev-jCur)*invRes`, leaves
  `jPrev` at zero, and omits the NDC-to-UV Y flip for this code's phase convention. For static
  jittered grids the mapping is `uv + (prevScreenPx-curScreenPx)/size`, with
  `screenPx=(px,-py)` here. A stable history grid has previous phase zero by definition.
  Keep each history image paired with the applied phase, coordinate system, viewport and camera
  of its render. Reset on invalid provenance, interruptions, viewport/size changes or camera cuts.
  Current-depth-at-previous-UV and camera-only reprojection can also misregister history.
- Keep the projection hook as the first candidate if a draw trace verifies main-scene coverage.
  A draw-scoped viewport offset is the independent control on feature level 11. Add the signed
  screen-pixel offset to TopLeftX/Y, preserve extent/depth/scissor, and scope/restore it across
  scene and post draws. A setter-only hook misses inherited or reused viewport state and can
  affect unrelated draws. A shader variant can apply the same clip-space formula at the last
  stage that outputs SV_Position, with a known constant binding and per-draw pass selection.
  A VS-only replacement needs proof that no later stage rewrites position.

**Controlled test completed.** D3D11 WARP feature level 11 rendered a static triangle at 64×48.
The four clip-space and viewport phases produced four binary coverage masks and agreed at every
pixel. The phases changed 30, 36, 33 and 27 coverage bits relative to the fixed raster. Plain
fixed-grid four-phase averaging in linear coverage yielded RMS 0.01974 against a 16×16 samples
per pixel reference. Fixed sampling gave 0.06004 and the bilinear post-only control gave 0.03773.
Completed rolling four-phase averages were bit-identical. The
[coverage image](../evidence/jitter_audit/static_coverage.png) and local reproduction
(`run.cmd` then `../../harness/.venv/Scripts/python.exe compare.py` from
`evidence/jitter_audit`) are in the evidence directory. The existing projection sign probe passed
at 3.553e-15 reprojection error for its fixture. WARP verifies the mechanisms on a controlled
draw. The game scene's actual phase coverage and cause of lower-resolution shake remain open.

**FC3 acceptance test.** Capture consecutive raw frames at a verified pre-FXAA/pre-UI scene
output, including matching depth when available, for at least three complete rook cycles at the
low resolution and a native-resolution control. Use a locked static interior and exclude animated
materials, exposure changes, and compositing. Capture a zero-phase baseline with the same path,
then projection jitter, and use a scoped viewport-only control if projection fails. Grab the
resource and upload identities, applied offset, viewport and phase at every captured draw. For the
first test, average each raw phase exactly once at identical integer texel addresses in linear
color on a fixed output grid. Bypass motion, sharpening, clamp, adaptive rejection, recursive
history sampling and bilinear re-alignment. TAA-off also gates jitter and is insufficient for
capturing raw jittered frames. SHOWDEPTH=3 is a pulse diagnostic and cyclic mode reprojects raw
slots, so neither serves as this control. Require stable same-phase captures, different raw
silhouette coverage across phases, agreement between matching color/depth edges, and a stable
four-phase result closer to an area-coverage reference than fixed sampling. Save raw phase
crops, difference images and the averaged view before changing the shipping resolve.

### Live 1280×720 convergence capture

The `-StaticCapture` diagnostic bypassed the shipping resolve for the entire session.
It copied raw back-buffer bytes at Present before the proxy HUD, with the game's UI
already composed. FXAA override was active. Each run saved 12 zero-jitter frames,
12 rook frames, and 12 zero-jitter frames, with eight settling frames before each
block. The settled repeat waited 18 seconds after entering the existing save. Its
published camera matrix was identical across all 36 captures.

In a UI-free floor crop selected by reviewing the settled capture, different phases
in the first cycle differed by 0.615–1.276 mean absolute 8-bit RGB levels. Same-phase
repeats differed by 0.044–0.051 levels. Three independent four-phase averages differed
by 0.045–0.092 levels. A cabinet crop had visible brightness drift across cycles.
The floor result shows repeatable phase-dependent edge changes and local convergence
with fixed-texel averaging. The capture is final game color, so it does not identify
an individual draw's sample-coverage mask or measure error against a spatial reference.

[Raw phases and difference image](../evidence/fc3_static_720/settled/coverage.png) ·
[Running and cycle averages](../evidence/fc3_static_720/settled/convergence.png) ·
[Evidence and reproduction](../evidence/fc3_static_720/README.md)

### Live 1280×720 paired shipping-resolve A/B

Captured 12 consecutive raw input and shipping output pairs on the same indoor save,
frames 1044–1055. All four rook phases appear in three consecutive cycles. The camera
was constant throughout the capture. Its rotation matched the earlier run and the
largest position component difference was 0.00006 world units.

All 12 frames used the depth-reprojection shader branch with history weight 0.5.
Camera frames were adjacent and non-stale, and the published 1280×720 depth capture
was tagged with that same resolve index on each pair. This tag and the provenance
trust label establish binding and freshness. Depth-content validity and per-pixel
acceptance remain unmeasured.

| UI-free crop | Median adjacent raw MAD | Median adjacent shipping MAD | Median raw phase-mean MAD | Median shipping phase-mean MAD |
| --- | ---: | ---: | ---: | ---: |
| Floor | 0.674 | 0.934 | 1.059 | 1.089 |
| Cabinet | 0.028 | 1.001 | 0.107 | 0.916 |

MAD is the mean absolute 8-bit RGB difference, reported as a median over the respective
frame or phase comparisons. Same-phase repeats in the floor were around 0.012 in both
streams. The shipping path retained the phase-dependent variation on the floor and
introduced substantially more variation in the cabinet crop. The difference images
show changes along the cabinet sign and edges. These paired frames localize the
additional variation to the shipping depth resolve for this scene. They leave the
individual reprojection, depth-rejection and feedback contributions unresolved.

[Cabinet A/B](../evidence/fc3_resolve_ab_720/cabinet-comparison.png) ·
[Floor A/B](../evidence/fc3_resolve_ab_720/floor-comparison.png) ·
[Per-frame phase and depth log](../evidence/fc3_resolve_ab_720/frames.csv) ·
[Method and reproduction](../evidence/fc3_resolve_ab_720/README.md)

### Live 1280×720 bound depth and reprojection probe

On the same indoor save, frames 691–698 covered every rook phase twice. The camera
rotation matched the paired A/B and the largest position-component difference was
0.00009 world units. A separate float-output draw read the resolve's actual t2
binding, sampler, and constants after the shipping output was written. It used
the same HLSL classifier and kept the shipping color/history data intact.

The depth has visible contours corresponding to the cabinet and floor geometry.
Across both crops and all eight frames, all 211,008 samples returned `R_ACCEPT`.
Previous UV offsets followed the expected phase deltas. The maximum per-axis
deviation was 0.0473 px for the cabinet and 0.0286 px for the floor. The worst
per-frame 99th-percentile deviations were 0.0310 px and 0.0207 px respectively.

The full sampled NDC depth range was 0.941139–1. The largest possible relative
depth difference in that range is about 6.25%, below the shipping 20% threshold.
Consequently `R_DEPTH` could only trigger above the observed range. This is a
spatial check of the current depth texture at both UVs. The acceptance and UV
measurements account for the classifier branch and nominal phase alignment.
They leave the separate effect of
sampling and recursively reusing resolved color open.

[Cabinet probe](../evidence/fc3_depth_probe_720/cabinet-depth-reprojection.png) ·
[Floor probe](../evidence/fc3_depth_probe_720/floor-depth-reprojection.png) ·
[Per-frame evidence and reproduction](../evidence/fc3_depth_probe_720/README.md)

The saved UVs and color pairs also support an offline feedback replay. Replaying
the shipping bilinear lookup, current neighborhood clamp and blend against the
previous resolved frame matched captured RGB to within 0.098 mean absolute
8-bit levels per crop/frame. Substituting the previous raw frame for that input
increased adjacent-frame variation, even with feedback removed. A rolling
four-phase average at fixed texel addresses stayed far more stable.

| Median adjacent-frame MAD, same captured inputs | Floor | Cabinet |
| --- | ---: | ---: |
| Shipping resolve | 1.150 | 0.975 |
| Reprojected lookup into previous raw frame | 1.528 | 1.543 |
| Four-phase average on a fixed grid | 0.023 | 0.070 |

This makes the fixed output grid the next implementation target for the static
path. The raw-ring control uses one sample per rook phase at identical texels,
which differs from the current cyclic shader's reprojection into the current
jittered view. Treat the static control as a benchmark and establish history
validity under camera and object motion before applying it to moving content.
[Replay data and method](../evidence/fc3_depth_probe_720/README.md#offline-color-feedback-replay)

### Opt-in fixed-grid resolve implemented and A/B tested

`-FixedGrid` reuses the three raw-frame ring slots and combines them with current
color. The prototype samples all four at the same integer texel address, averages
in linear light, and writes back to the SDR buffer. The rook phase, camera pose
and projection, frame continuity, and target size/format determine ring validity.
The normal resolve handles ring warm-up and invalid frames. The mode is opt-in
because it covers the game UI and does not track object motion.

The clean 1280×720 A/B switched modes within one session on the existing indoor
save. Camera position was constant within the run, and its rotation matched the
saved reference. The largest position-component difference from the reference was
0.00002 world units. The capture recorded 12 shipping frames, three warm-up frames,
and 13 fixed-grid frames. The comparison uses the last 12 fixed-grid frames.

| UI-free crop | Shipping MAD to saved average | Fixed-grid MAD to saved average | Shipping adjacent MAD | Fixed-grid adjacent MAD |
| --- | ---: | ---: | ---: | ---: |
| Floor | 1.118 | 0.393 | 0.935 | 0.00043 |
| Cabinet | 5.553 | 4.953 | 1.036 | 1.236 |

Numbers are median mean absolute differences in 8-bit RGB levels. The cabinet's
raw brightness drifted during the switch, limiting what that crop says about
static shimmer. On every measured fixed-grid frame, the GPU matched the
independently computed rolling average of its exact inputs within one 8-bit RGB
level over the full frame. This verifies the GPU accumulation and the static
floor result. Convergence under camera movement and animated scene content
remains outside this test.

[Floor A/B](../evidence/fc3_fixed_grid_720/floor-ab.png) ·
[Cabinet A/B](../evidence/fc3_fixed_grid_720/cabinet-ab.png) ·
[Metrics and capture method](../evidence/fc3_fixed_grid_720/README.md)

### Moving-camera 1280×720 A/B

Two fresh launches loaded the same indoor save and applied twelve horizontal
SendInput pulses after the same recorded frame counts. Both yaw tracks matched at
every capture index and turned 31.24°. Each trial saved 64 consecutive raw/output
pairs. Shipping used depth reprojection throughout.

The prototype was active at the starting pose, switched to the shipping depth
resolve on camera frame 984, and stayed in that branch through the turn. All
12 frames with pose changes above the guard used the fallback. The first fallback
used zero history weight and its entire RGB output matched the current raw frame.
The last measured pose change was frame 1006. Fixed grid re-entered on frame 1009,
once the ring held four samples at the final pose. Before and after the turn the
fixed-grid frames agreed with the independent four-phase CPU average within one
8-bit RGB level over the whole frame.

This verifies the handoff for the tested camera turn. Moving-frame color still
comes from the shipping depth resolve. The synchronous paired captures were
used for frame and pose comparisons.

[Camera/resolve timeline](../evidence/fc3_moving_ab_720/motion-timeline.png) ·
[Matched-pose screenshots](../evidence/fc3_moving_ab_720/moving-ab.png) ·
[Playback and raw capture details](../evidence/fc3_moving_ab_720/README.md)

### Opt-in motion-aware fixed grid

`-MotionGrid` keeps three synchronized raw color and depth copies. Each prior
frame contributes through its own unjittered view-projection. The current raw
texel stays on the fixed output grid. History taps compare stored previous depth
with the expected previous view-space distance. Surviving weights are normalized
with the current sample. The prototype falls back when current full-size depth
is unavailable or history loses frame continuity.

The clean i686 build passed a WARP test using the compiled diagnostic shader.
A half-texel lookup across a synthetic depth edge retained 0.5 units of history
weight and rejected 2.5 across the three prior textures. The matching and
stationary texel cases retained 1.0 and rejected 2.0.

The live 1280×720 A/B recorded 64 pairs per arm on the indoor save. Both
decoded yaw tracks matched the saved 31.242° turn. Motion grid stayed active
for all 64 captured frames, including the 12 pose changes. At 18.22° the GPU
probe found history contributing at 869,163 pixels and a previous-depth
rejection at 12,179 pixels. The median same-pose output difference across the
twelve holds between turn steps fell from 1.474 to 0.455 RGB8 levels in a
UI-free center crop. Raw differences were 2.669 and 2.618 respectively. The
in-game minimap showed a duplicated outline when this build reprojected it
with scene color.

At 125% scale, FC3 was DPI-unaware and the physical client was 1600×900.
The swap-chain capture and repeatable mouse turn operated at the expected
1280×720 and 31.242° respectively. The game-only capture excludes other
windows, and the RTSS overlay was absent from the captured texture. The
desktop scaling and compatibility override settings were left as configured.

[Live A/B and depth-gate evidence](../evidence/fc3_motion_grid_720/README.md)

### Motion grid before the game HUD

Motion grid now resolves immediately after FC3's fullscreen world composite and
before its HUD depth-stencil bind on the same back buffer. An earlier bind has
the same target and depth transition, so the hook also requires the world
composite shader's slot-0 constant-buffer bind in the current frame. When that
signature is absent, that primary hook skips the frame. Runs using the shipping
resolve still resolve at Present.

The 1280×720 replay matched all twelve yaw steps of the saved 31.242° turn and
recorded motion grid on all 64 frames, with 16 samples per jitter phase. The
minimap regained its single outline. At the same eleven headings between
steps, median world-crop frame-to-frame RGB8 error was 1.480 for shipping,
0.473 for the old post-HUD motion grid, and 0.503 for pre-HUD motion grid.
Every pixel in that crop matched the final game output after UI compositing
for all 64 frames. This verifies the indoor scene and settings at 1280×720.

[Capture and analysis](../evidence/fc3_pre_ui_720/README.md) ·
[Minimap comparison](../evidence/fc3_pre_ui_720/minimap-comparison.png) ·
[Full-scene comparison](../evidence/fc3_pre_ui_720/scene-comparison.png)

#### Pre-HUD fallback

Motion Grid can also resolve at the first recognized HUD constant-buffer bind
after the world composite. In the saved trace the back buffer is byte-identical
at the primary HUD bind and this later bind. The minimap first appears after
the later bind. Present tracks completion separately from the hook claim. If
neither boundary completes a resolve, it keeps the already-composited HUD out
of temporal history, invalidates history, and suspends jitter for the next
frame until a safe resolve completes. This cannot undo jitter already applied
on a frame that misses both boundaries.

The opt-in daylight command `miss-pre-hud 48` bypasses the primary hook for
one frame after 48 completed comparison pairs. Captures mark the recovered
frame as `hud_fallback=true`. The outdoor 1280×720 replay at locked 14:00
recorded a 7.81° pan and 64 consecutive pre-UI Motion Grid pairs. Adaptive
smoothing resumed seven frames after the last camera movement. The primary
hook was skipped on pair 48, and the first HUD constants bind resolved that
same frame. Across the measured roof crop, settled phase variation was 1.43
RGB8 levels raw and 0.096 resolved. The forced frame changed the crop by
0.039 levels from its neighbor, in line with the neighboring 0.034–0.038
changes. The minimap kept its single outline and the measured HUD area changed
by 0.006 RGB8 levels into the forced frame. This run exercised a primary miss
with the secondary boundary available.

[HUD and roof comparison](../evidence/fc3_daylight_720/outdoor-hud-fallback/fallback-comparison.png) ·
[Settled-phase animation](../evidence/fc3_daylight_720/outdoor-hud-fallback/settled-phases.gif) ·
[Measurements](../evidence/fc3_daylight_720/outdoor-hud-fallback/fallback-metrics.json)

### Amanaki ceiling fan with the camera fixed

Both 1280×720 trials loaded the same save at the exact same camera pose, and
pre-HUD motion grid stayed active for all 64 frames. Comparing each mode's
resolved output against its own raw frame, the mean dark residual on pixels
just uncovered by a blade was 2.560 luma levels for shipping and 0.075 for
motion grid. The mean residual normalized to the previous blade contrast fell
from 15.86% to 0.46%. This verifies one independently animated world object.
The test captures the output effect, with per-pixel depth acceptance on the
fan still unmeasured.

[Fan A/B and analysis](../evidence/fc3_amanaki_fan_720/README.md) ·
[Visual comparison](../evidence/fc3_amanaki_fan_720/fan-comparison.png)

### Amanaki turn and stationary edge comparison

Motion grid stayed active through all twelve steps of a matched 7.81° turn
with the fan rotating. Mean dark blade residual on recently uncovered ceiling
fell from 1.511 luma levels for shipping to 0.008 for motion grid. On stationary
edges after the turn, motion grid reduced window-slat variation from 3.861 to
0.550 RGB8 levels and retained more edge contrast than shipping. Cyclic Raw
softened the tested edges more than shipping at the spawn pose. It remains
opt-in and can be selected with `-CyclicRaw` for comparison.

A separate zero/rook/zero capture bypassed the resolve. At the Amanaki pose,
the roof, window, and shelf showed no repeatable raw phase signal above
same-phase variation, despite the hook reporting six buffer patches per rook
frame. The earlier floor capture did show a phase signal. The next coverage
check should trace which patched projection, if any, is consumed by the
world geometry draws that produce the Amanaki edges.

[Static edges and raw phase controls](../evidence/fc3_amanaki_fan_720/README.md) ·
[Stationary edge comparison](../evidence/fc3_amanaki_fan_720/static-edge-comparison.png)

### Daylight test on an exterior Amanaki roof

An opt-in `-DaylightTest` probe sets and holds the campaign clock through the
native routines behind the Lua clock bindings. The same camera showed distinct
midnight and daylight lighting. At 14:00 with time scale zero, a native
1280×720 zero/rook/zero capture bypassed TAA and recorded a roof edge against
the sky. No repeatable phase changes were measured across the 68×48 crop.
During the rook block, the boundary stayed in the same pixel row in 43 of 44
clean roof columns. The zero-jitter controls showed similar boundary drift.
This extends the Amanaki jitter-coverage finding to a high-contrast exterior
silhouette.

[Daylight and raw phase evidence](../evidence/fc3_daylight_720/README.md)

### Resolve-on roof cross-check and draw trace

At locked 14:00 and 1280×720, the running pre-HUD motion grid provided 64 raw
inputs across all four phases. None of the 135 clean columns on the upper eave
changed the pixel row of the roof boundary. Rechecking the lower section used
in the bypass run also found zero repeatable phase changes.

An opt-in native draw trace identified the roof's 480-index `DrawIndexed` on
all four phases by capturing the target immediately before and after the
call. Vertex constant-buffer slot 1 held the same resource, which the camera
hook patched on all four phases. Its changed-pixel mask and the scene's D24
roof mask differed from phase 0 by 0, 0, 1, and 0 pixels. This places the lack
of meaningful phase-dependent coverage at the geometry stage. The captured roof
vertex shader writes `SV_Position` from `cb1[0..3]`, the rows of
`_ViewRotProjectionMatrix`. The GPU's bound rows were unchanged in all four
phases even though the same buffer identity appeared in the patch log.

[Resolve-on raw phase comparison](../evidence/fc3_daylight_720/crosscheck/edge-comparison.png) ·
[Roof draw and pixel masks](../evidence/fc3_daylight_720/native-draw/trace/roof-geometry-draw.png) ·
[Roof shader disassembly](../evidence/fc3_daylight_720/vertex-capture/trace/phase-0-roof-vs.asm) ·
[Original GPU position rows](../evidence/fc3_daylight_720/vertex-capture/trace/projection-metrics.json)

The hook had keyed its once-per-frame patch to the buffer identity. FC3 issued
108–109 `WRITE_DISCARD` uploads per traced frame to the resource bound at the
roof draw. Each discard replaces the data, so the identity alone could not
carry a patch across uploads. The Unmap hook now patches each discard of the
896-byte viewport buffer after the existing camera checks.

On the same Amanaki roof at locked 14:00 and 1280×720, the new GPU readback
showed the expected ±0.25-pixel translation on both axes across all four
phases. The scene depth coverage mask changed by 34, 49, and 27 pixels in
phases 1–3 relative to phase 0. A separate 64-frame pre-UI capture with motion
grid enabled showed repeatable raw boundary movement in 61 of 74 clean roof
columns. The resolve math and defaults were untouched. Recheck convergence
and resolve quality with genuine coverage changes before choosing a default.

[Native projection readback](../evidence/fc3_daylight_720/roof-discard-fix/trace/projection-metrics.json) ·
[Raw phases and fixed-texel average](../evidence/fc3_daylight_720/roof-discard-fix/edge-comparison.png)

### Same-camera static roof A/B after the jitter fix

At 1280×720 and locked 14:00, one session captured 64 frames per resolve
without moving the camera. All shipping frames used `depth-reprojection` and
all motion-grid frames used `motion-grid` before UI. On the roof boundary,
shipping had a median RGB8 error of 7.65 against the same-camera four-phase
average, versus 7.88 for motion grid. Against the saved prior average, after
integer translation, the values were 14.65 and 15.21. The original framing
still accounts for material reference error in that comparison.

The edge's mean phase swing was 20.54 RGB8 levels in the raw input, 19.17 in
shipping, and 19.86 in motion grid. Both retain most of the phase variation.
Motion grid showed no static quality advantage on this roof edge.
Across the 92 pixels with measurable phase changes, motion-grid output was
within one RGB8 level per channel of that frame's raw input in 94.9% of
pixel-frame samples. The motion-grid shader uses current color at sky depth
and drops taps whose previous depth no longer matches. At a silhouette those
cases also include legitimate changes in subpixel coverage. A static coverage
test needs to keep those samples and assess moving-object trails separately.

[Roof screenshots and averages](../evidence/fc3_daylight_720/roof-static-ab-windowed/comparison.png) ·
[Measurements](../evidence/fc3_daylight_720/roof-static-ab-windowed/metrics.json)

### Adaptive static edges in Motion Grid

Motion Grid keeps two rook cycles when **Prefer motion clarity** is off. Once
the camera has held still for eight consecutive samples, each pixel compares
its four current colors with their corresponding phases from the prior cycle.
Matching pixels use a fixed-texel four-phase average in linear light. A phase
that fails the repeat check or a moving camera uses the depth-checked motion
path. The HUD option or `-MotionClarity` keeps the latter path throughout.
Adaptive Motion Grid with Rook is now the gameplay default. **F10 → TAA →
Enable resolve** still turns the resolve and its jitter off together.
`-Shipping` selects the legacy resolve, and the capture-only baseline and
explicit Fixed Grid or Cyclic Raw launches preserve their existing paths.

In the same-camera Amanaki roof A/B at locked 14:00 and 1280×720, the adaptive
path reduced the edge's mean phase swing from 19.31 to 0.003 RGB8 levels.
Median frame error against the same-camera four-phase reference fell from
7.04 to 0.23. All examined repeating edge samples matched a rolling average of
their exact inputs within one RGB8 level per channel.

A separate same-camera comparison on the turning Amanaki fan found mean
dark-trail residuals of 0.070 luma8 with **Prefer motion clarity** on and 0.086
with adaptive accumulation. The adaptive repeat check passed at 2.24% of
newly uncovered blade pixel samples with enough captured history for analysis.
This gives a near-static edge on the roof with a small, measurable trade-off
on the tested moving object. The adaptive policy still uses depth-checked
history during camera movement.

[Roof phase animation](../evidence/fc3_daylight_720/adaptive-roof/phase-cycle.gif) ·
[Roof comparison](../evidence/fc3_daylight_720/adaptive-roof/comparison.png) ·
[Roof measurements](../evidence/fc3_daylight_720/adaptive-roof/metrics.json) ·
[Fan comparison](../evidence/fc3_daylight_720/adaptive-fan/fan-comparison.png) ·
[Fan measurements](../evidence/fc3_daylight_720/adaptive-fan/fan-metrics.json)

### Daylight foliage and static edge stability at 1440p

At 2560×1440 outside the Amanaki safehouse with the campaign clock held at
14:00, 64 client-area samples per trial compared adaptive Motion Grid, Cyclic
Raw, TAA Off, and a repeat of Motion Grid at the same camera pose. Gameplay
DoF used the game preset throughout. The log confirmed the pre-HUD resolve
in both Motion Grid trials and continued resolves with the three-slot ring in
Cyclic Raw. The dominant camera matrix was identical across all trials.

Cyclic Raw had a 95th-to-5th-percentile vertical edge swing of 0.84 px on the
cable against the sky and 0.48 px on the roof. The same estimator measured zero
in both Motion Grid trials and TAA Off. Motion Grid still had visible foliage
variation. Mean successive-sample luma change in that crop was 3.58 in both
Motion Grid trials, 8.24 with Cyclic Raw, and 0.27 with TAA Off. The displayed
samples were acquired independently of Present and were not phase-locked.
These color changes include wind, sky animation, and TAA. The edge measurements
confirm the visible oscillation in Cyclic Raw at this pose.

[Comparison](../evidence/fc3_foliage_1440/complete/comparison.png) ·
[Animated crops](../evidence/fc3_foliage_1440/complete/motion-crops.gif) ·
[Measurements](../evidence/fc3_foliage_1440/complete/metrics.json)

### Cyclic Raw tap trace and Motion Grid static edge trial

Cyclic Raw reconstructs a world point by removing the current projection
jitter, then projects that point through each older frame's jittered matrix.
For a static camera this gives `older jitter - current jitter` in screen
pixels. Each older tap can shift by half a pixel in either axis while the
current tap stays at the output texel. Bilinear history sampling softens
the image and changes the edge footprint on each phase.

A diagnostic build tested the same Amanaki cable and roof at 2560×1440 and
14:00. Cyclic Raw measured 0.96 px and 0.88 px of vertical edge swing. Holding
only its three history taps at the output texel reduced both measurements to
zero at this estimator's precision. The ring, SDR blend, and post-HUD
placement were held fixed. The tap override was used for the capture only.

`tools/launch_game.ps1 -StaticEdgeTrial` opts in to a broader phase-repeat
check for adaptive Motion Grid with Rook jitter. Once the camera has settled,
each channel can tolerate drift up to one eighth of its four-phase contrast,
with the original 1.5 RGB8 floor and a 6 RGB8 cap. All four phases still have
to match their counterparts in the prior cycle. The same four fixed texels
are averaged in linear light and the pre-HUD boundary and moving-camera
path are unchanged. The default still uses the original repeat check.

In six alternating 36-sample pairs at the same pose, the trial reduced mean
successive-sample luma change in the foliage crop in all six pairs. The median
across runs was 2.76 for normal Motion Grid and 1.41 for the trial. Both rigid
edges stayed stable in all pairs. The minimap stayed sharp in the gameplay
captures. Differences in idle weapon animation limit the weapon comparison,
and the test did not establish weapon trail behavior during a turn.

[Cyclic tap A/B](../evidence/fc3_foliage_1440/tap-trace/cyclic-tap-comparison.gif) ·
[Motion Grid A/B](../evidence/fc3_foliage_1440/tap-trace/motion-grid-comparison.gif) ·
[HUD and weapon crops](../evidence/fc3_foliage_1440/tap-trace/hud-and-weapon.gif) ·
[Paired measurements](../evidence/fc3_foliage_1440/repeat-pairs/paired-metrics.json)

### Weapon history during an Amanaki weapon swap at 1440p

`-WeaponProbe -ResolveComparison <dir>` arms a 32-frame capture when `<dir>/start`
appears. It records raw and resolved pre-HUD color, bound depth, total accepted
and rejected weights, and which of the three history frames contributed to each
pixel. Bit 3 of the mask identifies the static phase-repeat path. The probe runs
with the resolve's texture bindings before the ring advances.

Captured 32 consecutive frames on the Amanaki noticeboard path at 2560×1440 and
14:00. Slot 1 triggered the weapon swap after six pairs. There was no player turn
or movement input. The animation itself changed the decoded camera facing by
up to 0.56° and camera position by less than 0.001 world units.

At the duplicate scope highlight, the bound depth represented the weapon at
0.259 world units. The older scope positions at 0.241 and 0.275 units passed
the 0.025-unit minimum depth tolerance. The background sample at 12.43 units
was rejected. The lowering arm also accepted older gun colors around 0.49 units
against its current depth of 0.506 units. A separate rising-arm tap mixed two
tattoo poses whose depths also passed. All three pixels used the depth-tested
motion path. Reconstructing their tap colors and weights from the captured
ring inputs reproduced the observed output within 0.47 RGB8 levels per channel.
The checked pixels carry foreground depth. The failure is admitting color from
another weapon pose at a similar depth under camera-only reprojection.

[Raw and resolved crops](../evidence/fc3_weapon_1440/weapon-comparison.png) ·
[Animation](../evidence/fc3_weapon_1440/weapon-animation.gif) ·
[Tap coordinates and values](../evidence/fc3_weapon_1440/tap-trace.json)

### Foreground depth mask at 1440p

Motion Grid defaults to a 1.5-world-unit foreground mask. **Protect weapon and
arms** in the TAA HUD and `tools/launch_game.ps1 -NoWeaponMask` can disable it.
Current masked pixels use their raw color. The mask
also excludes each older foreground tap from world accumulation. The static
four-phase path checks the same three historical depth samples before
averaging. The probe's mask uses bit 4 for the current-color bypass and bit 5
for historical foreground rejection.

The threshold was chosen from the Amanaki noticeboard trace, where the
nearest scene depth with the weapon lowered was about 1.8 units. The trial
repeated the same swap at 2560×1440 and locked 14:00 with the starting pose
within 0.06 world units and about 0.04° of the control. The duplicate red
scope reflection and tattoo smear disappeared. Across 32 consecutive
frames, all 13,714,969 masked pixel samples matched raw RGB exactly. The
trial rejected foreground history at 2,923,267 world pixel samples, and
2,268,592 of those still accepted valid world history. At the inspected
newly uncovered ground pixel, all three older arm layers were rejected and
the output matched the current ground. This mask also covers nearby scenery
inside the cutoff.

[Comparison](../evidence/fc3_weapon_1440/weapon-mask-comparison.png) ·
[Animated swap](../evidence/fc3_weapon_1440/weapon-mask-animation.gif) ·
[Measurements and tap values](../evidence/fc3_weapon_1440/weapon-mask-metrics.json)

The rectangular reflex sight's housing falls inside the default mask. The
captured aperture reads world depths of 10.76–38.88 units and all 5,208 sampled
glass-area pixels remained eligible for temporal history. Protecting the sight
overlay independently requires identifying its draw or producing a matching
viewmodel coverage mask. [Reflex color, depth, and mask](../evidence/fc3_render_defaults/rectangular-reflex-mask.png).

The **History weight** slider controls the legacy blend and its fallback.
The TAA HUD groups it with the legacy depth threshold. Motion Grid defaults
to at most four colors and uses four older samples to validate the stationary
phase cycle. Motion still uses the usual depth-checked four-sample window.
The eight-frame static-history experiment was removed after review: its taps
verified correctly against captured inputs, but no visible difference was
observed, so the code and its HUD option are gone.

### Motion Grid against the TAA references

The references describe a production design and a survey of alternatives.
FC3 follows their projection-jitter and reprojection model. Its verified
projection edits alter raster coverage. The default Motion Grid path makes
camera-only reprojection and checks previous depth at each bilinear tap.
The phase-repeat check has a precedent in same-location color validation in
the survey. Fixed-texel accumulation at validated static pixels retains the
measured roof coverage without recursively resampling resolved history.
[Karis, slides 12–15 and 24–29](https://de45xmedrsdbp.cloudfront.net/Resources/files/TemporalAA_small-59732822.pdf#page=13) ·
[Yang, Liu, and Salvi, §§3–4](https://behindthepixels.io/assets/files/TemporalAA.pdf#page=4).

FC3 resolves its display-ready world composite before the HUD. Decoding that
image into linear-light SDR for accumulation cannot reconstruct the original
HDR color or stabilize the native post effects that already ran. The hook also
depends on recognizing the current world-composite signature. Both pre-HUD
routes can miss when the composite changes, as reported with Gameplay DoF off.
Repair that boundary and surface its status before comparing filter choices.
[Karis, slides 16–19 and 39–40](https://de45xmedrsdbp.cloudfront.net/Resources/files/TemporalAA_small-59732822.pdf#page=17).

The main history-validation gap is depth-consistent color that has changed.
Once the phase-repeat check fails, Motion Grid's moving path has no separate
color confidence test. The weapon repro capture and the transparent reflex
opening show two different ways that a plausible depth sample can coexist with
stale color. Keep the depth check and foreground protection. Test a restrained
color confidence or clipping check after depth acceptance on the moving path.
Use the static cable/roof and moving foliage as controls since a broad clamp
can discard legitimate thin features. An independently identified sight layer
can get lower history or a separate composition if the draw order permits it.
[Karis, slides 28–37 and 41–44](https://de45xmedrsdbp.cloudfront.net/Resources/files/TemporalAA_small-59732822.pdf#page=29) ·
[Survey, §§4.1–4.2 and 6.1–6.3](https://behindthepixels.io/assets/files/TemporalAA.pdf#page=6).

Keep Cyclic Raw as a diagnostic reference. Its phase-dependent resampling and
post-HUD accumulation have measured visual regressions. The legacy EMA is a
separate comparison and fallback path. Switching to Halton currently leaves
the normal Motion Grid branch, so a jitter-pattern comparison needs to hold
the resolve algorithm constant first. Defer global sharpening, wider history
filters, and pre-tone-map work until captures identify a specific need.

### Pre-HUD boundary with Gameplay DoF on and off

The pre-HUD boundary now recognizes both depth-free world composites: the
DoF variant and the previously unrecognized no-DoF variant, both verified
against the first HUD draw. A forced Gameplay DoF override
(`gameplay-dof on|off|preset`, mirrored by the Post FX HUD tab) selects which
composite the engine emits.

Verified at 2560×1440 in the loaded campaign with the HUD DoF probe
(`-HudDofProbe -ResolveComparison`, on/off subfolders). `capture_modes.py`
drove twelve pairs per mode with a forced primary miss armed after four pairs
in each run. All 24 captures recorded `branch=motion-grid`,
`placement=pre-ui`, 2560×1440, and consecutive presents (43682–43693 across
both modes). The forced miss landed in pair 04 of each run with
`hud_fallback=true`, and the proxy logged exactly two forced primary misses.
The presented HUD marker showed zero drift from the first frame across all
twelve frames in both modes, and the on/off presented minimap differed by
0.003 mean RGB8: the resolve runs before the HUD in both DoF settings, the
fallback path resolves too, and the HUD stays sharp.

[Comparison](../evidence/fc3_dof_boundary_1440/verify/comparison.png) ·
[Measurements](../evidence/fc3_dof_boundary_1440/verify/metrics.json)

### Resolve-off jitter

The HUD's **Enable resolve** checkbox previously bypassed the resolve while
the Unmap hook continued to apply geometry jitter. Jitter now requires the
resolve to be enabled and running. The explicit raw static capture retains
its jitter override. At 1280×720 in the Amanaki safehouse, twelve raw snapshots
with the resolve enabled showed variation of at least five RGB8 levels in
1,453 pixels of the wall and window crop. Twelve snapshots after disabling
the resolve showed zero camera patches and zero pixels above that threshold.

[HUD off state](../evidence/fc3_daylight_720/resolve-off-jitter/hud-off.png) ·
[Raw variation before and after](../evidence/fc3_daylight_720/resolve-off-jitter/toggle-comparison.png)

### Individual Post FX controls

**F10 → Post FX** overrides motion blur, gameplay depth of field, cinematic
depth of field, and FXAA live. Motion blur starts **Off**. **Game preset** restores the native render
gate. **On** and **Off** override the quality check, while the engine still
decides which passes are applicable in the current scene. The FXAA-off
checkbox under **TAA** controls the same override. Settings are session-local.

The motion-blur gates read `+0x37c` in the active post quality settings. The
DoF gate at `0x1558cfb` selects separate `+0x370` and `+0x374` fields according
to the cinematic flag. The proxy checks each original instruction sequence
before changing the one-byte branch condition. The corresponding preset
fields are documented by [PCGamingWiki](https://www.pcgamingwiki.com/wiki/Far_Cry_3#Disabling_post-processing_effects_separately).

Verified at 2560×1440 in the loaded campaign. The HUD changed all three
motion-blur sites together and the two DoF gates independently. A separate
readback confirmed the FXAA On, Off, and preset condition bytes. Returning
the controls to their startup values restored the original instruction
conditions. [HUD screenshot](../evidence/fc3_postfx_hud/live-controls.png).

A default launch verified all three native motion blur branches in their Off
state in gameplay and confirmed the mask checkbox toggles live. [TAA controls](../evidence/fc3_render_defaults/taa-controls.png) ·
[Post FX controls](../evidence/fc3_render_defaults/post-fx-controls.png).

### Depth Debug contrast in the Amanaki safehouse

With `-MotionGrid` at 1280×720, raw and linearized depth both returned the
safehouse geometry. Raw device depth clustered near white. The linear view
mapped 200 world units to white and made the close room geometry nearly black.
The linearized view now defaults to 24 and exposes **White at (world units)**
under **F10 → Output → Depth debug**, with a range of 5–200. The raw view still
shows the literal hardware depth. The range applies only to the diagnostic
grayscale display.

In the clean `-MotionGrid` build, the 5th–95th percentile grayscale interval
in the safehouse rose from 3–8 at 200 world units to 24–69 at the 24-unit
default. Raw remained near white (244–251). Selecting each mode in the HUD
and moving the range slider to about 10 units also updated the presented view.

[Original raw depth](../evidence/fc3_depth_debug_720/baseline-raw/raw.png) ·
[Original linearized depth](../evidence/fc3_depth_debug_720/baseline-raw/linearized.png) ·
[Range comparison](../evidence/fc3_depth_debug_720/range-fix/comparison.png) ·
[HUD range control](../evidence/fc3_depth_debug_720/range-fix/hud-adjusted.png)

## 2026-12-15 fullscreen startup crash

The failing launch reached the swap-chain hook with a 2560×1440 fullscreen
request. Both DXGI creation calls returned `0x087A0001` (`DXGI_STATUS_OCCLUDED`).
DXGI can return this status with a usable windowed swap chain. The proxy only
forwarded the swap-chain pointer for `S_OK`, so the caller could receive success
and dereference an unset output pointer. Windows reported the access violation
at `FC3_d3d11.dll+0x014F033B`.

The hook now forwards a valid swap chain on any successful result. If the
fallback reports success without a chain, the proxy returns a failure code.
The final clean build opened the menu and loaded the existing save. That
verification launch received `S_OK` from legacy swap-chain creation.

[Startup capture](../evidence/fxaa_switch_verified/menu/f00.png) and
[DXGI swap-chain creation documentation](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgifactory-createswapchain).

## 2026-12-15 depth diagnostic setup

Clean i686 diagnostic build deployed to `smoketest_bin` and the game bin with
matching `d3d11.pdb` symbols. DLL MD5 is `1FE811C27110FBA7CADE79CA32646AAF`.
With diagnostics and crash tracing enabled, the first live run produced no
fresh log entries. A second launch with `RUST_LOG=info` produced fresh startup
lines, and a manual reload reproduced missing depth.

The last logged full-size copy was candidate **1:22** at frame **6734**.
The marker still had a fresh full-size capture at frame **6960**, then the
selector dropped its only record at frame **6975** with nothing eligible and
fresh. By frame **7080** the marker was binding the old capture with
`full_fresh=false`. The screenshot at resolve **10131** shows white output and
the HUD reporting `depth none`.

An evicted view was repaired before publication dropped. The bind census
reported zero unknown DSVs and one dedup miss matched by one repair. The
death ring mostly showed registered **512x512** candidate **1:24**. Why the
full-size capture stopped refreshing remains open. The crash trace reached
its line cap before the loss.

[Reload screenshot](../evidence/depth_hunt/reload_missing_depth_20261215.png)
and [proxy log excerpt](../evidence/depth_hunt/reload_missing_depth_20261215.log).

Use the same existing save and route in both runs. Close the game between launches.

```powershell
# Baseline: reproduce the white marker or publication loss with validation off.
pwsh -NoProfile -File tools/launch_game.ps1 -Showdepth 1 -Diag 1 -Crashlog 1
# Comparison: collect per-capture content and copy verdicts.
pwsh -NoProfile -File tools/launch_game.ps1 -Showdepth 1 -Diag 1 -Crashlog 1 -Validate 1
```

If the marker goes white, save a screenshot under `evidence/depth_hunt/` and
record the run and frame. In `logs/proxy.log`, compare capture source IDs,
`full_fresh`, `[ddiag]` and `[dsvviews]` around the transition. The validation
run also emits `[vslot]` fingerprints and copy results. For the eviction case,
look for an in-use view eviction followed by a repair and continued publication,
or a `publish none` transition. `logs/crash.log` records the crash trace.

### F11 depth loss and registry freeze fixed

During in-world quickload with linearised depth and HUD interaction, DSV
`0x438f4880` still mapped to 512x512 candidate `1:39` in the cache, while
`GetResource` returned 2560x1440 candidate `1:44` for the same address.
The cache retained the texture but let the view object die, so D3D11 reused
the view address. Full-size binds and captures stopped at frame 6689 while
pixel-shader depth reads continued. Publication expired at frame 6929.

DSV cache entries now retain the view and texture together and release both
outside the view-map mutex. Duplicate insertions release their incoming COM
references. Candidate eviction also removes the entry under lock and then
calls `Release` after unlocking, since the texture's Release hook re-enters
the candidate registry. The pre-fix freeze stopped rendering at frame 10602
while the HUD thread still logged F9 and F10.

Clean i686 diagnostic DLL MD5 `673C898B26A7EEEAFB76D235F1546E17`. All 71 unit
tests passed. The live run completed the 64-entry texture registry evictions
and published fresh 2560x1440 captures after further quickloads.

[Address reuse trace](../evidence/depth_hunt/quickload_dsv_address_reuse.log),
[freeze trace](../evidence/depth_hunt/quickload_registry_freeze.log),
[fixed-run trace](../evidence/depth_hunt/quickload_fixes_verified.log), and
[post-reload linearised depth](../evidence/depth_hunt/quickload_fixes_verified.png).

> **2026-12-15 run 10 crash — proxy camera jitter read crossed a page boundary.**
>
> WER PID 25448 and the matching diagnostic `taaproxy.pdb` resolve
> `d3d11.dll+0x368a0` to `camera::patch_jitter` (camera.rs:1289),
> called by `thunk_unmap` (thunks.rs:511). The 156-float scan faulted at
> byte `0x200` of a mapping at `0x7dcf9e00`, reading `0x7dcfa000`.
> The call used a cached width of 2304 bytes. Depth capture and validation
> were still running at frame 20491. This is distinct from the earlier
> stock-game staging allocation failure at `FC3_d3d11.dll+0x18a14ae`.
>
> A controlled Windows memory test reproduced the guard failure with
> the same pointer offset and length. `VirtualQuery` returns a page-aligned
> `BaseAddress`, but `region_readable` advances from the unaligned input
> plus `RegionSize`. This skips checking the page boundary in this layout.
> Both the guard and its diagnostic helper now advance from
> `BaseAddress + RegionSize`. The 32-bit regression test spans a committed
> page and a reserved page with the crash's offset and width. It failed
> before the fix and passed afterward with all 71 proxy unit tests and a
> clean i686 release build. The crash minidump lacks the full page map, so
> the exact mapping lifetime and width provenance remain unverified.


> **2026-12-15 runs 9–10 (post-LAA) — depth alive end-to-end; the white SHOWDEPTH frame was a stale/uniform capture source, not dead depth (uncommitted).**
>
> Run 9 (validation off): pure-white marker frame, captures trickling from rotating
> engine-released sources, `full_fresh=false`, census clean (no evicts/dedup misses —
> the registration repair held). Run 10 (`-Validate 1`): captures every frame from a
> stable source, live contract-S verdict = **written depth field** (`distinct:16384`
> cap, ~66% off-mode; contract C `0/57600`), `origin=capture_full`, `full_fresh=true`,
> marker shows real content. The stage-6 "uniform field" caveat is stale for this
> build. Open: why capture sources rotate in some runs and stay stable in others
> (all candidates report `first=0 last=0` — binds never recorded through the hook's
> view path). Details: `STAGE7_REPORT.md` §7 runs 9–10.
>
> **2026-12-15 Large Address Aware control — responsive through four minutes in-world.**
>
> A stock proxy-free trace repeated the index-buffer crash after reaching
> 1,981 MiB of virtual address space. A temporary Large Address Aware copy
> stayed responsive for 241 in-world seconds with a 1,522 MiB sampled peak.
> The run ended deliberately. This was a proxy-free control, so the live
> TAA churn validation is still open. See the
> [address-space control](depth_architecture_review/STAGE7_REPORT.md#address-space-follow-up-and-large-address-aware-control).


> **2026-12-15 live trace — staging allocation failure causes the index-buffer crash.**
>
> The game requested staging for the exact wrapper that later faulted.
> The primary allocation succeeded, but the staging call returned
> `E_OUTOFMEMORY` and left the pointer null. The readback then dereferenced
> that field. The trace ran without the TAA proxy. See the
> [matching allocation and fault](depth_architecture_review/STAGE7_REPORT.md#live-trace-matched-the-failed-allocation-to-the-fault).


> **2026-12-15 RTSS-off control — the same access violation reproduced without the TAA proxy.**
>
> Windows event 1000 recorded `0xc0000005` at `FC3_d3d11.dll+0x18a14ae`
> about 52 seconds after launch with the proxy DLL moved aside and RTSS
> closed. The process exited before the in-world monitoring window, so
> this run did not settle RTSS's role in the earlier freeze. See the
> [RTSS-off rerun](depth_architecture_review/STAGE7_REPORT.md#rtss-off-proxy-free-rerun).


> **2026-12-14 proxy-free control — the game froze without the TAA proxy.**
>
> The game was in-world and Windows marked it Not Responding. The loader and
> debugger both showed the system D3D11 DLL with no game-directory proxy.
> RTSS was still loaded. No new access-violation dump was produced, so the
> index-buffer crash remains unattributed. See the
> [control and stacks](depth_architecture_review/STAGE7_REPORT.md#proxy-free-control-and-attribution).


> **2026-12-14 Ghidra follow-up — the repeat crash is an index-buffer readback with a missing staging buffer.**
>
> At `FC3_d3d11.dll+0x18a14ae`, the readback helper dereferences the null
> `ID3D11Buffer*` stored at wrapper offset `+0x20`. All three matching WER dumps
> describe an immutable index buffer and took the branch that skips `CopyResource`.
> The buffer setup code clears the field on staging creation failure and only attempts
> creation when setup flag `0x8` is set. The dumps cannot distinguish skipped creation,
> failed creation, or a later change to the field. The reported glider-exit correlation
> remains unverified. See [Ghidra follow-up](depth_architecture_review/STAGE7_REPORT.md#ghidra-follow-up).


> **2026-12-14 update — run 8 + WER dump forensics.**
>
> The same game offset faulted with depth fully alive (`origin=published`,
> `stamp_age=0`, `unknown=0`, `repairs_total=2` up to 1 s before the crash).
> The instruction and stack match dumps .14964/.20464/.11872 (runs 5, 6, 8),
> with no proxy frames at the fault. The dump inventory includes the earlier
> NVIDIA-driver crash (.21460) and two system-D3D11 crashes from an older proxy.
> The fixed dump writer was deployed after run 8 (md5
> `266acf51089f48cbe598b19c27764cd3`, Rust suite green).
>

> **2026-12-14 update — runs 5–7: registration gap confirmed and repaired; crashes shown orthogonal to depth (uncommitted).**
>
> Run 5 confirmed the chain end to end: `[dsvviews] evict` fired during churn (51 in
> 30 s, including an in-use view evicted at the 64 cap), and the 30 s report showed
> `unknown=9623 == dedup_view_miss=9623` — every unknown bind was a registered texture
> behind a blind view; death followed (`publish none`), crash 1 s later in
> `FC3_d3d11.dll 0x18a14ae`. The dedup arm now **repairs** (re-records the view with an
> owned reference when its texture is a candidate), deployed md5
> `F95A891DA8E7F58DEB776CC9B62A66AD`. Run 7 proved it live (1 miss → 1 repair → depth
> held through churn). Runs 6–7 crashed with depth alive (`FC3_d3d11.dll 0x18a14ae`
> again; then `MSVCR100.dll 0x0`) — four crash events across three modules with
> varying depth state make them game-side, orthogonal to the depth work. Crash
> inventory and run write-ups: `STAGE7_REPORT.md` §7 (runs 4–7). Open for the depth
> feature: a run that survives long enough to churn *in-use* views without the game
> dying first.
>
> **2026-12-14 update — run-4 diagnosis: the registration gap is view-map eviction without repair; run-5 diagnostics added (uncommitted).**
>
> Run 4 (22:45–22:52 local) died at `publish none`/`no-depth` with four actively bound
> DSVs absent from the view map (`0x4288a800`, `0x66a87480`, `0x66a877c0`,
> `0x66ac6c00`, ring `tex=0x0`), then froze (camera publish + decode counters frozen
> 4+ min while the render loop spun and GPU idled). Diagnosis from logs + code:
> `DSV_VIEWS` (cap 64, FIFO) is the **only** DSV→texture resolver the capture path has
> (`thunks.rs` `dsv_texture` → `depthsys.rs` `dsv_view_texture`, no `GetResource`
> fallback); eviction is silent; the `note_bound_dsv` dedup arm (texture already a
> candidate) releases and returns **without re-recording the view**, so an evicted or
> off-hook-created DSV is permanently uncapturable → captures stop → freshness expires
> → death. Log proof: zero `src=bind` lines and zero discovery-failure lines in runs
> 3–4 (dedup is the only silent path left), first-patch install line for `0x4288a800`
> (created through the hook, then lost the view). `cand=1:17` producing no captures is
> **by design** (512x512; the single capture mechanism is backbuffer-shape gated,
> `taa.rs` `snapshot_tex`). Freeze causality undemonstrated (correlation only); proxy
> audit found no blocking path for the game thread.
> Added (diagnostics only, uncommitted, deployed md5 `273E49FCAB7B2DB52E93E023C7DA21D4`,
> Rust tier SUITE PASSED): `[dsvviews] evict` log + totals in `insert_view`;
> `dedup view-miss` counter + capped log in the `note_bound_dsv` dedup arm; capped
> zero-desc log; `[present] non-zero hr` capped log in `thunk_present`; the 30 s census
> report now carries `evicts`/`dedup_view_miss` fields. Next: one run to separate
> eviction from off-hook creation; the re-record-on-dedup repair becomes justified only
> after that confirmation. Full write-up: `STAGE7_REPORT.md` §7 run-4.
>
> **2026-12-14 update — mid-run depth death (paragliding/terrain streaming); `[ddiag]` unknown-DSV census added (uncommitted).**
>
> A long in-game run on the stage-7 build lost depth mid-flight while paragliding as
> terrain streamed into view (not a level transition). The engine created 5 new depth
> textures via the hook (`cand=1:8713`–`8717`, ts 1797295916625) and no registry-known
> DSV was ever bound again; OM calls continued at full rate; the last capture aged past
> `CAP_FRESH_FRAMES` → `[dgate] publish none` → `normal mode -> no-depth`. The log
> cannot distinguish a discovery/mapping hole (unknown non-null DSVs) from a null-DSV
> scene: both per-bind censuses are `cfg::diag`-gated (off in that run) and the
> discovery-failure logs are once/bounded, spent before the death.
> Added: the `[ddiag]` unknown-DSV census in `taaproxy/src/depthsys.rs`
> (`note_unknown_dsv`/`note_null_dsv`, called from both OM thunks after
> `note_bound_dsv`): first 8 distinct unknown addresses logged with site+frame,
> 30 s aggregate report (unknown/null/distinct/last), observation-only and bounded.
> Rust tier SUITE PASSED (82 tests); build md5 `EF1C7F7CA72D4EF476A151994917B18F`
> deployed. Next: live paragliding repro; if inconclusive, A/B against a stashed
> stage-6 baseline. Full write-up: `docs/depth_architecture_review/STAGE7_REPORT.md` §7.
>
> **Census run outcome (22:10–22:20 local):** the depth death did **not** reproduce;
> the run instead ended in a sudden crash. The census captured a healthy baseline
> first: capture alive every frame (`cand=1:15872`), steady ~1,800 unknown + ~170,000
> null binds/30 s, exactly one persistent unknown DSV (`0x23d61980`, site=omset_rt,
> ~60 binds/s, never registered — likely a resolve/post DSV). Crash facts: Windows
> Application Error 1000 at 22:20:57 — faulting module `bin\d3d11.dll` (the proxy; PE
> timestamp matches the deployed build), `c0000005` at offset `0x48ba0`; proxy log
> clean to the last moment (no WARN/ERROR, no panic-hook line, no churn signature —
> last depth regen 155 s prior); no WER dump and no `crash.log` (gate not armed).
> This matches **neither** documented 2026-12-12 crash mode (the readback-AV path was
> deleted in stage 2; the device-removed mode faulted in game code). Symbolizing
> `0x48ba0` needs a PDB for this exact binary — next crash-prone run should use
> `build.ps1 -DeployGame -Diagnostic` + `FC3_TAA_CRASHLOG=1` to get a symbolized
> stack and the crash trace.

> **2026-12-14 update — depth rewrite stage 7 implemented: legacy path retired, `depthsys` is the sole depth authority (uncommitted).**
>
> Stage 7 of `docs/depth_architecture_review/REDESIGN_SPEC.md` §7 is implemented in the
> working tree (`taaproxy/src/{taa,reshade_depth,cfg,depthsys}.rs`,
> `tools/launch_game.ps1`): `publish_depth_source`, the `DEPTH_*` publication statics,
> the tracker hold logic, `fresh_capture_srv`, the tracker selection authority
> (`reshade_depth::run`, `better_than`, the `SELECTED` milestone) and the
> `FC3_TAA_DEPTHSEL` switch (bit 12, env seed, launcher `-Depthsel`) are deleted.
> `reshade_depth.rs` keeps only its observation entry points and the typeless-rewrite
> helpers. Rust tier: `run_tests.ps1 -Part rust` SUITE PASSED (80 tests). Build:
> `build.ps1 -DeployGame` md5 chain OK (final `DC77ED5C14BBFDD8A1E29EBE68F43A5B`).
> Live: in-game run with SHOWDEPTH=4 linearised-depth evidence
> (`evidence/stage7/showdepth_linearised.png`) and retained diagnostics
> (`evidence/stage7/proxy_excerpt.log`); deleted vocabulary absent from logs.
> **Live-tier caveat:** `run_tests.ps1 -Part live` areas `cfg`/`depthgate`/`showdepth`
> fail identically on a stashed stage-6 baseline build — pre-existing, not a stage-7
> regression (`depthgate` asserts stage-2-era vocabulary; `cfg` races the Ubisoft
> launcher's ~68 s process restart; showdepth modes 2/5 baselines predate the rewrite).
> Full diagnosis in `docs/depth_architecture_review/STAGE7_REPORT.md` §4.

> **2026-12-14 update — depth rewrite stage 2 implemented, acceptance blocked (uncommitted).**
>
> Stage 2 of `docs/depth_architecture_review/REDESIGN_SPEC.md` §7 (remove synchronous
> production readbacks: `depth_verdict`, `readback_stats`, `STAGING_TEX` depth consumers,
> `PROBE_ATTEMPT`/`MDPROBE_*`) is implemented in the working tree (`taaproxy/src/taa.rs`,
> `lib.rs`), builds clean, tests/clippy green, deployed md5
> `382E3924B6CE5420CC64770898075D17`. Frame-time A/B passed (median 8.57 ms, no ~200 ms
> spike signature). The capture-cadence acceptance is **unreachable in stage-2 scope**:
> every reference build has zero `[depthcand]` lines, so DEPTH_ALL was never populated and
> the F5/marker capture never fired — all reference captures came from the verdict-gated
> path stage 2 deletes. SHOWDEPTH now renders flat and normal mode resolves no-depth.
> Stop rule fired; full diagnosis in `docs/depth_architecture_review/STAGE2_REPORT.md` and
> `evidence/stage2_reference/`. **Closed (user decision 2026-12-14): committed as an isolated
> checkpoint on `14a2c10` with the deviation documented — SHOWDEPTH acceptance is explicitly
> not claimed.** Registry integration (`DEPTH_ALL` population) is left for stage 3.

> **2026-12-13 update — Halton jitter pattern implemented on `feature/halton-jitter` (branch off `perf-static`).**
>
> **What was built.** `jitter_px()` keeps the 2x2 rook grid as the default; a new
> `halton_px()` maps the Halton(2,3) van der Corput sequence to [-0.5, 0.5) px and
> `jitter_px_sel()` dispatches between them per a new shared-section word
> `JPAT` (`OFF_JPAT`=32, `JPAT_ROOK`=0 / `JPAT_HALTON`=1, `taaproxy/src/cfg.rs`).
> Startup seed: `FC3_TAA_JPAT=rook|halton|0|1`. Runtime switch: the HUD's TAA tab
> carries a "Jitter pattern" combo (next to the Jitter checkbox) and the status
> strip shows `jpat <name>` on every tab. The `[summary]` line gained `jpat={}`.
> `tools/input/cfg_set.py` learned `jpat <rook|halton>` and prints JPAT in `show`.
> The shader needed no change — jitter reaches it as the `gJitterCur` uniform.
> Tests: 4 new unit tests (radical-inverse values, determinism + bounds over
> 1024 frames, pair distinctness over 4096 frames, rook unchanged) plus a
> `parse_jpat` test; all 51 tests pass on the i686 target. Cyclic mode's box
> average covers one 4-frame rook cycle; with halton it averages a partial
> cycle (noted in the HUD tip).
>
> **Validated.** Clean `tools/build.ps1 -DeployGame` builds, deployed
> `md5=A8D7430969E8C070A8A8F918DA489F11` (differs from previous, single
> `d3d11.dll`, no stale `dxgi.dll`). In-game HUD evidence from the final build:
> `evidence/halton/hud_rook.png` and `evidence/halton/hud_halton.png` — the
> combo and the status strip track the pattern, flipped at runtime via
> `cfg_set.py jpat halton`; the run log shows `jpat=rook` in the `[summary]`
> line and `resolve=FULL`.
>
> **A/B captured (2026-12-13, after the operator cleared the Ubisoft gate).**
> `evidence/halton/scene_rook.png` and `evidence/halton/scene_halton.png`:
> same in-world room (loaded save, static camera), 2560x1440, rook shot then
> `cfg_set.py jpat halton` then the halton shot. The resolve kept running
> through the mid-run switch (`resolve #6000 … depth=true`), and the run's
> `[summary]` line reads `resolve=FULL … jpat=rook` at startup. A still-frame
> A/B shows no gross difference — the patterns differ in temporal sampling,
> not in a single static frame. The earlier launch failure (game exits code 0
> after a `taskkill /F`, the 2026-12-08 launcher/Ubisoft gate) cleared once the
> operator re-authenticated; killing `UbisoftGameLauncher`/`UplayWebCore` and
> the Steam `rungameid` route did not clear it on their own.

> **2026-12-12 update — DEPTH DEBUG REGRESSION FIXED on `depth-select`: master's written-content capture/gate restored.**
>
> **What was restored.** `taaproxy/src/taa.rs`, `thunks.rs`, `hooks.rs` and `lib.rs` were taken
> verbatim from master (`git checkout master -- …`), so the machinery the marker depends on is
> byte-identical to the version that worked: the pre-clear capture slots (`CAPTURE_TEX/SRV/W/H/SRC`,
> `CaptureSlot`/`CAPTURES`, `ensure_capture`, `capture_depth`), the content gate
> (`depth_verdict` + `DEPTH_VERDICT`/`PROBE_ATTEMPT`/`DEPTH_PROBE_SPACING`), the three observation
> moments (`snapshot_dsv` at unbind, `bind_snapshot` at bind, `omic_probe` through the chained
> `OMSetRenderTargets` observer), `present_depth_probe`, `note_clear_dsv`, `psr_snapshot`, the
> marker override in `bind_resolve_srvs`, and the `e6423b5` crash guards (`region_readable`,
> `describe_unreadable`, probe spacing/caps). No refactoring and no new heuristics.
>
> **What stayed removed (branch intent).** `probe_depth` and its now-dead constants, and every
> `cfg::reshade_depth()` gate — the three in `thunks.rs` are unconditional exactly as `7317be3`
> had them, `on_present` calls `reshade_depth::run` unconditionally, and the summary line hardcodes
> `depth_src=reshade`. The `-reshade-depth`/`FC3_TAA_RESHADE_DEPTH` switch, launcher plumbing and
> HUD env line remain gone.
>
> **One deliberate deviation from the removal list.** `DEPTH_ALL`/`note_depth_texture` were kept.
> `is_depth_candidate()` reads that registry and gates master's marker-mode full-res capture and
> the `[mdprobe]` path; removing it would have silently disabled the machinery being restored.
> Only the probing built on top of the registry is gone.
>
> **Validation** (clean build via `tools/build.ps1 -DeployGame`, deployed
> `md5=A581085F109C6FEF560047E4A1FC4FCC`, confirmed to differ from the previous
> `652F3D409577A24B41B2293DB6B86101`; single `d3d11.dll`, no stale `dxgi.dll`; operator-driven
> navigation, `fc3_ctl.py status` = `in-game (agree)`):
> 1. **Marker source is the written half-res field.** `[mdbind] … origin=capture cap=0x4650444c
>    (1280x720) … full_fresh=false` on all 17 logged binds; `[dgate] 46ac00e4 1280x720 fmt=44
>    WRITES DEPTH (dominant 32346/184320, distinct 16384)`; `[capstats] … distinct=16384
>    dominant=32358/184320` — the capture's readback matches the source's.
> 2. **The cleared full-res buffer is rejected by the gate.** `[dgate] 46ac2224 2560x1440 fmt=44
>    uniform (dominant 721951/737280, distinct 2)` and `[mdsnap] … 2560x1440 good=Some(false)
>    take=false`; the 512x512 square is rejected too (`good=Some(false)`, rank below screen-shaped).
> 3. **Visual match with master.** `evidence/depth_regression/fix3_inworld.png` vs
>    `master_inworld.png`: mean 240.0/std 23.1 vs mean 239.9/std 23.2, mean abs pixel diff 0.15.
>    The broken `head_inworld.png` measured mean 255.0/std 1.4 — flat, as diagnosed.
> 4. **No stale capture.** The capture is refreshed continuously (`[mdsnap] … 1280x720
>    good=Some(true) take=true` at both `om` and `omi` moments) and the marker bind logs its
>    origin (`origin=capture`) rather than inferring it; `full_fresh=false` correctly reports that
>    no back-buffer-sized slot is fresh, because that slot is never written in-world.
> 5. **Resolve path active — and what it does not prove.** `taa: resolve #… 2560x1440 fmt=87
>    depth=true` and `reshade-depth: … SELECTED depth …` lines are present, so the resolve runs
>    with a depth input. That proves only the resolve path is active. **The reprojection source is
>    the tracker's pick, `0x46ac2224` 2560x1440 (`origfmt=44`, `draws=0`, `binds=9..14`), and its
>    contents are uniform (distinct 2 per the gate readback) — not valid scene depth.** TAA
>    reprojection therefore still samples a cleared buffer; fixing that is a separate change and is
>    not claimed here.
>
> **Two authoritative sources, one per consumer.** The SHOWDEPTH marker reads the restored
> written-content gate (readback evidence); TAA reprojection reads the tracker's binds heuristic.
> The tracker may keep selecting the cleared 2560x1440 — that is accepted, and check 5 above is
> the record of it.
>
> **Rollback point:** checkpoint commit `5a991f81198c73609a9d04e4b4bae5ed5f35c1bc` (code changes
> plus all depth-regression evidence; `evidence/` is gitignored and was force-added).
> `git reset --hard` to it does **not** remove untracked or ignored files created afterwards —
> remove those by name, never with a blanket `git clean`.
>
> Evidence: `evidence/depth_regression/fix3_inworld.png`, `fix3_run.log` (filtered slice of
> `logs/proxy.log`: summary/mdbind/mdsnap/dgate/capstats/mdverdict/mdctx/SELECTED/resolve lines).

> **2026-12-12 update — DEPTH DEBUG (SHOWDEPTH marker) REGRESSION ON `depth-select`: ROOT-CAUSED** (fixed by the entry above).
>
> **Symptom:** with `FC3_TAA_SHOWDEPTH=1` in-world, master (run with `-reshade-depth` /
> `FC3_TAA_RESHADE_DEPTH=1`) shows the grayscale depth marker with scene structure — the
> half-res (1280x720) written depth field, per the operator's observation of the live run —
> while `depth-select` shows a uniform cleared-depth frame (flat white) at the same setting.
>
> **Root cause:** `7317be3` ("Remove classic depth enumerator; ReShade port is the sole depth
> path" — the sole commit between master `e62e406` and `depth-select`) deleted the
> marker-mode capture override in `bind_resolve_srvs` (master `taaproxy/src/taa.rs`, the
> `@@ -3649,71 +2119,7` hunk of the master..depth-select diff) together with the capture
> machinery that fed it (`CAPTURE_SRV`/`CAPTURES`/`CAP_WRITTEN_FRAME`, `snapshot_dsv`,
> `bind_snapshot`, the pre-clear capture slots). On `depth-select` the marker therefore binds
> only `DEPTH_SRV` — the SRV the ReShade tracker publishes over the typeless backup
> depth-stencil (`taaproxy/src/taa.rs:2121` on `depth-select`, set by `publish_depth_source`,
> `taaproxy/src/taa.rs:678`) — and that source reads as uniform cleared depth in-world. The
> master marker never relied on it: the removed block preferred the live capture ("the written
> scene depth is a half-res field") and fell back to `DEPTH_SRV` only when no capture existed.
>
> **Evidence:** both versions clean-built via `tools/build.ps1` and md5-verified on deploy:
> master deployed `A70D7B757FCD4516AD261A7578E2B849` (built `8C84BA1099C8A5A466E7E6758295ADBA`),
> `depth-select` deployed `FC0301757A2C6633F9FB914D6C67200C` (first deploy
> `3160B7F09591B3BFA053437A1D6E4786`); every deploy confirmed to differ from the previous
> binary, single `d3d11.dll`, no stale `dxgi.dll`. In-game runs with operator-driven
> navigation (`fc3_ctl.py status` reported `in-game (agree)` on both):
> `evidence/depth_regression/master_inworld.png` (working grayscale depth) vs
> `evidence/depth_regression/head_inworld.png` (flat cleared depth). Logs
> `evidence/depth_regression/master_run.log` and `evidence/depth_regression/head_run2.log`:
> both show healthy acquisition (`reshade-depth: frame=… selected … 2560x1440 origfmt=44`,
> `taa: resolve #… depth=true`), so depth *acquisition* is not the regression — only the
> source the marker binds differs. Menu-level captures (`master_mainmenu.png`,
> `head_mainmenu.png`) are flat on both branches and are not a discriminator.
>
> **Scope:** diagnosis only, no code changed. The cleared read of the tracker-published SRV
> in-world is consistent with the removed master comment ("the probe latches an attachment
> the engine leaves cleared in-world"); restoring a written-depth source for the marker on
> `depth-select` (tracker backup copy or a new capture path) is the fix direction and is
> deliberately out of scope here.

> **2026-12-12 update — classic depth-probe path removed; capture/gate machinery restored (see the entry above).** The in-tree depth
> enumerator (`probe_depth`) is gone from `taaproxy/src/taa.rs`. The ReShade port
> (`taaproxy/src/reshade_depth.rs`) is the sole depth *acquisition* path, run unconditionally
> at every present; the `-reshade-depth` / `FC3_TAA_RESHADE_DEPTH` switch and
> `launch_game.ps1 -ReshadeDepth` no longer exist. The pre-clear capture slots, the content
> gate and the readback probes were removed with it and have since been restored verbatim from
> master, because the SHOWDEPTH marker reads them. Probe references below are the
> historical record of the removed enumerator — the crash classes it described (probe storms,
> readback OOM under address-space pressure) cannot occur through it anymore.

> **2026-12-12 update (later) — CRASH DUMP SET RE-VERIFIED; per-dump diagnoses written.**
>
> All three Dec-12 WER dumps were re-analyzed with cdb (x86) and each now has a written
> diagnosis in `logs/dump_analysis/d<pid>_diagnosis.md`:
>
> - **8456** (02:57, `c0000409` subcode 7 fast-fail): **confirmed** — Rust OOM abort in the
>   proxy's depth-probe path under 32-bit address-space pressure. Faulting module verified
>   as the deployed bin `d3d11.dll` (timestamp 02:55:28, GUID `AD2C514E-...`); entered from
>   the same engine call site (`FC3_d3d11!RunGame+0xe6c61`) as 17792. Fixed in `e6423b5`
>   (`PROBE_HIST_CAP`, guards, probe spacing).
> - **17792** (03:07, `c0000005`): **confirmed** — AV scanning an uncommitted staging region
>   (`movzx ecx,[ebx]`, `ebx=0x44fd0000` page-aligned) in the proxy readback path. Faulting
>   module verified as bin `d3d11.dll` (timestamp 03:02:15, GUID `933E1750-...`); system
>   d3d11 (6fd20000) not involved. Fixed in `e6423b5` (note: the fixes below that were
>   described as "uncommitted in working tree" are now committed — `e6423b5`).
> - **10380** (04:51, `c0000005`): **excluded — device-removed crash mode.** Stack is
>   entirely inside `FC3_d3d11.dll` (null COM deref, `ebx=0`), downstream of
>   `DXGI_ERROR_DEVICE_REMOVED` per the run-2 record. Root cause of the device removal
>   itself remains open (see Next steps below).
>
> Blockers recorded in the diagnosis files: PDBs for the 02:55:28 and 03:02:15 builds are
> gone (target overwritten by later rebuilds; no on-disk PDB matches either GUID), and the
> 04:45–04:51 traces are lost — `crash.log` hit its 4M-line cap at 04:47:18 and the
> device-removed HRESULT lines in `proxy.log` have rotated away. Function-level naming for
> the two proxy crashes therefore rests on the original PDB-backed analysis; the
> re-verification confirms module identity, exception types, faulting instructions, and
> call chains.

> **2026-12-12 update (post-refactor) — CAMERA DECODE REGRESSION: ROOT-CAUSED AND FIXED. The refactor commit is NOT the culprit; the `region_readable` guard added in `04d20c0`/`e6423b5` is.**
>
> **Symptom:** every run after the crash-fix commits shows `taa: cam #N none (watch=true section=ok valid=0 decodes=0 rejects=0)` for the entire run, while `ml: totals` proves 896-byte (camera-sized) buffers map and unmap continuously, and `probe: unmap ... 896 bytes not readable (stale width?), bad #467000+` fires thousands of times. The Unmap→`camera::note()` path never receives a buffer, so no decode and no reject ever happens.
>
> **Root cause (verified against um/winnt.h:14870):** the Rust `MEMORY_BASIC_INFORMATION` in `lib.rs` declared `partition_id: u16` unconditionally, but winnt.h has it **only under `#if defined(_WIN64)`** — the real i686 struct is 28 bytes with RegionSize@12, State@16, Protect@20, Type@24. The extra field shifted every later field +4 bytes on i686, so `region_readable`/`describe_unreadable` read: real State (MEM_COMMIT=0x1000) into `region_size`, real Protect into `state`, real Type (MEM_PRIVATE=0x20000) into `protect`. The `state != MEM_COMMIT` test (0x4 ≠ 0x1000) therefore rejected **every** mapped region — 100% guard-fire rate, exactly the unexplained 97.8–99.9% and the `protect=0x20000`/`region_size=0x1000` VAD readings the 2026-12-12 crash investigation could not explain. The guard also gated the camera Unmap decode path, so the guard's addition (not the instrumentation refactor `f25145c`) killed camera decode.
>
> **Secondary defect fixed in the same change:** `PAGE_READABLE_MASK` was commented "R, WC, X, XR, XRW" but contained 0x04 (READWRITE) and was **missing 0x08 (PAGE_WRITECOPY)** — the copy-on-write protection D3D11 `Map` hands out for writable mappings. Mask is now `0x02|0x04|0x08|0x10|0x20|0x40`.
>
> **Fix (`taaproxy/src/lib.rs`):** struct now gates `partition_id` behind `#[cfg(target_pointer_width = "64")]` (correct on both widths); a `const _` assertion block pins the i686 layout (size 28, offsets 12/16/20/24) and the Win64 layout, matching the repo's existing D3D11-desc assert idiom.
>
> **Verified (run s82, build md5 `9E259014D0E40253A6C5654AEEB712DC`, deployed as the single `d3d11.dll`, no stale `dxgi.dll`):** rust tier PASS; game reached in-game with `fc3_ctl.py status` `(agree)`; `taa: cam` lines show the published scene camera `res=0x244eda24 len=896 bound=1 m00=0.804380 m11=1.430009` (the documented scene-camera signature, §4) with `decodes` 10,333→136,695→241,664 across the run and `pubframe` tracking `nxt` (32/33 → 332/333); `cam: decode #` heartbeats continuous; yaw/pitch respond; `patch=ok:917` (jitter patching); **zero** "not readable" guard fires (was ~467k+ before). Log: `logs/proxy.log`; previous run rotated to `logs/proxy_s82_prev.log`.
>
> **Consequence for the 2026-12-12 crash investigation above:** the guard's 100%-fire behaviour was a struct-layout bug, not an unexplained VAD property or firehose confound — with the fixed layout the guard now tests what it was designed to test (stale widths / uncommitted regions) and the `protect=0x20000` mystery is closed. The device-removed crash mode (dump 10380) is a separate, still-open issue.

> **2026-12-12 update — runtime crash investigation: root cause partially fixed, new crash mode appeared.**
>
> **Symptom:** FC3 crashes ~3–7 minutes into gameplay with the mod proxy. Two original dumps
> (`farcry3_d3d11.exe.8456.dmp` 02:57, `.17792.dmp` 03:07, both 2026-12-12) traced to the TAA
> depth-probe path: `RunGame+0xe6c61` → `thunk_omset_rt` → `snapshot_dsv` → `snapshot_tex` →
> `depth_verdict` → `readback_stats` (all in `taaproxy/src/taa.rs`). Dump 17792: AV `c0000005`
> at `readback_stats+0xe43`, `movzx ecx,[ebx]` with `ebx=0x44fd0000` (page-aligned), ~308k pixels
> into the scan — scanning a mapped staging region that wasn't fully committed. Dump 8456:
> `int 29h` = Rust abort; `lib.rs` `RES_MAP_CAP` comment documents the identical signature
> (`rust_oom`, hashbrown `reserve_rehash`, "~3.5 min into a world session").
>
> **Root cause (dump-verified):** 32-bit address-space pressure (exe is NOT large-address-aware
> → 2 GB). Contributors: uncapped per-probe `hist`/`reg_hist` HashMaps (1440p probe → up to 737k
> entries, 10–20 MB tables, ~7 probes/s) + staging-texture churn (377 recreations in 6.5 min,
> cycling up to 2560x1440 = 14.7 MB).
>
> **Fix applied (uncommitted in working tree, `taaproxy/src/{lib.rs,taa.rs}`):**
> 1. Panic hook in `init()` — logs panic payload+`file:line`.
> 2. `describe_unreadable(ptr, len)` — VAD state/protect/size of first failing region.
> 3. `readback_stats`: `region_readable` guard before the scan (fail → skip probe); crashlog Map
>    line includes `data={:p}`; first 8 fires append `vad=[...]`.
> 4. `PROBE_HIST_CAP = 16384` caps `hist`/`reg_hist` insertions (verdict-safe:
>    `DEPTH_MIN_DISTINCT=32`, capped buffers are overwhelmingly written).
> 5. `dump_tex_bin`: same guard **plus fixed a latent use-after-unmap** (was `from_raw_parts` →
>    `f_unmap` → `fs::write`; now write happens before unmap).
> 6. `readback_reason_hist`: guard after pitch check.
> 7. Capseq checkpoint read: guard, `len = pitch*36`, on fail `" {}=unrd"` + unmap + continue.
> 8. `depth_verdict` storm fix: `PROBE_ATTEMPT` static + `DEPTH_PROBE_SPACING=120` — one probe
>    attempt per texture per window regardless of outcome.
>
> **Run 1 (tainted but informative, pid 24600):** build `md5=21EF640C...` deployed; launched
> with `-Crashlog 1` (trace firehose ON). Guard fired on **22801/22816 probes (99.9%), zero
> successes, from probe #1**; probe rate ~84/s vs old ~7/s (storm: failed probes cached nothing →
> every bind change re-probed). crash.log hit its 4M-line cap (~312 MB) within ~1 min. Game
> survived **9+ min in-game, no crash, no new dumps** (guards held). Fire sizes: all staging sizes
> fired (256KB–8.3MB maps). Open question: old build (crashlog OFF) scanned the same mappings fine;
> new build fires 100%. Leading hypothesis: the 312 MB trace firehose's alloc churn caused the
> pressure; alternative suspect: `PAGE_WRITECOPY` (0x08) missing from `PAGE_READABLE_MASK`.
>
> **Run 2 (official verification attempt, pid 10380):** build `md5=CA9A106D5E32D6331BA9E758039A72D5`
> (diagnostic profile) deployed; launched with `RUST_LOG=info -Crashlog 1` (trace suppressed).
> Guard fired on **530/542 probes (97.8%)**, `vad=` lines all show `protect=0x20000` with
> `region_size=0x1000` at the exact mapped pointer — neither the firehose-confound theory nor the
> WRITECOPY theory fits; the guard is rejecting something my readable-mask doesn't recognize.
> **NEW CRASH MODE:** at ~6:48 process uptime, `Map(READ) hr=0x887a0005` (DXGI_ERROR_DEVICE_REMOVED)
> on a 4x4 staging texture, followed by `CreateTexture2D hr=0x887a0005`, then crash in GAME code
> (null COM pointer dereference at `FC3_d3d11!FCB_Benchmark_SystemDetectionInit+0x3c4702`,
> `mov edx,[ebx]` with `ebx=0`). New dump: `farcry3_d3d11.exe.10380.dmp` (04:51). The stack is
> entirely in game code (`FC3_d3d11` module at 78df0000), no proxy frames — the crash is a
> CONSEQUENCE of the device removal, not the original readback AV. crash.log hit 4M-line cap again
> in ~2 min (texture create/release spam via `crashlog::line`, which bypasses RUST_LOG).
>
> **Analysis:** the guard fix successfully prevented the original AV/OOM crash mode, but a different
> failure mode (device removal → game code null pointer) appeared. The device removal is likely
> caused by GPU driver stress or TDR; the proxy's staging texture churn and hooks could be
> contributing, but the game's own texture churn (4M+ create/release lines in 2 min) is the dominant
> factor. The root cause of the device removal is not isolated within the scope of this goal.
>
> **Stop rule invoked:** a crash reproduced after the fix (run 2, dump 10380). The original root
> cause (address-space pressure → readback AV) is partially fixed (guards hold, no original crash),
> but a new crash mode (device removal) appeared whose root cause is not identified. Per the goal's
> stop rule: "if the root cause cannot be isolated, or a crash reproduces after a fix, stop and
> report the best analysis and evidence - do not force a pass."
>
> **Evidence:** dumps in `C:\Users\bsbla\AppData\Local\CrashDumps\` (8456, 17792, 10380);
> run-1 crash.log saved as `logs/run2/crash_run1.log` (312 MB); run-2 logs in `logs/` (proxy.log
> lines 110056+, crash.log 344 MB capped); dump analysis artifacts in `logs/dump_analysis/`.
>
> **Next steps (for a future session or operator decision):**
> - Investigate whether the device removal is proxy-caused (staging texture churn, hook overhead)
>   or game/driver-caused (TDR, pre-existing game bug).
> - If proxy-caused: reduce staging texture creation rate, or investigate GPU driver stress.
> - If game/driver-caused: out of scope for this goal (mod cannot fix game/driver issues).
> - The `protect=0x20000` VAD reading is unexplained — could be a misinterpretation of the VAD
>   data, or something unusual about how D3D11 staging buffers are mapped. Worth investigating
>   whether the guard's `region_readable` check is correct.
> - Future crash runs need `RUST_LOG=info` + `FC3_TAA_CRASHLOG=1` (trace level exhausts the 4M-line
>   crashlog cap in ~1–2 min due to texture create/release spam).

> **2026-12-15 follow-up — WER-independent full crash dumps.**
>
> Arm with `tools/launch_game.ps1 -Dump 1` or `FC3_TAA_DUMP=1`. For symbols,
> deploy a `tools/build.ps1 -DeployGame -Diagnostic` build. The proxy writes one
> PID-and-timestamp-named full dump per process under `logs/crashdumps/` and
> reports the write result in `proxy.log`.
>
> The handler captures the first matching hardware exception, including one the
> game later handles, then resumes normal exception dispatch. A dedicated
> in-process writer preserves the faulting thread ID and register context.
> In-process capture can still stall if the fault leaves the process holding
> a lock needed by DbgHelp.
>
> A standalone 32-bit probe generated two full dumps. CDB recovered the original
> access violation, faulting thread, and instruction from each. The disabled
> control produced no dump. The clean i686 release build and all 71 proxy
> unit tests passed.

> **2026-12-11 update — crash-investigation tooling added: `diagnostic` cargo
> profile + `FC3_TAA_CRASHLOG=1` trace.**
>
> - `Cargo.toml` gains `[profile.diagnostic]` (inherits release, `debug = true`,
>   `strip = "none"`, `lto = false`, `codegen-units = 16`). `tools/build.ps1
>   -Diagnostic` builds it and deploys `d3d11.pdb` beside every `d3d11.dll`
>   copy (smoketest_bin and, with `-DeployGame`, the game bin) for
>   symbolization; the release path removes a stale `d3d11.pdb`. Raw cargo:
>   `cargo build --profile diagnostic --target i686-pc-windows-msvc` →
>   `target/i686-pc-windows-msvc/diagnostic/taaproxy.dll` + `.pdb`.
> - New module `taaproxy/src/crashlog.rs` (gated on `FC3_TAA_CRASHLOG=1`, cfg
>   bit `B_CRASHLOG`) writes every line to `logs/crash.log` — its own file,
>   outside the proxy.log budget — stamped `[ts_ms] tid=<thread id>`. Capped at
>   4M lines. Disabled cost is one `enabled()` check per call site (`cl!` macro
>   skips the `format!` entirely).
> - Instrumented areas: entry/exit + thread id on every hooked D3D11 method
>   (Map/Unmap, OMSetRT/RTUAV/cap, viewports, UpdateSubresource, PS/VS CB binds,
>   Present, all create* and draw hooks, ExecuteCommandList, OMSetDSS,
>   ClearDepthStencilView); OMSetRenderTargets incoming/outgoing DSV pointers
>   (`dsv_in`/`dsv_out`); capture source/destination pointers and capture
>   CreateTexture2D/CreateSRV HRESULTs (`taa.rs`); GPU readback HRESULT + dims
>   (`readback_stats` begin/map lines, `diag.rs` cbread CopyResource/Map lines);
>   resolve begin/end bracket every `on_present` pass via an RAII
>   `ResolveSpan`; resource destruction via Release-slot (vtable 2) hooks on
>   the texture and DSV classes — `create tex=...` / `release tex=...` pairs
>   give each texture a full lifetime in the trace. Not instrumented: buffer
>   Release (CreateBuffer is not hooked), QI-probe and wrapper thunks (already
>   logged internally, QIPROBE-gated).

> **2026-12-11 update (part 8) — the immediate crash is ROOT-CAUSED and FIXED: `create_diag_vb`
> passed 4-byte storage to Map, which writes a full 12-byte `D3D11_MAPPED_SUBRESOURCE`.**
>
> - **Symptom:** diagnostic builds died within seconds. Bracket lines (added, then removed
>   after the cause was found) proved the clobber happens across the `f_map` call:
>   `pre-map ctx=0x7c91a68` → `exit Map hr=0x0` → `pre-unmap ctx=0x80` → native Unmap AVs on
>   `this=0x80` (WER dump `18012`: `CResource::Unmap+0xf0`, read at `0x304`). Logs:
>   `logs/crash_diagrun.log`, `logs/crash_diagrun2.log`, `logs/crash_diagrun3.log`.
> - **Root cause:** the real `ID3D11DeviceContext::Map` writes all of
>   `D3D11_MAPPED_SUBRESOURCE` (12 bytes on i686: pData + RowPitch + DepthPitch) into its
>   last argument unconditionally. `create_diag_vb` passed `addr_of_mut!(data)` — a pointer
>   to a bare 4-byte local — so the write overflowed 8 bytes into the neighbouring stack
>   slots, which in the debug-info frame layout included `ctx`. Latent UB: the earlier
>   release-era dump `16996` shows the same signature, so release was never immune — the
>   frame layout just made it usually benign.
> - **Bisect result:** `codegen-units = 1` did NOT change the outcome (same crash) — the
>   profile knobs only shift the frame layout; reverted to 16.
> - **Fix (taa.rs):** `create_diag_vb` now passes a real `MappedSubresource` struct (the
>   type every other Map call site already used). Compile-time guards added next to the
>   struct: `size_of == 12`, `align_of == 4`, offsets 0/4/8 (i686 branch; a pointer-width
>   branch covers 64-bit hosts so `cargo check` without `--target` still works — note the
>   pre-existing host-check failures in `diag.rs:315`/`hud.rs` are unrelated 32-bit asserts).
>   `diag.rs:521` (`&mut mb.data`) audited: `MappedBuf` is `#[repr(C)]` with `data` first,
>   so that address is the struct start — the write lands inside `mb`; not a bug.
> - **Verified 2026-12-11:** diagnostic build md5 `A9739460D7003FB4B0EE93B44C651508`,
>   deployed; `logs/crash_diagrun5_fixed.log` shows `diagvb vertices uploaded hr=0x0`
>   (proxy.log:7719) and 155k Unmap calls all with valid `this`. The game ran **in-game**
>   (camera decode active, both state routes agree, pid 17416), ~1 min stable, then closed.
> - **Separate confirmed bug (not the AV), FIXED:** `CORNERS.len()` (6 elements) passed as
>   the byte count to `copy_nonoverlapping` — only 6 of 24 corner bytes uploaded in
>   DIAG=vb mode. Now `size_of_val(&CORNERS)`; exercised by the run above (diagvb path
>   completed and the game played on).

> **2026-12-11 update (part 7) — RESOLVED at 2560x1440: the resolve-OM re-capture was
> the overwrite, and the RAII guard fixed it. SHOWDEPTH now shows real scene depth.**
>
> Fix: `ResolveOmGuard` (taa.rs) sets `RESOLVE_OM_ACTIVE` for the duration of
> `set_resolve_om_state`, so the resolve's own `OMSetRenderTargets(proxy_rtv, NULL)`
> no longer triggers `snapshot_dsv` on the game's post-clear depth attachment.
> Clean build md5 `70456c804edec56eb37a37e73891645e`, deployed as the single
> `d3d11.dll` (no stale `dxgi.dll`).
>
> Run s81 (`-Showdepth 2 -S58cap 1`, 2560x1440, evidence `evidence/s81_guard/`):
> - `sd2_t0.png`: validity mask shows real scene structure (green terrain/trees,
>   magenta sky) — no longer uniform magenta. `sd2_t1.png` after holding W 1.5 s:
>   mask changes with camera movement.
> - Pre-resolve readback (the `[s58cap] present` line runs inside `on_present`
>   before the resolve draw): slot 2560x1440 distinct=230,980 → 269,348 across
>   frames — fresh scene depth, and the resolve binds the slot (`checkpointC
>   match=true`).
> - Game-originated captures unaffected by the guard: `[mdsnap] ... 1280x720
>   good=Some(true) take=true` continues throughout (the 1280x720 half-res
>   fallback tier at 1440p; the literal 640x360 tier only exists for 720p games).
> - Earlier s80 run was inconclusive (resolve logged `mode=off`, uniform captures)
>   and is superseded by s81.
>
> **2026-12-11 update — RESOLVED: the merged build's HUD render path crashed on the
> first font-atlas upload (bad DrawIndexed hook signature); fixed and the tabbed HUD
> revamp is now verified live.**
>
> The tabbed HUD (`draw_panel` → five-tab ImGui tab bar in `hud.rs`) builds clean
> (i686 release) and all unit tests pass, but a live run with the HUD force-opened
> (`FC3_TAA_HUDTEST=1`, new `-Hudtest` passthrough in `tools/launch_game.ps1`)
> crashes FC3 with `0xc0000005` — **the fault offset equals the font-atlas SRV
> pointer exactly** (the CPU reached the SRV address as a code address), right
> after `managed texture created 512x128`, inside the ImGui DX11 backend draw pass.
> **Control:** the pre-revamp (HEAD) layout crashes identically, so the tabbed
> layout did not cause it — logs `logs/proxy_hudtabs_crash1.log` (revamped) and
> `logs/proxy_hudtabs_control_crash.log` (HEAD), WER report ids 6de30855 / 7a508faf.
> Last known-good native HUD render is 2026-12-09 (`evidence/native_ingame_hud.png`),
> two days **before** the single-image merge (`1bff6d6`, 2026-12-11).
>
> **ROOT CAUSE FOUND (diagnosis only; fix deliberately not applied).**
> `thunks.rs`: `type DrawIndexedFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, i32)`
> declares **this+4** parameters, but the real `ID3D11DeviceContext::DrawIndexed(UINT IndexCount,
> UINT StartIndexLocation, INT BaseVertexLocation)` is **this+3** (SDK 10.0.26100.0 d3d11.h —
> verified; the extra leading `*mut c_void` is a phantom "index buffer" parameter that
> DrawIndexed never had). The "obs DrawIndexed" hook on context vtable slot 12
> (`hooks.rs`, added in the 12-10/12-11 depth investigation, *after* the last good HUD
> run) patches the game's immediate context — the same context the ImGui DX11 backend
> renders through. On the HUD's first frame the backend binds the font-atlas SRV
> (PSSetShaderResources traced OK), then calls `DrawIndexed(159, 0, 0)`; the 5-arg thunk
> reads a 4th argument that was never pushed (traced garbage `base=608612864`) and its
> stdcall epilogue pops 4 bytes more than the caller pushed, so control returns into a
> stack-resident value — the backend's `texture_srv` local, i.e. the atlas SRV pointer.
> Hence `0xc0000005` with **fault offset == that run's own atlas SRV, in 5/5 crash runs**
> (WER + the run's `managed texture created ... srv=` line; logs
> `proxy_hudtabs_crash1/control_crash/diag1/diag2/diag3.log`). The game itself survives
> because the engine issues ~zero DrawIndexed on hooked contexts (the s69 census noted
> exactly that) — the HUD backend is the first real caller. All sibling draw thunks
> (`Draw`, `DrawAuto`, `DrawInstanced`, `DrawIndexedInstanced`, the two indirect draws)
> have correct arity; `thunk_draw_ii_ind`'s pointer/u32 mix-up is arity-safe (same
> 4-byte slot) and harmless.
>
> **FIX APPLIED AND VERIFIED (2026-12-11, operator-approved).** Dropped the phantom
> parameter in `thunks.rs`: `DrawIndexedFn` is now `fn(*mut c_void, u32, u32, i32)` with
> the thunk `(this, index_count, start, base)`. Side benefit: `note_draw` had been
> counting `StartIndexLocation` as the draw count; it now counts `IndexCount`.
> Verification run (deployed md5 `49f2a87a476019a5eb7735e6c153f508`, normal launch,
> **no skipped hooks**, `FC3_TAA_HUDTEST=1`): game alive past 60 s, zero panics,
> `[hud] frame #1/#2 draw valid=true lists=2`, and the five-tab HUD captured in
> `evidence/hud_tabs_fixed.png` (tab bar TAA / Isolation / Logging / Constant-buffer /
> Startup-only, shared readouts in the header strip, TAA tab fully rendered). The
> earlier skip-hook run (`-SkipHooks "obs DrawIndexed"`, `evidence/hud_tabs_run1.png`)
> had already isolated the layout as correct; the fixed build needs no workaround.

> **2026-12-11 update (Approach 3, part 4) — s58cap PoC RUN: the recovery path is
> FOUND. Fresh 1280x720 depth IS capturable at the unbind moment with an async
> copy, continuously in-world.** *(Part 3's "merged build observes post-clear" is
> refined below: the unbind-moment ASYNC copy lands inside the written window;
> the SYNCHRONOUS probes are what read cleared.)*
>
> The PoC (env-gated `FC3_TAA_S58CAP=1`, launcher `-S58cap 1 -Showdepth 2`): capture
> the back-buffer-sized depth candidate at EVERY unbind (`src="om"`, bind change),
> persistent verdict (no gate, no re-judging), **no content probe and no sync on the
> capture path** — `capture_depth` queues `CopyResource` async. Present-side
> readback (every 60 frames, after the frame's copies executed) judges the slot.
>
> Run results (evidence: `evidence/s73_s58cap/`, run s73, deployed dll md5
> `6f23a8bbebcab792091762f5c9ab72de`):
> - **Frames 60–1920 (~50 s): cleared** (distinct=1, dom=184320/184320) across three
>   successive 1280x720 attachments (`0x23cf76e4` → `0x2e0748a4` → `0x3b64a324`).
>   This window predates the harness `enter` completing: **menu + world-load scene**,
>   where the 1280x720 target is not written by scene geometry through the observed path.
> - **Frame ~1967: engine creates a new 1280x720 attachment `0x47b61be4`** (world fully
>   loaded). **From frame 1980 to run end (~5760+, ≈63 s, all 65 samples): FRESH
>   1280x720 depth, continuously** — distinct 77.3k–78.1k, dominant ≈64.9k/184320,
>   stable to ±200 distinct. That is squarely inside s58's fresh range (77k–182k).
> - The synchronous `[omic]` probes still read cleared (distinct=2) — but omic fires at
>   the *bind* moment (frame start, pre-geometry), so this is the two-moment topology,
>   not a contradiction: **bind moment = cleared, unbind moment (async copy) = written.**
> - The earlier merged-build result ("unbind probes read cleared", s72) is now explained
>   as a **sync artifact**: the synchronous probe's Map/Flush stalls the CPU at the
>   unbind moment and changes what the engine has submitted by then; the async copy
>   preserves the engine's natural queue order and lands inside the written window.
>   (Confirmed by the user's own constraint: "don't let the diagnostic change the
>   timing being investigated" — it genuinely does.)
> - **640x360 fallback unaffected**: `[snap]` 640x360 snapshots ran throughout
>   (1664 + 336), 640x360 capture ready, `[capstats]` distinct ≈22k on the 640x360 slot.
>
> **2026-12-11 update (Approach 3, part 5) — INTEGRATED AND VERIFIED (run s74).**
> The async-copy-at-unbind is now the shipped marker-mode behaviour: in
> `snapshot_tex`, `marker_depth_mode() && src == "om"` + back-buffer-sized depth
> candidate → unconditional persistent `CopyResource` (no verdict, no probe, no
> sync) + `CAP_WRITTEN_FRAME` stamp, early-returning before the verdict/mdprobe
> path. The env-gated Present readback (`FC3_TAA_S58CAP=1`) remains for verification.
> Deployed dll md5 `d80873bfbb062fd38425b0feeac30de3`; 58 tests green.
>
> Run s74 (`-Showdepth 2 -S58cap 1`, evidence `evidence/s74_integrated/`):
> - `[mdbind]` binds `origin=capture_full` 1280x720 (`full_fresh=true`) in 39/40
>   samples from frame 120 onward (frame 0 = `depthsrv`, no capture yet).
> - The bound slot content is FRESH in-world: 44 consecutive Present readbacks,
>   distinct 77.4k–78.1k, dominant ≈64.96k/184320, stable across frames 1900→4560
>   at steady ~33 fps.
> - 640x360 fallback alive: snapshots throughout (312 + 1688), `[capstats]`
>   distinct ≈22k on the half-res slot.
> - **Known corner case:** during menu/load the unconditional stamp keeps
>   `full_fresh=true`, so SHOWDEPTH binds the *cleared* 720p field there (33
>   distinct=1 samples) instead of falling back to 640x360. A content-aware
>   fallback would need a synchronous readback — the exact timing perturbation the
>   PoC proved harmful — so the trade was accepted: diagnostic toggle only
>   (showdepth=0 default ⇒ normal resolves unaffected), menu/load edge case only.
>
> **2026-12-11 update (Approach 3, part 6) — IMAGE EVIDENCE REFUTES PARTS 4/5.
> The capture works; the on-screen depth view does not. Do not trust the
> distinct-count statistics in parts 4/5 as proof of the visible result.**
>
> Screenshots (evidence `evidence/s75_img/`, `evidence/s76_dump/`): showdepth=0
> shows the real game frame; showdepth=1 (raw depth grayscale) is uniform white;
> showdepth=2 (validity mask: green=geometry, magenta=cleared) is uniform
> **magenta**; showdepth=4 (linearised) uniform white. Magenta means the shader's
> depth sample is >=1.0 at every pixel at resolve-draw time.
>
> Ground-truth CPU dumps (s76, `dump_tex_bin`, fmt 44 both sides): the capture
> **source** is the real scene depth attachment (dump image shows the gazebo
> scene, matching the game frame) and the **slot** is byte-identical to it at
> capture time — the CopyResource works and the slot does receive fresh depth.
> Yet the shader samples >=1.0 everywhere at resolve time. Therefore something
> overwrites the slot (or the shader's view of it diverges) between the capture
> copy and the resolve draw — most plausibly a post-second-clear unbind of the
> same attachment re-copying cleared content into the same persistent slot
> before Present. Unresolved; the unbind sequence per frame is not yet logged.
>
> Consequence: parts 4/5's "verified" rested on distinct-count readbacks. Those
> readbacks were format-valid (slot and staging both fmt 44) but they sample the
> slot at one instant (pre-resolve), which is not what the resolve draw sees.
> The next step is to log the unbind sequence (src pointer, frame, copy order)
> around a frame boundary and pin what overwrites the slot before the resolve,
> then fix the capture so the slot survives to resolve time.

> **2026-12-11 update (Approach 3, part 3) — RESOLVED: the regression mechanism is
> pinned. The merge removed the *inside-the-written-window* observation point.**
>
> The two-DLL build had two OMSetRT observers at genuinely different points of the
> GPU timeline (proved by `evidence/proxy_s58_xchk1280.log`):
> - **`[d3d11.dll]` image (early observer):** its OMSetRT moments landed **inside the
>   written window** — between the engine's geometry pass and the engine's *second*
>   depth clear. It copied the 1280x720 depth 478× (`[mdcap] src=0x40892264`), and the
>   peer-captured depth fed the resolve fresh (`[capstats]` 77k–182k distinct, varying).
>   Crucially its `RESOLVES` counter is stuck at **0** (only the dxgi image resolves), so
>   its `depth_verdict` cache (`now=0`, always "fresh", taa.rs:1194) latched the first
>   *written* verdict (frame 5222, mean=(186,194,247,37), distinct=85803) and kept
>   copying at **every** OMSetRT moment for the whole run — most of which were written.
> - **`[dxgi.dll]` image (late observer):** its own OM hook / probes fired **after the
>   engine's second clear**, so it read the source depth cleared for the entire run
>   (`[dgate] 40892264` mean=(255,255,255,0), distinct=1–2, frames 5342→17462). The
>   pre-merge code says this outright (taa.rs:5011): *"This image's own OM hook fires
>   after the engine's second clear, so it can never refresh its slot from the live
>   attachment; the peer (d3d11 image) sees the written moment."*
>
> **So FC3 *does* write 1280x720 scene depth continuously, in a narrow mid-frame window
> that ends at a second clear (not `ClearDepthStencilView` — slot 53 fires 2× total) and
> is gone by Present.** The merged single DLL kept only the *post-second-clear*
> observation point and lost the inside-the-window one — exactly the user's diagnosis.
> s72 confirms the merged build's OMSetRT moments are outside the window: ~0.3% of
> 1280x720 unbind probes good=true, the single hit (0x4da2be64, frame 5329) a one-off
> alignment with the identical scene signature (186,194,247,37).
>
> **Phase-2 consequence:** OMSetRT-moment sampling in the merged build cannot catch the
> window (it observes post-clear). A viable interception point must land *inside* the
> window — i.e. either reconstruct the early observer's position/timing, or trigger on
> the engine's second clear / another inside-window event. Resource-specific capture of
> the one depth resource is preferred (goal). The window's exact boundaries and the
> second-clear mechanism are the remaining Phase-1 gaps.
>
> Evidence: `evidence/proxy_s58_xchk1280.log` (lines 12713–12723 written-then-captured,
> 13516+ cleared, 16752+ mdcap burst, 17067+ capstats); `evidence/s72/proxy_s72_mdpres.log`
> (18924–18991 one-off written read); pre-merge capture path `git show 6491197`.

> **2026-12-11 update (Approach 3, part 2) — census done; the 1280x720 depth is
> catchable but NOT persistent. Reframes the problem from "hook the hidden path"
> to "does a per-frame full-res scene depth exist at all".** *(Interpretation (a) below
> is superseded by part 3 — the depth does exist and is written continuously.)*
>
> 1. **Disassembly-accurate census of FC3_d3d11.dll** (`tools/research/ghidra_render2.java`,
>    Ghidra 12.2, 8.69M instructions; the earlier byte-scan's operand parsing was
>    broken by the `dword ptr ` prefix — fixed): the renderer calls D3D11 interface
>    methods **via register-indirect calls** (`CALL EAX` ≈42.7k, `CALL EDX` ≈48.7k)
>    and loads vtable slots with `MOV reg,[base+disp]` (thousands per slot). Direct
>    `call [reg+disp]` vtable-slot calls are almost nonexistent: 1–3 sites per draw
>    slot (0x30/0x34/0x50/0x54/0x84/…), a couple at 0xE8 (ExecuteCommandList).
>    → **The engine does not submit geometry through direct vtable-slot calls.** It
>    uses load-then-call / cached pointers, which is why the vtable hooks see ~zero
>    draws (DRAWS_SEEN=2) while OMSetRT still fires. The vtable-hook topology is
>    fundamentally leaky for the engine's draw path.
> 2. **The clear is NOT `ClearDepthStencilView`.** Slot 53 fires only **twice** in the
>    whole run (world load: one 1280x720 + one 640x360 target, `[clear-dbg]` #0/#1).
>    Per-frame depth clearing therefore happens through some other path (fullscreen
>    op / discard / reuse) — establishing it is still open.
> 3. **The engine does not sample depth as an SRV** in this run: `psr_snapshot`
>    (slot 8) produced **zero** captures, so "catch the depth when the engine samples
>    it" has no bite here.
> 4. **Freshness map — the breakthrough.** Tabulating every depth candidate's content
>    over the run (`dgate`/`mdprobe`/`mdpres`/`capstats` in `proxy_s72_mdpres.log`):
>    - **640x360**: `0x2dc0ea64` and `0x4da2d664` are **fresh continuously** (varied
>      means, real scene depth) — this is the working fallback, captured every frame.
>    - **1280x720**: every candidate is permanently cleared/never-written
>      (`0x2dc04f64`, `0x2dc07264`, `0xe75bda4`, `0xe811aa4` = white; `0xe8118a4` =
>      never written) **except `0x4da2be64`**, which held a full scene **exactly once**
>      (frame 5329, distinct=85408, `good=true`, `[capture] 1280x720 depth capture
>      ready`, snapshot #228) and was near-cleared (distinct=2) every frame after.
>    → **CORRECTION (same day, after re-reading the pre-merge logs): the regression is
>    real and the full-res depth does exist — interpretation (a) above is wrong.**
>    `evidence/proxy_s58_xchk1280.log` — the last **two-DLL** build (`[d3d11.dll]` +
>    `[dxgi.dll]` prefixes) — shows `[dxgi.dll] [capstats]` holding **77k–115k distinct
>    values that vary every capture** (frames 6120→6720): **continuous fresh 1280x720
>    scene depth**. Mechanism there: the `[d3d11.dll]` image snapshots the 1280x720
>    depth at OMSetRT (1998 snapshots, src=0x40892264), publishes the capture pointer,
>    and the `[dxgi.dll]` image copies it via `[peerdepth]` and binds it for the resolve
>    (`[mdbind] origin=capture`). Every post-merge run (s67/s68/s69/s72) collapses to
>    **one** fresh capture per run (~0.05–0.34% of unbind probes good=true; s72's
>    capstats distinct hovers at ~22k = one persisting capture, vs s58's 77k–115k
>    varying). So the merge **did** remove the continuously-fresh full-res capture —
>    the user's diagnosis is correct.
>
> **Next:** identify the exact observation moment / GPU-timeline phase at which the
> two-DLL build's OMSetRT snapshot caught the *written* depth (the `[d3d11.dll]` early
> observer vs the `[dxgi.dll]` late observer), and reproduce that phase in the merged
> build's capture path. s69's chained-topology reproduction did **not** restore it, so
> the phase shift is not mere callback ordering — compare what the two images actually
> did per OMSetRT call (which snapshot ran, against which DSV, at what queue point).
> Do not re-test OMSetRT ordering/chaining blindly.
>
> Evidence: `evidence/s72/proxy_s72_mdpres.log`; census `logs/ghidra_render2_s73b.log`.

> **2026-12-11 update (Approach 3) — the hidden-submission hunt: three runtime
> experiments all NEGATIVE, renderer RE is the remaining path.** Goal: recover live
> 1280x720 depth for SHOWDEPTH by finding how FC3 submits geometry, not by adding
> observation points.
>
> 1. **Vtable slot audit** — all 27 hook sites re-verified against SDK 10.0.26100.0
>    headers; one real bug fixed: PSSetShaderResources was hooked at slot 5 (=
>    SetPrivateData, GUID args misread as slot counts; latent crash) → now slot 8.
>    s68's "PSR never fires" conclusion is invalidated (slot bug, not engine behavior).
> 2. **QI-probe** (`FC3_TAA_QIPROBE=1`, `src/d3d11_patch`-era hooks on slot 0 +
>    wrapper vtable counters): 28 distinct QI pairs, **zero** QI to ID3D11DeviceContext1..4
>    or ID3D11Device1..4; no wrappers hooked; all wrapper counters 0. The
>    extended-interface-wrapper hypothesis is **dead**.
> 3. **Export detour** (`src/d3d11_patch.rs`, QIPROBE-gated): the real
>    `SysWOW64\d3d11.dll`'s `D3D11CreateDevice`/`...AndSwapChain` exports are detoured
>    in-process (same 5-byte-jmp + trampoline machinery as `dxgi_patch`). Live run:
>    25 SC detours = 2 via our proxy exports + 23 internal calls from the real
>    `D3D11CreateDevice` (all returning already-seen devices); 23 CD detours = 23 proxy
>    export calls. **No hidden device-creation caller exists.**
> 4. **Present-time probe** (`[mdpres]`, already existed, marker-gated on
>    SHOWDEPTH>0.5; armed via `tools/input/cfg_showdepth.py 2`): every 1280x720 depth
>    candidate reads back **uniform at Present time** (mean 0 or 255, distinct=1,
>    good=false) — the old two-DLL architecture's capture timing is **not** the missing
>    piece either. `[mdsnap]`/`[omic]` at the OM moment: same, all good=false.
>
> Static facts added: the game exe imports **only** `RunGame` from `FC3_d3d11.dll`
> (renderer lives entirely there); FC3_d3d11.dll statically imports just
> `D3D11CreateDevice` (d3d11.dll) and `CreateDXGIFactory1` (dxgi.dll) — its dynamic
> loader strings ("D3D11CreateDevice", "d3d11.dll", "dxgi.dll") have **zero code
> references** (dead). All context-acquisition paths (CreateDevice out-param,
> GetImmediateContext slot 40, CreateDeferredContext slot 27) hook the returned
> context; 16 contexts hooked, only one fires OMSetRT (~60/frame), all 9 geometry
> slots fire ~0 process-wide (real counters: `note_draw`/`DRAWS_SEEN`), ECL=0.
> Every usable context in the process is hooked and none of them draws.
>
> **Next:** `tools/research/ghidra_render.java` (headless, FC3_d3d11.dll, -noanalysis):
> import xrefs for device acquisition + `.text` byte-scan for
> `call dword ptr [reg+disp]` vtable calls at slot offsets 0x30/0x34/0x50/0x54/0x84/
> 0x90/0x98/0x9C/0xA0/0xB0/0xC0/0xD4/0xE8, then decompile the hottest functions.
> Question: does the renderer call geometry through the context vtable at all, or
> through a mechanism (cached pointers, internal dispatch, wrapper objects) that
> bypasses it?
>
> Evidence: `evidence/s72/` (proxy logs s70 qiprobe, s71 detour, s72 mdpres).
> Deployed build md5 `659c7dbc9c3c60bf55e05b7522a3041d` (detour included, QIPROBE off
> by default so the delivered path is unchanged).

> **2026-12-11 update — d3d11 + dxgi merged into a single `d3d11.dll`.** The proxy used to
> ship as two DLL images (`d3d11.dll` + `dxgi.dll` in the game bin) — a leftover from the
> abandoned DXVK assumption — and the split caused dual-instance interleaving and
> stale-binary risk. It is now **one `d3d11.dll`**: the three `CreateDXGIFactory*` exports
> are gone; instead `taaproxy/src/dxgi_patch.rs` loads the real `C:\WINDOWS\SysWOW64\dxgi.dll`
> at init and detours its `CreateDXGIFactory`/`1`/`2` entries in-process (5-byte `E9` jmp +
> verbatim-copy trampoline, idempotent; the system file is genuine Microsoft with safe
> prologues, md5 `18caabf69bc75602aa17a677d591c216`). The factory hook stayed
> load-bearing: FC3 calls `D3D11CreateDeviceAndSwapChain` with a **null swapchain
> out-param** and builds its render swapchain via `factory->CreateSwapChain`, so the slot-10
> hook (TAA resolve + `gamestate::poll()` + HUD, in `thunk_present`) is reachable only
> through the factory-creation intercept. `inst_tag` disambiguation is retired — one image,
> tagless log lines (`[{ms}] {line}`). `tools/run_tests.ps1` deploys only `d3d11.dll` and
> deletes any stale `dxgi.dll` from the test bin; the game bin holds a single `d3d11.dll`
> (md5 `b29c2f1043b7070e6d58afe6a2d4ce18`, equal to the clean release build) and no
> `dxgi.dll` (`bin/proxy_backup/` untouched). **Verified:** smoke suite PASS (the test calls
> the patched `CreateDXGIFactory1` and checks the factory→CreateSwapChain→Present chain in
> the log), 58 rust tests pass, and an in-game run shows exactly one `taaproxy loaded` line,
> 3 `dxgi patch:` lines, `hook CreateSwapChain slot=10` + `hook Present(factory) slot=8`,
> TAA resolve passes at 1280x720, HUD, gamestate unknown→main-menu→in-game, 0 FATAL.
> Where older entries below describe the two-image layout or `[d3d11.dll]`/`[dxgi.dll]` log
> tags, that layout is historical.
>
> **2026-12-11 update (post-merge) — the single-DLL merge removed the peer-handoff's
> data source; SHOWDEPTH staleness is back.** The merge (`1bff6d6`) kept the fix's code
> (peer words, marker bind — `[mdbind] origin=capture` still active in the post-merge
> log) but deduped `OMSetRenderTargets` hooks per context, leaving ONE depth observation
> moment, and it lands after the engine's second depth clear. Post-merge run
> (`logs/proxy.log`, 05:56): 1085 `good=Some(false)` vs 30 trues (entry/probe only),
> `[mdcap]`=0 and `[peerdepth]`=0 in the marker window, no `[xchk]` 1280x720 lines, and
> `[capstats]` byte-identical across the window (distinct 85277 / dominant 84674 =
> exactly the world-entry probe read). The two-image fix was a route-around whose source
> was the second observation moment; with one moment there is no fresh depth anywhere.
> **Open:** restore a written-depth observation moment in the merged build (hook the
> scene context's OM hook as well, or capture at the depth bind before the clear) and
> refresh CAPTURE_TEX there.
>
> **2026-12-11 tagged-trace run (s60, build `247e0fb5…`, `evidence/proxy_s60_tag.log`):**
> `[mdsnap]` now carries the caller (`src=om|psr|clear`) and context. Findings: the PSR
> "engine samples its own depth" moment **never fires** for a depth candidate (0 `src=psr`
> vs 118 `src=om`); in-world every OM-unbind probe of the 1280x720 attachment reads
> cleared; a 640x360 attachment shows `good=Some(true)` in-window but is rejected by the
> screen-shape rank gate; `capstats` ends frozen at distinct=2 (cleared) after one written
> window. So in the merged build the load-time latch points at an attachment the engine
> leaves cleared in-world, and no observable moment supplies fresh full-res depth. The
> two-image runs worked because their chained hooks kept two independent bind-change
> trackers (and a frozen RESOLVES counter), whose phase-shifted moments happened to land
> in the written window.
>
> **Resolved 2026-12-11 (runs s62/s63, build `52659374afa5575c9d759789a279cd23`):**
> two observation moments inside the merged image. `taa::bind_snapshot` snapshots a
> depth-candidate DSV on every OM call where it is *bound* (`src=omi` in `[mdsnap]`), a
> different GPU-timeline phase than the unbind moment (`src=om`), which always reads
> cleared in-world; and the marker bind takes the live capture at any size instead of
> vetoing non-back-buffer-sized captures. Verified in-world: `src=omi Some(true)
> take=true` on the 640x360 depth field, capstats changing per window (24093 -> 30799 ->
> 27836), `[mdbind] origin=capture`, and `evidence/s63_T1/T2.png` visibly different depth
> views across a walk. Caveats and open leads: in-world scene depth is half-res in this
> build (the 1280x720 attachment reads cleared at every observable moment) — **SUPERSEDED,
> see the ReShade cross-check below** — the view is blank until the first live capture
> lands, the PSR moment still never fires (0 `src=psr`), and the unconditional
> clear-production capture in `note_clear_dsv` can still overwrite the slot with cleared
> content on a clear event.
>
> **2026-12-11 — ReShade cross-check overturns the "no live full-res depth" reading.
> IMPORTANT.** The operator ran ReShade with the `Generic Depth` addon (croire) against FC3
> with our proxy **removed entirely** — a pure-game-behaviour measurement. Per-buffer draw
> statistics from the addon's picker:
>
> | buffer | draws | vertices | note |
> |---|---|---|---|
> | `0x4512bb64` 1280x720 D24S8 | **493** (CLEAR 1, then 458) | **802,290** (801,870 after clear) | the addon's heuristic selects this one ("last clear operation with high number of draws") |
> | `0x45133f64` 640x360 D24S8 | 43 | 36,396 | **no clear operations found** for it |
> | `0x451321e4` 512x512 D24S8 | 175 | 775,677 | shadow/atlas class |
> | `0x2699064` 256x256 D24S8 | 27 | 57,636 | shadow/atlas class |
>
> **Consequences.** (1) The 1280x720 attachment **is** the main scene depth and **is** drawn
> into every frame — the s60/s62-era conclusion "the engine writes depth only at half-res
> in-world; the 1280x720 is never drawn" was **wrong**. Its cleared reads at our observation
> moments are a *sampling-time* artefact: the engine clears it once per frame (ReShade sees
> exactly one CLEAR), so any moment landing after that clear reads uniform. (2) The
> two-image-era "73,066 distinct values" validation was plausibly this very buffer caught at
> a written moment before the merge removed that observation point. (3) The 640x360 field
> our fixed build captures is **never cleared** — it can hold stale content indefinitely, so
> `src=omi Some(true)` on it does not prove liveness; it is a plausible source of the
> "changes per window but maybe not live" readings.
> **The real fix direction:** copy the 1280x720 attachment *before* the engine's per-frame
> depth clear (ReShade's own strategy — it works there), or otherwise catch it inside the
> written window [clear -> 458 draws]. Needs a probe run to map when in the frame the
> attachment holds content, and to identify which context issues the clear (draw hooks are
> blind: geometry never traverses a hooked context, §14).
>
> **Resolved-as-far-as-possible 2026-12-11 (run s67, build md5 `bbbade66b6f0886d99819dbf87703bf4`,
> log `evidence/proxy_s67.log`, shots `evidence/s67_T1..T4.png`).** Probe run implemented and
> measured. What was built: a fresh content probe of the back-buffer-sized depth candidate at
> OM-unbind moments (`[mdprobe]`, bypasses the verdict cache, marker-gated, budgeted, serialised,
> frame-spaced); capture-when-written (a `good=true` probe updates the capture slot and stamps
> `CAP_WRITTEN_FRAME`); marker bind prefers the full-res capture slot while its stamp is fresh
> (`CAP_FRESH_FRAMES=240`), else falls back to the 640x360 capture; `[mdctx]` context-activity
> summary.
> **Verified results:**
> - The full-res path works end-to-end when content is catchable: probes at frames 5257/5295
>   read written scene depth (distinct 33067 and 82124); the capture matches the probe **exactly**
>   (`[capstats]` frame 5280 distinct=33067, frame 5400 distinct=82124 — source/capture agreement);
>   `[mdbind]` binds `origin=capture_full (1280x720) full_fresh=true` at frames 5280/5400.
> - **At steady frame rate (48–60 fps) no observable moment lands in the written window:**
>   2464 of 2466 OM-unbind probes read the 1280x720 attachment cleared (distinct ≤2, dominant
>   180483/184320 = uniform far). s66 had shown the same for the bind moment (0/1240 across
>   both moments). Written full-res content was only catchable during frame hitches: the two
>   hits above landed right after the SHOWDEPTH toggle hitch, and s64/s65 (~2.5 fps under
>   stalling) caught it 33–53% of the time at both moments. *Hypothesis (unverified):* the
>   engine's frame ordering puts both observable OM moments outside [clear → draws]; stalls
>   reshuffle the interleave.
> - The 640x360 attachment is written every frame and is the reliable live source: its capture
>   updates continuously (capstats distinct tracking the walk: 22184→39049→35268…), SHOWDEPTH
>   tracks the camera live (`s67_T1` gazebo ≠ `T2` ≠ `T4` hillside), FPS 48, no render damage.
> - `[mdctx]` reconfirms §14: `draws seen=2 with_dsv=0`, one context issues all ~336k OM events;
>   scene geometry never traverses a hooked context.
> **Net position:** SHOWDEPTH is live and camera-tracking via the 640x360 field; the
> capture-when-written + full-res-preference machinery engages automatically and was proven
> working in-run, but full-res 720p depth cannot be sampled at steady framerate from any
> currently hooked moment. Getting it would require a new observation point (e.g. capture at
> the engine's depth *bind* before its clear — ReShade's strategy — or a non-OM hook), which
> is an architecture change, deliberately not attempted here.
>
> **Falsified 2026-12-11 (runs s68a/b, build md5 `ca2c72215fa5fdddc88f2bd3024eda2b`, log
> `logs/proxy.log`, evidence `s68_T1/T2.png`).** The "copy before the engine's per-frame
> depth clear" strategy was implemented as a diagnostic and **falsified by measurement**. Two
> new instruments, both marker-gated:
> 1. **`ClearDepthStencilView` census (slot 53, all contexts):** the hook fired **2 times in
>    the whole run** — both at startup (menu), none in-world. The engine's per-frame depth
>    clear never traverses any hooked context, so there is no clear event to copy before.
>    (ReShade's picker reports "CLEAR 1" per frame on the 720 buffer — its observation of
>    the clear does not go through any vtable we can reach, or its stats come from a
>    different source; unverified.)
> 2. **Present-time content probe (`[mdpres]`, slot-agnostic readback of every
>    back-buffer-sized depth candidate at Present):** all 120 probes across 8 candidates read
>    `distinct=1 dominant=184320/184320` — **the 1280x720 attachments are already cleared
>    when the frame is complete**. The written window [clear -> draws] closes before any
>    observable moment: OM-bind (s66: 0/1240), OM-unbind (s67: 2/2466 at steady framerate),
>    and now Present (s68: 0/120).
> 3. **`ExecuteCommandList` census (slot 58, all contexts):** `ecl=0` — no command-list
>    replay on any hooked context either. Combined with `draws seen=2 with_dsv=0` across
>    16 hooked contexts (immediate + deferred, all devices), the scene's geometry and clear
>    submission is **entirely invisible to vtable hooks**. The engine renders through a path
>    we cannot observe with the current hook set.
> **Consequence:** full-res 720p depth is unreachable with the current architecture — not a
> selection problem, not a timing problem solvable by more probe moments, but an observability
> gap: the content exists only inside the geometry-pass window, and no hooked context sees
> that window's entry, exit, or the clear that bounds it. The previously validated
> hitch-time catches (s64/s65/s67) remain the only evidence the buffer is ever written, and
> they fired only when frame hitches reshuffled the interleave.
> **Delivered state:** SHOWDEPTH = live 640x360 scene depth (capstats tracking the walk,
> `s68_T1/T2` different views), full-res machinery armed and proven to engage when content is
> catchable. **Open lead (bigger job, not attempted):** find the engine's actual scene
> submission path (Ghidra on the renderer's context usage, or a deeper hooking strategy) —
> until then, 640x360 is the honest live source.

> **2026-12-11 (s69) — chained dual-observer reproduction built, measured, and FALSIFIED
> at steady framerate; observability gap confirmed. Goal stopped per its stop rule.**
> Phase 2 implemented the two-image topology inside the merged image: `thunk_omset_rt_cap`
> chained behind `thunk_omset_rt` on the OMSetRenderTargets slot of all 16 hooked contexts
> (`chain omset_rt_cap` lines, slot order rt -> cap -> native verified), with its own probe
> budget and `[omic]` trace (taa::omic_probe). Run s69 (build md5 `618f81484d11954a20bd2b04750f8bc6`,
> log `evidence/proxy_s69.log`, shots `evidence/s69_T1/T2.png`; `-DumpArmMs 15000 -Measure 1`,
> SHOWDEPTH=1 via cfg_showdepth.py): the inner observer probed the 1280x720 candidate 245
> times — **244 read cleared** (distinct=2, dominant=180483/184320), **1 read written**
> (frame 7738, distinct=78270, world entry). The written capture bound transiently
> (`[mdbind]` frame 7800 `origin=capture_full (1280x720) full_fresh=true`), the stamp aged
> out after CAP_FRESH_FRAMES and SHOWDEPTH fell back to the live 640x360 field (frames
> 8040-8400 `origin=capture (640x360)`; capstats distinct 27874->41027->40183->40864 changing
> per window; s69_T2 a detailed live depth view, s69_T1 the mostly-cleared full-res view).
> **The phase-shift hypothesis is falsified:** the outer callback's GPU work does not move
> the inner probe into the written window at steady framerate. Combined with s66 (bind
> moment 0/1240), s67 (unbind 2/2466), s68 (Present 0/120, clear census 2 hits, ecl=0),
> every observation-moment topology inside hook-visible scope has now been tested and the
> engine's scene clear/draw never traverses a hooked context. **Recommendation:** approach 3
> (engine submission path: Ghidra on the renderer's context usage, or a non-vtable hook
> strategy) is the only remaining route to fresh full-res 720p and needs explicit go-ahead;
> otherwise the 640x360 live field remains the honest SHOWDEPTH source.

> **2026-12-11 — Phase-1 topology verdict (goal run): the two-image answer is (A), different
> context objects, with chained hooks where the hook sets overlap. Traced from
> `evidence/proxy_s57_s58_combined.log` + the s57/s58 root-cause entry below; no new game run.**
> - The d3d11 image loaded first (first export call `D3D11CreateDevice`), hooked the immediate
>   context at device creation (t=…456599) and observation-hooked **10+ contexts** — every
>   context of every device created through its export. The dxgi image loaded via
>   `CreateDXGIFactory1`, hooked factory slot 10 + device 0x8e15c4c's device slots, and
>   observation-hooked a **subset** (0x8ff2f48 at t=…461897, 5.3 s later; then 0x24ffca30,
>   0x253b60a0, 0x2524d8f0…). Contexts the dxgi image never discovered were observed only by
>   the d3d11 image — genuinely different frame moments, not just different install times.
> - Where both hook sets overlapped (0x8ff2f48) the hooks **chained**: dxgi's
>   `hook obs OMSetRenderTargets slot=33 … old=0x74f75470` — the saved old is the d3d11
>   image's thunk, not native (native was 0x6feb46f0). One call fired dxgi callback (outer) →
>   d3d11 callback (inner) → native: **two observations per call, microseconds apart.**
> - Steady-state divergence in the same log: both images `[snap]`shotted src=0x48ae78a4
>   1280x720 within the same millisecond on shared contexts, yet the d3d11 image kept
>   re-capturing (`[mdcap]` every ~200 ms, frame counter frozen at 0) while the dxgi image's
>   own captures stopped after frames 4942–5038 and it switched to `[peerdepth]` handoff
>   (frames 5040/5160/5280…). The verdict split (Some(true) vs Some(false)) is the
>   second-observation-moment effect.
> - Merge dedup mechanism confirmed in code: `hook_slot` returns "already hooked … skipping"
>   on a second hook of the same slot and `ensure_obs_hooks` dedups per context (OBS_SEEN), so
>   the merged image has **one** callback per OMSetRenderTargets call. The peer-handoff code
>   survives (`cfg.rs` OFF_PEER_CAPTEX words; `taa.rs` publish at capture, copy at the marker
>   block) but its premise comment ("this image's OM hook is the one that fires while scene
>   depth is still written", taa.rs:995–997) is stale — there is no second moment anymore.
> - **Tension with s66–s68 and the Phase-2 hypothesis.** s58 measured fresh 1280x720 in-run
>   (8/8 `[xchk]` AGREE, distinct ~153k), yet s66/s67/s68 found no written full-res content at
>   any moment at steady 48–60 fps in the merged build. Reconciliation hypothesis (untested):
>   the two-image architecture's own probe load (two probe/CopyResource/readback chains per
>   call, plus xchk readbacks) created frame hitches that reshuffled the GPU interleave so the
>   written window became catchable (s67 already showed hitch-time catches). If the phase
>   shift came from the chained double work rather than install order, restoring **two chained
>   observation thunks with independent probe/copy sequences** inside the merged image is the
>   faithful reproduction; if s67/s68's observability gap dominates regardless, the stop rule
>   applies and approach 3 (engine submission path) is the recommendation.

> **2026-12-11 update — SHOWDEPTH stale-depth regression: root cause and fix
> (peer-capture handoff).** Symptom: the SHOWDEPTH depth view stayed byte-identical
> across substantial camera movement.
> **Root cause (traced, not hypothesized; log `evidence/proxy_s57_s58_combined.log`):**
> the two proxy images hook *different* context objects and their `OMSetRenderTargets`
> hooks fire at different points in the frame. The d3d11 image's hook fires while scene
> depth is still written (content verdict `Some(true)` → per-frame re-capture works);
> the dxgi image's hook — the one that runs the resolve and binds depth — fires *after*
> the engine's second depth clear (verdict `Some(false)` → capture skipped), so marker
> mode bound a frozen one-shot `CAPTURE_SRV` from world entry. The live attachment reads
> cleared at Present, so dxgi had no fresh source of its own.
> **Fix (marker-gated only):** peer-capture handoff through `Local\FC3TAA_Cfg`. The d3d11
> image's `capture_depth` publishes its captured texture pointer and dims (word layout:
> CAPTEX u64 @128, CAPW @136, CAPH @140, PID @144; the pid guard kills stale pointers
> from previous runs). The dxgi image's `on_present` marker block does
> `CopyResource(own, peer)` before binding. Normal resolves never take this path, and
> `DEPTH_SRV` is untouched outside marker mode.
> **A–E trace tags (kept, rate-limited):** `[mdbind]` (bound identity + origin),
> `[mdsnap]`, `[mdcap]`, `[capstats]`, `[caprb]`/`[livedepth]`, `[mdverdict]`,
> `[mdcapall]`, `[xchk]` (back-to-back source-vs-capture readback, first 8 captures per
> image), `[peerdepth]`.
> **Verified** (build md5 `d22c5bc42b263e2c3ff8a20882c36c8d`, deployed to all five DLL
> locations): run s58 — 8/8 `[xchk] 1280x720 … AGREE` in the marker window
> (src=0x40892264, cap=0x40891b24; distinct e.g. 109308 vs 109308, dominant 49206/184320
> vs 49206/184320 — non-uniform, matching); peer chain dxgi `peer=0x40891b24 ->
> own=0x408911e4`, `[mdbind] origin=capture` (the bound SRV 0x40be918c wraps the own
> texture — SRV and texture pointers necessarily differ); `[capstats]` distinct ~153k
> and changing per window; `evidence/s58_T1/T2.png` show different geometry (gazebo vs
> canopy) after walking. Earlier s56/s57 runs: capture contents changing per window,
> screenshots tracking the scene, normal render intact with SHOWDEPTH OFF.
> **Still open (out of scope for this fix):** history-accumulation quality — spatial
> registration, temporal stability, softening (history blend vs resolution scaling),
> and rejection consistency with actual scene depth. Do not assume a single root cause.

> **2026-12-10 doc merge — this is the single living doc.** The older narrative docs are
> archived in `research/docs/` (current state does not depend on them): `TAA_MOD_NOTES.md`
> (session log 8–48), `TAA_AUDIT.md` (audit — its live §10 short version is summarized
> below), `FXAA_FINDINGS.md` (completed FXAA investigation), `REVERSE-TIPS.md` (RE
> methodology). Two RE ground-truth references stay living and are cited throughout:
> `GHIDRA_FINDINGS.md` (binary RE) and `INPUT_INVENTORY.md` (input automation).

> **2026-12-10 update — stale smoketest.exe gave a false PASS; canonical path logged.**
> `smoketest_bin\smoketest.exe` had been sitting as a pre-workspace-migration build
> (mtime 2026-12-10 00:55). Run directly, it printed the pre-fix PASS text
> ("DXVK -> Vulkan"; source and the binary's own string table say "native D3D11")
> and its log check echoed hits from *previous* runs — a PASS verifying nothing
> about the run that printed it. **Not** an ACL/Defender/policy issue: the proxy
> wrote `logs/proxy.log` correctly throughout (full hook chain, current timestamps).
> Fix: all smoketest exes deleted, `cargo clean -p fc3-tools`, rebuilt from current
> source, and **`smoketest_bin\smoketest.exe` is the single canonical runtime
> location** (md5 `bd41c761493b17401f58b18831d47046` at deploy time);
> `run_tests.ps1 -Part smoke` now deploys the fresh build there with an md5 check
> every run, so a stale copy cannot shadow it. Verified fresh: "native D3D11" PASS,
> 11 log hits all from that run, Present#1-4 hr=0x0, exit 0. Watch item: the
> stale-exe run showed an intermittent TLS-destruction panic on an unnamed proxy
> thread at process exit (`cannot access a Thread Local Storage value during or
> after destruction`); it did not reproduce on the fresh run — a teardown race,
> not a deterministic break.

> **2026-12-09 update — DXVK REMOVED; the mod runs on native Windows D3D11.**
> Branch `remove-dxvk`. The proxy (`taaproxy`, deployed as `d3d11.dll` + `dxgi.dll`) now
> resolves and forwards to the **native system DLLs by full path**
> (`C:\WINDOWS\SysWOW64\d3d11.dll` / `dxgi.dll`; WOW64 reports these as System32 paths
> in the log — that is the native 32-bit DLL, not a misresolution; loading by name would
> re-enter the proxy). All DXVK is gone: `dxvk_d3d11.dll` / `dxvk_dxgi.dll` deleted from
> the game bin and `smoketest_bin/`, `dxvk-3.2/` deleted from the repo, `dxvk.conf`
> `git rm`'d, stale DXVK logs removed from the game bin, `DXVK_CONFIG_FILE` gone from
> `tools/launch_game.ps1`. `rg -i dxvk taaproxy/src tools/` returns zero hits.
>
> **Native strictness that the old chain tolerated and native does not** (both verified
> against the SDK headers and by matrix probe, `tools/sc_matrix.rs`):
> - `DXGI_USAGE_RENDER_TARGET_OUTPUT = 0x20`, not `0x2` (dxgi.h:169). The smoketest's
>   `usage=2` was never a valid usage bit; native `CreateSwapChain` answered
>   `E_INVALIDARG` for every combo with it and succeeded with `0x20`/`0x60`. The game's
>   own desc carries `0x60` (RT_OUTPUT|BACK_BUFFER).
> - `DXGI_MODE_DESC` puts **Format before ScanlineOrdering/Scaling** (dxgitype.h:83-91).
>   The old layout (`scanline, scaling, format`) made the proxy's legacy→DESC1 fallback
>   read `format=0`; fixed in `lib.rs` (`LegacyModeDesc`).
> - `D3D11CreateDevice` DriverType: `1` = HARDWARE, `2` = REFERENCE (the smoketest had
>   it backwards).
>
> **Verified:** clean rebuild md5 `9e1880080b66d924043bf9ae4cf2c2ab` on all four copies;
> `SMOKE TEST PASS` against native (`factory->CreateSwapChain->Present` hook chain,
> 4 presents hr=0x0); in-game run on native — resolve running (`resolve #1200+`),
> camera decode active, **zero panics**, ImGui HUD over the rendered scene
> (`evidence/native_ingame_hud.png`).
>
> **Launch recipe that actually works** (the earlier "game exits after 4 s" mystery was
> never a native-D3D11 problem — it was launchers plus a Ubisoft password gate):
> 1. Steam running and logged in (`C:\Program Files (x86)\Steam\steam.exe` auto-logins).
> 2. Ubisoft Connect running and logged in (`upc.exe`; if it shows "re-enter your
>    password", the operator must type it — injected input does not register).
> 3. `pwsh -NoProfile -File tools/launch_game.ps1`. `logs/proxy.log` only appears once
>    the game reaches D3D11 init; do not conclude failure earlier.
> **2026-12-08 update — Ghidra session COMPLETE.** Targeted RE of `FC3_d3d11.dll`
> finished (Ghidra 12.2 headless, project `C:\vibedev\ghidra_fc3\fc3`; phases A–F).
> Full results, verified-vs-inferred marks, and the Q1–Q4 answers are in
> **`GHIDRA_FINDINGS.md`**. Headlines:
> - **Q3 settled — the game never jitters.** AA is spatial FXAA only
>   (`CAARendererParameterProvider`); previous-frame matrices feed **motion blur**,
>   not TAA; no temporal/jitter parameter surface exists. The proxy's `Unmap` patch
>   is the only jitter source — no double-application risk.
> - **Q1 largely settled — the camera CB is the `CViewportShaderParameterProvider`
>   block** (constructor `FUN_11a20f80`, registration `FUN_101aa240`), which holds
>   `ViewProjectionMatrix`@0x090, `ViewRotProjectionMatrix`@0x220, the camera basis
>   vectors, **and `CullingViewProjectionMatrix`@0x740** in one ~2 KB block. The
>   proxy's 896-byte CB is a packed upload subset. The exact `Map`/`UpdateSubresource`/
>   `VSSetConstantBuffers` site is **not statically traceable** (all D3D11 calls are
>   COM vtable invocations; the only direct imports are `D3D11CreateDevice` +
>   `CreateDXGIFactory1`).
> - **Q2/Q4 construction & depth-clear chains are not xref-traceable** for the same
>   reason; the runtime proxy is the instrument for those.
> - **Three-cameras (§4) explained:** scene VP + culling VP (+ a Direct variant and a
>   water/reflection provider) exist by design. The "widest runtime FOV (102.4°) is
>   almost certainly the culling camera" reading from this update was **tested in
>   session 42 and is wrong** — the projection that tracks `FOVScaleFactor` is the
>   scene camera, and it is the one the proxy already publishes (§4, item 2 below).
>   Camera selection is settled; do not select by FOV.

> **2026-12-08 update — diagnostics HUD shipped, and its input leak root-caused.**
> `taaproxy/src/hud.rs` + `taaproxy/src/hooks.rs` render a Dear ImGui overlay in the
> dxgi.dll image over the resolved back buffer; **F10** opens and closes it (F9 still
> toggles the resolve during migration). The old F10 dump-marker behaviour is gone —
> those actions are HUD buttons now, with `FC3_TAA_DUMPARM_MS` left as the unattended
> equivalent.
>
> **The input leak is not fixable at the window procedure, and that is now proven.**
> The HUD swallowed 736 of 774 mouse messages and the player still walked and still
> turned the camera. `GHIDRA_FINDINGS.md` §9i shows why: `FC3_d3d11.dll` imports **no
> `GetAsyncKeyState` and no RawInput at all**. Keyboard arrives through a buffered
> `IDirectInputDevice8::GetDeviceData` (20-byte `DIDEVICEOBJECTDATA` records × 256) and
> the mouse through a per-frame `GetCursorPos` + `ScreenToClient` poll. DirectInput's
> ring is filled by the raw-input path, so the bytes exist before the game's pump
> dispatches anything — swallowing a message downstream of that cannot retract them.
>
> Fix: **low-level hooks** (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`) on a dedicated pumping
> thread. Returning 1 discards the event from the system, so it reaches neither the
> queue nor DirectInput nor the cursor poll. Because the HUD needs the input too, each
> captured event is translated into the window message the WndProc would have seen and
> pushed onto the existing queue — suppression and capture are one decision. F10 is
> deliberately passed through, since the marker thread closes the HUD by polling it.
>
> **FAILED IN GAME — do not re-enable as written.** The smoke test could not catch any
> of this, because it has no real keyboard or mouse. The first in-game run produced
> `suppressed_key=0 suppressed_mouse=4456 swallowed=0` and left the operator unable to
> use the desktop; the game process had to be killed to release the hooks.
>
> - `suppressed_key=0` — the keyboard hook suppressed **nothing**. The foreground gate
>   (`GetForegroundWindow() != game hwnd` → pass through) let every key through, so the
>   keyboard leak was never actually addressed.
> - `suppressed_mouse=4456` with `swallowed=0` — the mouse hook suppressed the moves at
>   LL level. **Suppressing a move stops the hardware cursor moving**, so the positions
>   fed to ImGui never changed and the overlay's cursor stuck. This was flagged as
>   unverified before shipping and shipped anyway.
>
> The hooks have been **removed outright** (`taaproxy/src/hooks.rs` deleted), not merely
> gated — dead code that can lock a desktop is worse than no code. Current build
> `9809b7e6` on all five paths: `SMOKE TEST PASS`, HUD draws, zero panics.
>
> **Open design problem, for anyone who revisits this.** LL mouse suppression cannot both
> freeze the pointer and feed ImGui a moving cursor; those are the same event. A workable
> design has to pick which side wins, and must never suppress Alt+Tab / Ctrl+Alt+Del / Win.
>
> **Replaced by a code patch instead** (`taaproxy/src/gamepatch.rs`). While the HUD is
> open it replaces the prologue of `FUN_1160e140` — FC3's keyboard reader — with `ret 4`,
> and puts the original bytes back on teardown. Both facts that make this safe were read
> out of Ghidra first: the function's image base is `0x10000000`, so `FUN_1160e140` is
> file RVA `0x160e140` (using the Ghidra address as an RVA lands outside the image and
> faults on the first write), and both of the function's returns are `ret 4`, so a bare
> `ret` would leak four bytes of stack per call. **Keyboard only — the mouse still
> leaks**, deliberately: the mouse reader's deltas are not reset when its cursor poll is
> skipped, so stubbing it risks a camera that drifts rather than stopping.

---

## 1. The one-sentence version

**Temporal accumulation is not happening.** The resolve runs every frame, its camera is fresh, its
jitter patch lands, and its draw reaches the screen — but the history sample returns the *current*
frame, so the output is the current frame verbatim and the jitter it injected is never cancelled.
Everything upstream of that one link is verified working (see §2d); the history feedback loop is
the single remaining break.

### 2d. History does not feed (session 43, three independent measurements)

The mode-3 history-feedback pulse (`FC3_TAA_SHOWDEPTH=3`) was measured properly this time, with a
single-process capture loop running faster than the pulse period. Results are unambiguous:

| measurement | result |
|---|---|
| 220 captures in 4.0 s, `w=0.9` | pulses at captures 2/31/60/88/118/147/175/204 — every 45 game frames, exactly `PULSE_PERIOD`. **Every other frame is pure scene, zero magenta residue.** No decay. |
| same, `w=1.0` | output *is* history (`lerp(cur,hist,1)=hist`). Screen still shows the **live current view** during a pan. If history fed, `w=1.0` is a pure feedback loop and would freeze. |
| hard pan during capture, `w=0.9` | no ghosting, no trail. With identical-UV history sampling at `w=0.9` a feeding history would smear the whole frame. |

At `w=0.9` a pulse would leave `0.1*cur + 0.9*magenta` next frame; magenta should persist ~45 frames
(~0.5 s, ~28 captures at 55 captures/s). It persists **~1.5 frames**.

`-Rb 1` with `FC3_TAA_RBFRAMES` spread over the in-world window confirms it at the byte level: on
the pulse frame `resolved` reads `(255,0,255)` while `hist` reads the scene, and on every other
sampled frame `in` == `resolved` == `hist` == `back` with identical means *and* maxima.

**Ruled out by direct measurement, do not re-investigate:**

- Resource aliasing — `[ident] render_tex != hist_tex`, `hist_tex != src_tex`, all four distinct.
- SRV binding — `[trace] PS slots after bind … bound=(1,1,1)`, and `hist_srv` alternates between
  the two parity slots frame to frame, so the ping-pong binding is live.
- Ping-pong parity — `HIST_INDEX` advances once per resolve; presents and resolves are 1:1
  (`present #28560` vs `resolve #28500`), so the pass is not running twice per frame.
- Cbuffer layout — `TaaParams` matches the HLSL member order exactly, and `gResolve.z` demonstrably
  lands (all SHOWDEPTH modes render), so `gResolve.x` cannot be landing alone as zero.
- Draw state — `state readback … rt=(matches)`, shaders/vp/scissor all match, `Draw(3,0)` returns.
- Stale bytecode — `.cso` (11:51) predates the deployed DLL (17:06), so `include_bytes!` embedded
  the current shader.
- `history_weight` — the log prints `history_w=0.9`/`1` from the same variable assigned to
  `p.resolve[0]`.

**Still unknown:** why the history texture's contents equal the current frame. Two candidates remain,
and they are *not* distinguishable by any existing instrument:

1. `ClearRenderTargetView` (`CTX_CLEAR_RT`, slot 50) has never been verified. `clear_history()`
   logging "history buffers cleared" only proves the function ran past its null-`CTX` guard, not
   that the clear happened. If the history textures were never cleared, DXVK may be handing back
   VRAM that aliases memory the game previously rendered into — which would read as the current
   frame and is self-consistent forever.
2. An RT-write → SRV-read transition the driver is not resolving, so the sample returns stale data.

**Next instrument, and it is the only one worth building:** a difference visualisation —
`SHOWDEPTH=6` returning `abs(cur.rgb - hist.rgb)` amplified. Black means the two are byte-identical;
structure means they differ and localises where. Pair it with a verified `ClearRenderTargetView`
(so the history is provably zeroed at startup) and re-run the pulse test: a correctly cleared
history plus a feeding loop makes `w=1.0` freeze the screen, which is impossible to miss.

---

## 2. The blocker, precisely

Two distinct symptoms, and the second one is new and unresolved.

### 2a. OBSOLETE — the mod now has a visible effect (session 42)

> **Superseded.** The A/B probe below found *no* difference between on and off, and the user
> confirmed it by eye. That measurement is no longer true. With the session-41 fixes in place —
> `patch=ok` was **0 in every previous run** (the jitter never reached the camera CB because
> `camera_shape_hint` carried the same exact-equality bug) and the camera was stale — the user now
> sees **distant mountains jitter, and F9 toggles that jitter**. So the jitter patch is live and
> the resolve is *not* cancelling it.
>
> **The question this replaces:** why does the resolve fail to cancel a jitter it is itself
> applying? Leading hypothesis: depth rejection (`FC3_TAA_DT`, default 0.2) rejects every sample,
> so the resolve falls back to the current frame — which is rendered with our jittered projection,
> i.e. exactly the raw jitter being seen. Second hypothesis: the reprojection is misplaced.
> Single-variable test: `-Dt 100` disables rejection; jitter→smear means the reprojection runs and
> was being blocked, jitter→unchanged means the resolve is not contributing at all.

### 2a (historical). The resolve was a visual no-op (verified, two instruments)

`tools/probes/ab_probe.py`, 10 interleaved on/off cycles, crop 460×270 at (690,390):

| comparison | median \|diff\| | n |
|---|---|---|
| same state (on-vs-on, off-vs-off) | **6.4425** | 20 |
| opposite state (on-vs-off) | **5.9936** | 25 |

The difference *between* conditions is smaller than the drift *within* one condition. Mean
luminance matches to three decimals (ON 120.449 / OFF 120.428). The user confirmed it by eye
across several F9 presses: *"no difference only a small hitch"*.

The toggle is **verified working** — the resolve counter froze at `#16200` across 6 s while
paused. Do not re-test the toggle.

### 2b. Camera acquisition did not start at all in the latest run (NEW, unresolved)

Latest run, game PID 6440, build `be76f2b8f010504b278906e14ccd07aa`, log `logs/proxy.log`:

```
taa: cam #45000 none (watch=true section=ok valid=0 decodes=0 rejects=24941214)
     camframe=none/none (cur/prev) patch=ok:0 skip=181
```

* The game **is** in-world — confirmed visually: HUD, minimap, 120 FPS, 720 draw calls, 57
  render passes (`evidence/game_now.png`).
* `decodes=0` and `valid=0` for the **entire** run. No camera was ever published.
* `patch=ok:0` — the jitter patch never found a camera-shaped buffer either.
* This contradicts earlier runs where the camera was live over 20 100 frames.

**So the very first thing a fresh session must establish is whether camera acquisition is
flaky-per-run, or whether something regressed.** It is not known which. The two hypotheses have
different implications and should not be merged.

### 2c. A live lead inside 2b

946 rejects on **896-byte** buffers. 896 bytes *is* the camera buffer size (see §4). Seven of them
share a suspicious signature:

```
len=896 type=4 why=pos_w pos_w=1.0006787 f3=0 f7=0 f15=1 f11=-7.384571  m00=0.017510
len=896 type=4 why=pos_w pos_w=1.0006787 f3=0 f7=0 f15=1 f11=-21.997692 m00=0.052434
len=896 type=4 why=pos_w pos_w=1.0006787 f3=0 f7=0 f15=1 f11=-1.367599  m00=0.004380
```

They fail the guard on two counts: `pos_w` is **1.0006787, not exactly 1.0**, and **`f15 == 1`,
not 0**. If those bytes are in fact camera data, the strict equality checks in `decode()` are
wrong for this pass.

**But do not assume that.** The decoded `m00` values (0.004380, 0.017510, 0.052434) are an order
of magnitude smaller than the real camera's (0.804 / 1.303 / 1.569), which is evidence *against*
these being the scene camera. The `f15=1` and tiny `m00` may well mean a genuinely different
structure that merely shares a size. Recorded as a lead, not a finding.

---

## 3. Verified vs. assumed — do not blur this line

| claim | status |
|---|---|
| Camera buffer is 896 bytes; floats 0..15 are `P*R`, floats 152..155 are position | **verified** (decode works, orthonormality passes) |
| Resource → decode → publish → constant buffer is lossless | **verified** (`cb_vs_struct_maxdiff = 0.000e0`, 68/68 samples, `FC3_TAA_CAMPROV=1`, `evidence/s38c_provenance.txt`) |
| The decoded camera responds to player orientation | **strong** (frozen-camera control vs. live run: `pos` constant, `fwd` changing) |
| Camera matrices are correctly paired with adjacent frames | **structural caveat** — adjacency holds, provenance of *source* does not |
| The published camera **is** the camera the scene is rendered with | **NOT established** — this is the open question |
| The jitter reaches the CB the game draws with | **NOT established** — leading hypothesis for 2a |
| Reprojection is geometrically correct in production | **NOT established** |
| The resolved image does not translate | **verified** (0.0000 px on 197/197 pairs, `tools/input/stability.py`) |
| The user's "whole image jitters with TAA on" | **not reproduced** |
| `check_reproject.py` validates the engine camera | **NO** — unit test only; its earlier PASS was vacuous and retracted |
| Sky reprojection works | **unvalidated**, deliberately parked |

---

## 4. The camera buffer layout (the key Ghidra-relevant artifact)

Everything the proxy knows about the camera comes from this. Ghidra work should be judged
against whether it confirms, refutes, or extends it.

Source: `taaproxy/src/camera.rs` header comment and `decode()`.

* **Size 896 bytes.** `MIN_LEN = (POS_IDX + 4) * 4 = 624`, so 896-byte buffers are accepted.
* **Floats 0..15 = `P * R` with no translation in the matrix.** The w column is empty except `m23`.
* **Floats 152..155 = camera position as a point, `w = 1`.**
* Because floats 0..15 are `P*R`, the projection's own entries are read off the data, not
  hardcoded:
  * `row0.head = m00 * R_row0` → `m00 = |row0.head|`
  * `row1.head = m11 * R_row1` → `|m11| = |row1.head|`
  * `row2.head = m22 * R_row2` → `m22 = -(row2.head · row3.head)/|row3.head|²`
  * `row3.head = -R_row2` → `R_row2 = -row3.head`
  * `float 11 = m23` (≈ `-zn` for a distant far plane)
* `m00`/`m11` are row **norms**, so they identify projection scale and are **unchanged by
  rotation**. This is why they are used as a camera identity signature.
* With `zn = 0.1`, `zf = m22*zn/(m22+1)` measures ≈ **7993**. The far plane is finite; `m22`
  only rounds to −1.
* **View axis settled, not guessed:** probing points at ±10 along each decoded row shows rows 0
  and 1 give `w = 0` (image plane), and only row2 at `d = -10` lands inside the frustum. Forward
  is `-R_row2`.
* `decode()` guards: `pos_w == 1.0` exactly, `f[3] == f[7] == f[15] == 0.0`, `|f[11]| < 1.0`,
  plus an orthonormality check.

### The camera-selection problem

One run published **three distinct projections at an identical position**:

```
m00=0.804380  m11=1.430009
m00=1.303225  m11=2.316845
m00=1.569685  m11=2.790552
```

All share `m22=-1.000013`, `m23=-0.100001` and identical `pos`, differing only in `m00`/`m11` —
different FOV or aspect, so **genuinely different cameras**, not one camera measured three ways.
Which one wins is decided by **arrival order**, not by any policy.

This is directly relevant to 2a: the jitter patch offsets whatever `Unmap` hands it, and the
resolve reprojects against whichever camera was published. **If those are two different cameras
out of these three, neither can work**, and no amount of shader fixing helps.

> **2026-12-08 SESSION 42 — CLOSED by experiment, and the Ghidra reading was wrong.** Changing
> `GamerProfile.xml` `FOVScaleFactor` from 100.1 to 0.9975 (73.15) moved one projection from
> `m00=0.804380/m11=1.430009` (fov_x 102.4°) to `m00=1.307650/m11=2.324711` (fov_x 74.8°) — a
> constant 1.023 ratio — while `1.569685/2.790552` (65.0°) did not move. **The projection that
> tracks the FOV setting is the scene camera, and it is the one the proxy already publishes.** The
> 102.4° figure was the user's own FOV setting, not a culling camera. Do **not** select by FOV;
> there is nothing to select. Selection is settled.
>
> **2026-12-08 Ghidra update (superseded above):** the static RE explains all three — the viewport provider holds
> scene VP + culling VP by design (plus a Direct variant and a water/reflection provider), and the
> widest runtime FOV (102.4°) is almost certainly the **culling** camera, not the scene camera.
> See `GHIDRA_FINDINGS.md` §6 for the discrimination and the proxy recommendation (jitter every
> decoded camera CB, or pick by gameplay FOV and exclude the widest).

---

## 5. What the proxy currently does, and its two-image split

Windows loads `d3d11.dll`/`dxgi.dll` from the app directory first, so the single `cdylib` deployed
under **both** names runs **twice, with separate statics**. The split follows the export surface,
not a design choice:

| hook installed by | in image | used for |
|---|---|---|
| `D3D11CreateDevice` (`lib.rs:2548`) → context hooks incl. `Unmap` (slot 15) | **d3d11.dll** | jitter patching (`patch_jitter`, `camera.rs:938`) |
| `CreateDXGIFactory1/2` (`lib.rs:2639`) → `CreateSwapChain` (10), `Present` (8) | **dxgi.dll** | camera acquisition + the resolve |

**The two images meet only through the shared section.** Confirmed in logs: jitter lines are
tagged `[d3d11.dll]`, resolve/camera lines `[dxgi.dll]`. So a successful patch in one image says
*nothing* about the other — this is why `patch=ok:7422` never proved the jitter reached the render.

### Jitter mechanics

* `jitter_px(k)` (`camera.rs`): a hardcoded **2×2 grid at ±0.25 px** — `k % 4` selects one of
  four offsets. **There is no env override for the amplitude.** If a fresh session wants to crank
  it as an experiment, that constant has to be edited.
* The patch writes `row0[j] -= jx * r2[j]`, `row1[j] -= jy * r2[j]`, where `r2 = -R_row2`.
  Sign is **settled, not arbitrary**: `tools/probes/jitter_check.py` measures `-jx` reprojecting to
  3.6e-15 and `+jx` to 2.3e-3 (≈ three pixels of smear at 1280 wide).
* The resolve receives `jitter_cur` from `PresentMatrices`. **`gJitterPrev` stays zero** — the
  shader assumes the offset is already baked into the projection (`taa_resolve.hlsl:218`). So if
  the bake never happens, the shader is compensating for jitter that is not in the image.
* `patch_jitter` gates on a **writable** map type only (`D3D11_MAP_FLAG_DO_NOT_WAIT = 0x100000`
  is OR'd into the type and must be masked off before the check).
* `patch_jitter` is **per-resource, not per-winner**: every camera-shaped writable buffer that
  Unmaps gets the offset, so all three decoded projections are jittered regardless of which one
  `publish()` elects. The winner only decides what the *resolve* reprojects against.

### Camera-selection env gate (`FC3_TAA_CAMSEL`, default off)

`publish()` was last-Unmap-wins, so with three distinct projections at one position the winner was
decided by arrival order. With `FC3_TAA_CAMSEL=1`, `note()` publishes **only** resources the driver
bound to a hooked shader stage (`crate::res_bound_at_stage`, backed by the `CB_SEEN` set filled
from the VSSet/PSSetConstantBuffers hooks). Off (unset or `0`) the behaviour is exactly as before.
Log lines added: `cam: camsel skip res=… (never bound to a hooked stage)` — one per distinct
unbound buffer — and `cam: camsel frame N decoded M camera(s), published none — the scene camera
may not be bound to a hooked stage`, at most three times per run.

### One piece of evidence that jitter *does* reach rendering buffers

With an older, looser guard (floats 12..14 merely non-zero), the user observed **shadows
flickering** and geometry stretching into slivers. Tightening the guard to the full camera decode
made it stop. So `Unmap` on this path *does* carry matrices that affect rendering — including
shadow passes. What is unproven is whether the **scene** camera is among them.

---

## 6. Closed leads — do not redo these

Each of these cost real effort and returned a negative. Re-deriving them is the main way to lose
a session.

* **CPU-side camera recovery via buffer-content scanning.** Multiple investigations excluded
  the suspected upload paths. Do not scan more engine resources.
* **Searching for a full view matrix structurally.** The game never stores one — that is *why*
  every structural search missed it. It stores `P*R` plus a position.
* **Signature hunting as a first tactic.** Earlier byte-signature searches failed. Start from
  imports and cross-references instead. (The two Cheat Engine signatures are a *separate*, cheap
  lead — see §8.)
* **Tuning the resolve shader.** No sky reprojection, no Halton, no rejection thresholds, no
  sharpening until the camera identity is settled. There is nothing visible to reconstruct.
* **Adding diagnostic machinery** that does not answer a specific question. The infrastructure is
  already large: two DLL images, many hooks, shared camera state, GPU history, depth capture,
  diagnostic readbacks, a custom HLSL compile step, a custom deploy process.
* **`mode=off` in the `taa: resolve` line does NOT mean TAA is disabled.** It is `diag_mode()`
  (`taa.rs:1119`) returning `"off"` for no *diagnostic isolation shader* — the real resolve runs.
  `mode=FULL` is the `enabled()` log line. This has already sent work down a wrong path once.
* **Injected keyboard input does not move the camera.** An injected `W` left `pos` and `fwd`
  identical across cam #93600→#94500. Camera motion for testing requires a human.

---

## 7. The four Ghidra questions

Do not try to understand Dunia. Answer these four and stop.

| # | question | evidence that closes it |
|---|---|---|
| **Q1** | Which buffer holds the camera matrices, and which shader stages consume it? | The upload call site, the buffer identity, and the `VSSetConstantBuffers`/`PSSetConstantBuffers` binding that follows it |
| **Q2** | Where is the main camera matrix constructed? | Function and call chain from camera state to the uploaded bytes |
| **Q3** | Is projection jitter applied anywhere in the game, and where? | Exact code location — **or proof that it is not applied at all** |
| **Q4** | Which resource is main scene depth, and when is it cleared? | Creation, binding, and the clear call chain |

**Start with Q1, the constant-buffer upload.** Not the projection matrix, not depth. If Q1 lands,
camera selection (the three-cameras problem in §4), the candidate heuristics, and the jitter
injection point may all resolve at once.

**Q3 is the one that would most directly kill or confirm hypothesis 2a.** If the game applies no
jitter itself, then the proxy's `Unmap` patch is the only source of subpixel offset, and the
question becomes purely "did it land on the scene CB". If the game *does* jitter, the proxy may be
double-applying or fighting it.

### Method — structural, not signature-based

1. Identify imported D3D11 functions and their callers.
2. Find buffer creation and upload paths (`Map`/`Unmap`, `UpdateSubresource`).
3. Trace callers backwards into engine code.
4. Identify matrix operations and camera-like data structures.
5. **Confirm each static finding against the running proxy.**

Record per finding: module, RVA, Ghidra label, relevant pseudocode, **verified vs. inferred**, and
how to test it in the existing proxy.

### Explicitly out of scope

Reverse-engineering all of Dunia; reconstructing every camera type; hunting the game's original
TAA implementation if one exists; rewriting the proxy around a guessed engine interface;
abandoning the D3D11 instrumentation.

**The two approaches complement each other.** Ghidra says what the game *intends*; the proxy says
what *actually* happens at runtime (real matrices, bindings, depth contents, frame timing). The
proxy is an excellent instrument for validating Ghidra findings — use it.

### Tools and targets

* Ghidra: `X:\Ghidra\ghidra_12.2_PUBLIC_20261016\ghidra_12.2_PUBLIC`
* Modules in `Y:\SteamLibrary\steamapps\common\Far Cry 3\bin`:

| module | size | note |
|---|---|---|
| `FC3.dll` | 40.7 MB | engine — camera state, matrix math |
| `FC3_d3d11.dll` | 40.8 MB | **the game's DX11 wrapper — most likely home of the CB upload** |
| `farcry3_d3d11.exe` | 204 KB | the DX11 launcher exe |
| `farcry3.exe` | 204 KB | the DX9 launcher exe (game supports DX9 and DX11) |
| `d3d11.dll`, `dxgi.dll` | 412 KB each | **ours** — the proxy (`taaproxy.dll`, i686); forwards to the native system DLLs |

All are **32-bit**; the proxy targets `i686-pc-windows-msvc`.

---

## 8. One cheap lead that is not Ghidra

Two Cheat Engine signatures for Far Cry 3 were found by someone who investigated this exact game,
and they reportedly capture a camera object directly inside `FC3_d3d11.dll`:

```
F3 0F 10 40 10 F3 0F 11 85 48
F3 0F 10 4F 28 F3 0F 10 46
```

Cheap to validate, and a much better lead than another buffer scan:

1. Scan `FC3_d3d11.dll`; confirm both match, that each is unique or all matches are documented,
   that addresses are in executable sections, and that surrounding disassembly matches.
2. **Establish execution frequency** — menu, gameplay, sustained camera movement. Do they run
   continuously, or only when a screenshot is requested? This is the important experiment.
3. If they execute during gameplay, inspect the captured pointer and its fields. Move the camera
   substantially and check the values change appropriately. A pointer is not automatically a
   usable view matrix.
4. Even if it yields position and FOV only, that is a concrete object to work with.

Note this overlaps Q1/Q2 — the signatures may point straight at the same upload site.

---

## 9. Repro recipes

### Build (mandatory `cargo clean` — the `.cso` is `include_bytes!`)

```bash
cd /c/vibedev/fc3_taa/taaproxy && cargo clean && cargo build --release --target i686-pc-windows-msvc
cd /c/vibedev/fc3_taa && SRC=taaproxy/target/i686-pc-windows-msvc/release/taaproxy.dll
for d in smoketest_bin/d3d11.dll smoketest_bin/dxgi.dll \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll" \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"; do cp -f "$SRC" "$d"; done
md5sum <all five> | awk '{print $1}' | sort -u    # exactly ONE hash, and it must DIFFER from the last build
cd smoketest_bin && FC3_TAA=1 FC3_TAA_VERBOSE=1 ./smoketest.exe   # expect SMOKE TEST PASS
```



The state word lives at shared-section offset **132** (`OFF_STATE`, plus `OFF_PAUSE_SEEN`
at 136) -- free space between `OFF_TAA_OFF` (128) and `OFF_DSV` (200), written by
`taaproxy/src/gamestate.rs` every 30th Present. See INPUT_INVENTORY.md, section "The proxy
publishes the state too".

**Always build clean, never trust a binary's age, verify the md5 differs from the previous build,
and deploy to every name the DLL is loaded as.**

### Launch

The script's only switches are `Exe`, `WorkDir`, `NoHooks`, `SkipHooks`, `DumpArmMs` — every
other diagnostic is a HUD widget (F10). The resolve starts **disabled**; arm it after launch
via the HUD's "Enable resolve" checkbox, or from outside by setting the FLAGS_A bits in the
shared section (see the 2026-12-09 update at the top). Steam and Ubisoft Connect must be
running and logged in first.

```bash
cd /c/vibedev/fc3_taa
mv logs/proxy.log logs/proxy_sNN.log     # proxy.log appends across runs
pwsh -NoProfile -File tools/launch_game.ps1
```

### Navigate into the world (works unattended, ~90 s after launch)

```bash
./harness/.venv/Scripts/python.exe tools/ui_click.py <PID> 707 292 --settle 600          # STORY
./harness/.venv/Scripts/python.exe tools/ui_click.py <PID> 0 0 --key 0x0D --mode sendinput --settle 800   # Enter, twice
```

The menu is flaky — press twice. `Enter` works if the window is focused.
Desktop scaling is **100%**, so screen px == render px (1280×720).

`logs/proxy.log` **appends across runs** — rotate with `mv logs/proxy.log logs/proxy_sNN.log`
before launching.

---

## 10. Constraints in force

* `data_win32/` and saves are **read-only**. **Never start a new game** — NEW GAME is visible on
  the CONTINUE menu.
* No `winapi` crate — hand-declared `extern "system"`.
* The crate is a `cdylib` (+ `rlib` since session 52). Tests run via `tools/run_tests.ps1`
  (`cargo test --target i686-pc-windows-msvc`; plain host `cargo test` fails by design) plus
  the smoketest tier — see §17–§19.
* `WebSearch` is broken (403). `FetchURL` works.
* No `objdump`, `dumpbin`, `strings`, or `bc` available.
* **Never `rm -rf`** — trips the user's harness.

* `evidence/` and `logs/` are gitignored by design.
* Keep disk bounded — the user warned against writing tens of GB to the NVMe.
* **No subagents** (llama.cpp KV-cache contention).
* `F10` needs a real keypress (`GetAsyncKeyState` ignores injected ones). The **F9** toggle is
  scriptable via `tools/taa_toggle.py`, so that limitation does not apply to it.

---

## 11. Immediate next steps, in order

0. **ROOT CAUSE OF THE STALE CAMERA — FOUND AND FIXED (session 41).** `decode()` required
   `f[155] != 1.0` *exactly*. That float is **not** a `w` component: floats 152..154 are the
   camera position (verified against the decoded `pos` to the decimal) and 155 is a field that
   changes every sample (~1.0859). The exact test rejected the real per-frame camera 6.3M times
   and passed only when that field coincidentally equalled 1.0. `FC3_TAA_POSW` (default `0` =
   unchanged) relaxes it; at `0.25`, `decodes` went 15,933 → 1,464,711 and `pubframe` tracked `nxt`
   every frame, with the camera following the driven player. `camera_shape_hint()` had the same
   exact test, so the jitter patch never applied to the camera either (`patch=ok:0`) — fixed to
   match, **not yet runtime-verified**. **Still open:** camera upload is intermittent per run —
   one run uploaded every frame, two others uploaded nothing (`decodes=0`, rejects dominated by an
   unwritten zero-position buffer). A second cause exists and is unidentified.
1. **§2b is answered, and the answer is worse than "flaky".** A confirmed in-world run (walked
   around, F9 pressed) produced `decodes=20328` — acquisition works — but **every decode happened
   in a single 1.1 s burst ~41 s after launch, at scene init, and never again** through ~60 s of
   gameplay, while `rejects` climbed to 5.15M. `pubframe=57` stayed frozen while `nxt` reached
   4013, and the camera `pos` never changed once in the whole log: the resolve reprojected against
   a 4000-frame-old camera for ~98% of the run. **That alone explains §2a's no-op**, whatever the
   camera's identity is. Next run must answer *why in-world uploads stop decoding*: the recurring
   reject log (session 40b) is the instrument, and the lead it targets is two 896-byte buffers
   rejected mid-gameplay with camera-shaped content failing `pos_w=1.0698775`.
2. **CLOSED — camera selection is settled, do not run this.** The `FOVScaleFactor` experiment
   (session 42) showed the projection the proxy already publishes moves 1:1 with the user's FOV
   setting, so it *is* the main scene camera; §6's "widest FOV = culling camera" was wrong. Note
   `patch_jitter` patches **four** camera-shaped buffers per frame (measured: 1200 patches per 300
   resolves, identical in five separate runs), so the resolve reprojects against one of four that
   all moved — worth revisiting only if the history fix does not resolve the jitter.
2b. **Run the gated camera-selection experiment (`FC3_TAA_CAMSEL=1`, built 2026-12-08).** The
   static RE shows the engine uploads scene VP + culling VP (+ Direct/water variants) by design.
   Jitter already covers *every* decoded camera CB (`patch_jitter` is per-resource, not per-winner),
   so the only open question is **which camera the resolve reprojects against**.
   `FC3_TAA_CAMSEL=1` restricts `publish()` to cameras the driver actually bound to a hooked
   shader stage (`res_bound_at_stage`, i.e. the
   `CB_SEEN` set from the VSSet/PSSetConstantBuffers hooks) instead of last-Unmap-wins, logs one
   skip line per distinct never-bound buffer, counts decodes per resource, and warns if a frame
   decoded cameras but published none. **Default off; unset = previous behaviour unchanged.**
   Not runtime-verified — it is gated behind §2b (`decodes>0`) and the scene camera may not be in
   `CB_SEEN` at all, which the warning is there to catch. Do not add a "highest decode count"
   tiebreak until the log shows more than one bound candidate.
3. **CURRENT PRIORITY — the history feedback loop (§2d).** Everything else is verified working;
   this is the one link that is not. Build `SHOWDEPTH=6` (`abs(cur-hist)` amplified), verify that
   `ClearRenderTargetView` really clears, then re-run the mode-3 pulse: with a provably cleared
   history and a feeding loop, `w=1.0` freezes the screen and there is no way to miss it. Do not
   add any other diagnostic until that answers.
4. Only once camera identity is settled: revisit sky reprojection and the Halton sequence. Both
   are parked.

> Ghidra Q1–Q4 are answered in **GHIDRA_FINDINGS.md** (§5). Q2 (matrix construction) and Q4
> (depth creation/clear chain) are **not statically traceable** — all D3D11 calls are COM vtable
> invocations and the fill function is reached via the provider object, not the block global — so
> the runtime proxy remains the instrument for those. Do not re-attempt static xref tracing of the
> upload/fill path; it is a verified dead end (§4 of GHIDRA_FINDINGS.md).
---

## 12. Session 44 — the history role-separation fix failed, and `SHOWDEPTH=3` was hiding the real path

**`FC3_TAA_HISTCOPY` did not work.** Built (`9bf0e8b3`), deployed, run in-world at `w=0.9`,
`SHOWDEPTH=3`. The pulse reached 99.4% magenta coverage and vanished on the very next capture
(magenta at grabs 80, 81, then 159 only). At `w=0.9` a retained marker must decay as `0.9^n` and stay
visible ~20–45 frames. It held ~1. The copy executes, the texture is created once, the SRV matches —
so **the RT-write/SRV-read transition hypothesis is dead. Do not re-try role separation.**

**The most consequential finding: `SHOWDEPTH=3` disables real TAA.** `taa_resolve.hlsl:424` returns
from the mode-3 branch *before* the reprojection and history logic at line 462+. While that env var is
set, the resolve is a passthrough plus a magenta pulse every 45 frames — none of the temporal
machinery runs.

- **Mountains jittering during a `SHOWDEPTH=3` run is expected.** There is no TAA there to cancel it.
  Do not read it as a regression.
- **Sessions 42–44 all ran with `SHOWDEPTH=3`. The real TAA path has never been observed with the
  current build.** This is the first thing to change.

**Instrumentation defects fixed** (build `11288c10`, deployed, smoketested):

- `CopyResource` returns **`void`**. Declared `-> HRESULT` it logged pointer-shaped "failures"
  (`hr=0x2ea4d670`) on every call — looks like errors, means nothing. Reverted to `()`.
  `ClearRenderTargetView` does return `HRESULT` and is unchanged.
- The `hist` readback read `HIST_TEX[other]` while the shader sampled `HIST_COPY_TEX`. Now follows
  the gate.

**Two hypotheses survive, and the clean image favours the second:**

| | prediction | consistent with what we see? |
|---|---|---|
| A — history never holds the previous frame | scene contaminated by stale/blank history at `w=0.9` | **no** — the frame is a clean normal render |
| B — `gResolve.x` never reaches the shader | resolve is a pure copy of the current frame | **yes** — clean image, single-frame pulse, jitter, all of it |

`gResolve.x` is assigned `history_weight` at `taa.rs:2726` and the log prints 0.9 — but the log
prints the *Rust variable*, not the buffer contents, so it cannot distinguish the two.

Cheapest discriminator, **not yet run**: `w=1.0` with `SHOWDEPTH=3`. A working feedback loop outputs
the previous frame and the image freezes; a pure copy stays live.

**Next run: drop `FC3_TAA_SHOWDEPTH` entirely** so the real path at line 462+ executes, and capture
the scene at `w=0.9` with no pulse. If the mountains stop jittering there, the "TAA is a no-op"
premise was an artifact of the diagnostic mode all along.

### 12b. ABI/init review corrections (build `ec831b8a`)

- `ClearRenderTargetView` returns **`void`**, not `HRESULT` — same as `CopyResource`. Verified
  against `d3d11.h` lines 6398 and 6415. Both proxy fn types now return `()`. The old comment
  asserting otherwise was wrong.
- `HIST_COPY_TEX` is now seeded from the cleared ping-pong texture via `seed_hist_copy()`, both on
  creation and on `clear_history()`, so it is never sampled undefined and cannot retain stale
  history across a pause/reset.

These are correctness fixes to the gate, not a new hypothesis. §12's conclusion stands: the
role-separation route did not fix the missing feedback, and `SHOWDEPTH=3` must be dropped for the
next run so the real TAA path executes.

### 13. Session 46 — three accumulation defects fixed; symptom unchanged (build `e96b4a50`)

Stale-camera detection (`cam_pub_stamp()` + `PresentMatrices.stale`, forcing weight 0), a
`HIST_VALID` gate so cleared black is never blended as history, and the history clear deferred past
`save_state` so the ordinary restore repairs the OM state. All three verified live: `stale=no` with
a genuinely fresh camera, the clear firing exactly once after the snapshot, and no dark/dimmed frame.

**Jitter MAD 0.3745 vs 0.388 before — unchanged.** These were real defects and are not the cause of
the shimmer. §12's finding is now the primary question: resolve ON changes the image ~8x more than
the game's own render does, so the resolve is not averaging the jitter it is given. Next run:
`JITTER=0` with the resolve on, to separate "injection is the source" from "resolve oscillates alone".

### 14. Session 47 — TAA is applying; the MAD A/B is withdrawn

Operator-supplied labelled pair (1280x720, on vs off) shows ON softer than OFF in every region
(ridge/HUD -8%, grass -34%). A passthrough cannot do that. A slow pan shows **no scene smearing**,
only minor ghosting on the near gun — so reprojection is landing correctly, not misaligned.

The session-45 MAD comparison (0.3745 vs 0.045) is **withdrawn**: the resolve costs ~10 fps, so the
two arms captured a different number of game frames per sample, and the region coordinates were not
comparable to the operator's captures. Do not reuse it as an A/B without equalising frame rate and
capture geometry.

The "history never feeds" conclusion (sessions 43-44) came from the mode-3 pulse, which bypasses
reprojection; it does not describe the real path, which is demonstrably blending.

### 15. ImGui diagnostics HUD — skeleton landed, one blocker before it can draw

The HUD is implemented as `taaproxy/src/hud.rs`, rendered in `thunk_present` after
`taa::on_present()` and before the original Present, in the **dxgi.dll image only** (that image owns
Present and the resolve; two images toggling one flag would cancel out). F10 now opens/closes the HUD
instead of arming the dump gate; the dump arm survives only as `FC3_TAA_DUMPARM_MS` for unattended
runs. ImGui is dear-imgui-rs **0.23.0**, vendored under `taaproxy/vendor/` because upstream
dear-imgui-sys ships no i686-pc-windows-msvc bindings; the vendored build-support target table carries
a local patch that must be re-applied if the crates are ever re-vendored.

Build: clean release, `i686-pc-windows-msvc`, md5 `137f6ba6637ec06da174da1070133b48` on all four
shipped copies (previous `d57f8468...` → `d2cdbd87...` → `dd6f48b0...` → this). Smoketest PASS with
the HUD force-opened; HWND capture, WndProc subclassing, Context + both backend inits, and the
swapchain-change rebuild all verified in that run.

**Blocker — CreateRenderTargetView on the back buffer returns E_INVALIDARG (0x80070057).**
DXVK's `GetBuffer` descriptor for the swapchain back buffer reports
`usage=0x0 bind=0x0` (640x480, fmt=28 R8G8B8A8_UNORM, 1 sample). A texture with no
`D3D11_BIND_RENDER_TARGET` cannot take an RTV, so the HUD goes dark. The failure log now prints that
descriptor so the first real-game open settles it. Unresolved question: is `bind=0` a property of
DXVK's back buffers in general, or an artefact of the smoketest's swapchain, which logged
`VK_ERROR_NATIVE_WINDOW_IN_USE_KHR` and `CreateSwapChainForHwnd: Failed to create swap chain`? Note
the resolve's own RTVs (history textures) are created fine through the same slot, so the device and
the slot are not in question — only the back buffer is. If it fails in game too, the fallback is to
render ImGui into a private RTV and `CopyResource` it over the back buffer, which needs no RTV on the
back buffer itself.

Four D3D11 signatures in the first draft were wrong and cost a debugging cycle: `GetImmediateContext`,
`Texture2D::GetDesc`, `OMSetRenderTargets` and `OMGetRenderTargets` all return **void**, not HRESULT.
Declaring them as HRESULT reads whatever the callee left in EAX — the same trap §12's session already
recorded for CopyResource. hud.rs now reuses taa.rs's `pub(crate)` type aliases
(`GetImmediateContextFn`, `TexGetDescFn`, `OmRtFn`, `GetOmRtFn`, `GetBufferFn`, `GetDeviceFn`,
`CreateRtvFn`) so the two cannot drift apart again.

Two ownership rules the review caught, both now structural:
- The back-buffer RTV is **owned by the Hud** and released only on resize or teardown. The first draft
  released it at the end of every frame and then reused the dead pointer.
- `IDXGISwapChain::GetDevice` and `GetImmediateContext` return **owned** references. They are now
  fetched once at build time and released in teardown, not per frame.
- A swapchain change routes through the full `teardown()`, not a bare `drop()`, so the backends, the
  RTV, the owned COM references and the window procedure are all released in order.

Input is queued, never handled on the window thread. The subclassed WndProc pushes to a bounded
`VecDeque` and decides what to swallow from three atomics the Present thread publishes after draining;
the ImGui Win32 backend is only ever called on the Present thread. Far Cry 3's window procedure is not
known to share a thread with Present, and ImGui's context is thread-local, so calling the handler
from the WndProc would have raced the frame. Keyboard capture stays best-effort: FC3 reads keys via
DirectInput, which polls the device rather than the window queue.

`HUD` is a `thread_local` of `ManuallyDrop<Box<Hud>>`, deliberately. A thread_local whose value needs
a destructor registers one, and at process shutdown that destructor runs from inside
`LdrShutdownProcess` by which point ImGui's thread-local state is gone — dropping the Context from
there panicked ("cannot access a Thread Local Storage value during or after destruction"), with a
backtrace of exit → LdrShutdownProcess → our TLS destructor → the Win32 backend. `ManuallyDrop`
removes the destructor; `teardown()` still frees explicitly on hide and rebuild. The only case given
up is a process exiting with the HUD open, which leaks and is going away regardless.

Test-only hook still present and marked for removal: `FC3_TAA_HUDTEST=1` force-opens the HUD at load,
because F10 needs a real keypress (`GetAsyncKeyState` ignores injected keys) and the render path
otherwise cannot be exercised from a script. Remove before shipping, or the env-var whitelist in the
plan gains a fifth entry.

**RTV blocker resolved; a second one found in the same area.**

The back-buffer RTV is gone. The HUD now creates a private `D3D11_TEXTURE2D` shaped from the back
buffer's own descriptor (same extent, same `DXGI_FORMAT`, 1 sample, `BIND_RENDER_TARGET`), creates an
RTV on *that*, draws ImGui into it, and `CopyResource`s it over the back buffer. Verified in the
smoketest: `taa: [hud] private surface 640x480 fmt=28 tex=0x… rtv=0x…`. So `bind=0` on DXVK's back
buffer was real, and the copy-over path is the one that works — the same mechanism the resolve already
uses. The surface is cached and only rebuilt on a resize or format change, and both it and its view
are released in teardown.

Remaining blocker: **the dear-imgui-rs 0.23 renderer integration is managed-texture only.** The vendored
`ImGui_ImplDX11_Init` sets `ImGuiBackendFlags_RendererHasTextures` itself
(`imgui_impl_dx11.cpp:644`), so claiming the *legacy* font atlas and calling
`Context::render_legacy()` is rejected: `Context::try_frame() cannot use a legacy font atlas through a
managed renderer`. The vendored DX11 backend also has no legacy font-texture path at all — no
`pFontTextureView`; it resolves every draw through `pcmd->GetTexID()` against its own backend texture
map — so clearing the flag instead would render text with nothing bound.

What the managed path needs, per the crate's own `examples/custom_renderer_headless.rs`:
`Context::create_synchronous_renderer_consumer()` (public), keep `RENDERER_HAS_TEXTURES` set, skip
`LegacyFontAtlas::build`, then each frame `ctx.render(&consumer)` → `PendingFrame` → give every
`texture_requests()` entry exactly one outcome (`uploaded` / `destroyed` / `superseded` / `retry`) →
`reconcile_texture_feedback(feedback)` → draw. The open question is whether the font atlas needs a real
GPU upload from our side or whether the backend's own `draw_data->Textures` loop in `RenderDrawData`
already covers it (it calls `ImGui_ImplDX11_UpdateTexture` for any texture whose status is not OK, and
sets `tex->SetTexID(pTextureView)` itself).

This is caught, not fatal: the panic handler logged it, disabled the HUD and tore down cleanly, and the
smoketest still passed — which is review item 5 doing its job. Build md5
`7b1bcbe8c6c8eec2d9c557275cc72245` on all four shipped copies.

### 15c. Managed-texture consumer landed; the HUD produces geometry

The font-atlas blocker is closed. `hud.rs` now runs the managed renderer contract end to end:
`Context::create()` → `create_synchronous_renderer_consumer()` → both backend inits → per frame
`ctx.render(&consumer)` → one outcome per `texture_requests()` entry → `reconcile_texture_feedback()`
→ `ImGui_ImplDX11_RenderDrawData`. `LegacyFontAtlas::build()` is gone, and `render_legacy()` is gone
with it. Build md5 `3068772454d6d20850f014cdcfb1ec5c` on all four shipped copies
(previous `7b1bcbe8…`).

Verified in a force-opened smoketest run (log `logs/proxy.log`), with the HUD **not** forced open as
the control:

- `taa: [hud] managed texture created 512x128 fmt=28 srv=0x…` — the font atlas is uploaded, Create
  handled.
- `taa: [hud] frame #1 draw valid=true lists=1 vtx=1228 idx=1893 display=624x441` — real geometry,
  not an empty frame.
- Zero `panicked` lines; `SMOKE TEST PASS`; `Present#1/#2 hr=0x0`.
- `Present#3/#4 hr=0x80004005` is **pre-existing** — the same two failures appear in the control run
  with the HUD closed. Not caused by the overlay.
- Swapchain-change rebuild still works, and the second Hud draws too.

**Not verified: whether the glyphs are legible in game.** No log line can show that. That is the
operator's check.

**The texture identifier is the SRV pointer.** `TextureRequest::uploaded(tid)` ends up in
`ImTextureData::TexID`, and the vendored DX11 backend reads `GetTexID()` and casts it straight to an
`ID3D11ShaderResourceView*` before `PSSetShaderResources`. So `tid` has to *be* the view address;
an invented integer would bind garbage. That is also why an update recreates the texture and reports a
fresh id instead of reusing the old one, and why the reconciled draw commands need no separate SRV
binding pass from us.

Uploads never touch staging: the HUD texture is `USAGE_DEFAULT`, which forbids Map and
UpdateSubresource, so an update composites its sub-rectangles into a retained tight CPU buffer and
recreates the texture and view from it. Font-atlas updates are rare — they happen while glyphs are
still rasterising — so that is cheaper than a staging buffer plus a copy.

Three real defects surfaced on the way, all fixed:

1. **`CopyResource` replaces pixels; it does not blend.** ImGui draws only inside its own windows, so
   every other pixel of the private surface would have reached the screen as uninitialised memory —
   the overlay would erase the game. The surface is now seeded with a copy of the back buffer before
   drawing, then copied back over it. One extra full-screen copy per frame, only while visible.
2. **`Io::set_backend_flags()` panics on a read-modify-write.** It validates every bit against the
   Rust wrapper's known set, and the C++ backends have already OR'd in
   `RendererHasViewports` / `PlatformHasViewports` — bits the wrapper only declares under the
   `multi-viewport` feature. So reading the flags, inserting ours and writing them back dies on
   "unsupported ImGuiBackendFlags bits: 0xC00". The DX11 backend sets `RendererHasTextures` itself,
   so hud.rs now *verifies* that bit instead of writing it.
3. **A build that panics leaves both backends up.** They are process-global, not owned by the `Hud`,
   and `teardown()` only shut them down when a `Hud` existed. ImGui then asserts "Forgot to shutdown
   Platform backend?" on the way out — and `IM_ASSERT` is plain `assert` here, so on Windows that is a
   **modal MSVC dialog** (`Assertion failed! … Press Retry to debug the application`), which hangs the
   process rather than exiting. A `BACKENDS_ACTIVE` flag now makes teardown take them down whenever
   they were raised, Hud or not.

Two notes for later. ImGui's C++ asserts are compiled **in** (`IM_ASSERT` = `assert`, NDEBUG not
defined for the vendored build), so any ImGui-internal assert is a modal dialog that stalls the game;
building the vendored C++ with NDEBUG would remove that failure mode and has not been done. And
`ImGui_ImplWin32_NewFrame` overwrites `io.DisplaySize` with the window's client rect — 624x441 against
a 640x480 surface here — so the `set_display_size` call is a fallback, not the source of truth. The
unused margin shows the game, because the surface is seeded rather than cleared.

### 15d. Panels, bounded actions, and the env migration landed (build `ee5501d8`)

The HUD stopped being a skeleton. Build md5 `ee5501d8237c7bc3433344ee2888a296`, verified identical on
all five paths (both `smoketest_bin` copies, both game `bin` copies, and the build output).

**Panels.** `draw_panel` now emits five collapsible sections matching plan §4: `TAA` (enable/pause,
history weight, depth-rejection threshold, jitter, history-copy, the four camera-decode knobs, and a
status block), `Isolation` (resolve mode, SHOWDEPTH selector, raw-depth/state-save/pre-clear controls),
`Logging` (verbose, map/unmap dumps, camera provenance, readback frames, log budget), `CB capture`
(readback + dense scan + the five per-tier budgets), and `Startup` (read-only NOHOOKS / skipped-hook
list). Editable numeric state lives in a `thread_local` `UI_STATE: RefCell<UiState>`, not in `&mut Hud`
— `draw_panel` runs while `hud.ctx` is already borrowed. The six resolve modes and six SHOWDEPTH modes
are mutually exclusive lists (`resolve_mode_index()` / `apply_resolve_mode()` clear the siblings).

**Capture actions are split four ways, on purpose.** F10 used to mean one "dump gate" thing. It is now
the HUD hotkey, and the old behaviour became four buttons because each arm costs a different thing:

| Action | What it arms | Cost |
|---|---|---|
| Arm marker / dump gate | `OFF_ARM_GEN` — per-resource hex dumps begin | log volume |
| Arm CB readback burst | `OFF_CBREAD_ARM_GEN` — forces `Map(READ)` syncs | GPU stall per read |
| Arm pre-clear depth burst | `OFF_PRECLEAR_ARM_GEN` — snapshots depth clears | one bounded capture |
| Start dense CB scan | `OFF_CBSCAN_GEN` — bind enumeration under a deadline | GPU sync, wall-clock |

The four generations are new offsets in the shared settings section (`cfg.rs` 112 / 116 / 120 / 124)
with named setters, so `hud.rs` never names a byte offset. The marker thread watches all four in **both**
images and seeds each from `cfg` at thread start rather than from zero, so an arm requested before the
thread started is not lost. `start_cbcan_scan()` resets closed / binds / reads / deadline **before**
writing its marker, so nothing from the previous scan's deadline slips into the new one.

`FC3_TAA_DUMPARM_MS` remains only as the non-interactive equivalent of pressing all four at once,
because injected keypresses do not register with the F10 poll (`GetAsyncKeyState` ignores them).

**Env migration.** Twenty-two diagnostic variables became live widgets. Only three env vars are read now:
`FC3_TAA_NOHOOKS`, `FC3_TAA_SKIP_HOOKS` (both install-time — there is no path back from a hook set),
and `FC3_TAA_DUMPARM_MS` (unattended automation). (`DXVK_CONFIG_FILE` was a fourth until DXVK was
removed on 2026-12-09.)

**Launcher.** `tools/launch_game.ps1` went from ~20 diagnostic switches to `Exe`, `WorkDir`, `NoHooks`,
`SkipHooks`, `DumpArmMs`. It clears every inherited `FC3_TAA_*` from the parent shell first, so a run is
fully described by its own arguments plus the log. **Consequence worth knowing:** `FC3_TAA` is no longer
set by the script, so the resolve now starts **disabled** — it is the compiled default, not a regression.
Tick "Enable resolve" in the HUD after launch. The script prints that line so the first launch after this
change does not look broken. Syntax parse-checked with the PowerShell AST parser; not executed, since
executing it launches the game.

Warnings dropped from 31 to 4, all four pre-existing and untouched: `CTX_CLEAR_DSV` unused (`taa.rs:71`),
`let mut desc` un-mut (`taa.rs:791`), two `unnecessary unsafe` (`lib.rs:288`, `lib.rs:365`).

Verified in a force-opened smoketest: `SMOKE TEST PASS`, zero `panicked` lines, `frame #1 draw
valid=true lists=1 vtx=1290 idx=2220` — 1290 vertices against 1228 for the skeleton, so the extra
widgets really are drawing. Full teardown/rebuild on swapchain change still cycles cleanly.

**Still unverified, and only the operator can verify it:** whether glyphs are legible in game. No log
line can show that. Two known risks remain: an ImGui-internal assert is a modal dialog (see §15c note 3),
and keyboard capture is best-effort because FC3 reads keys through DirectInput, not window messages.

### 15e. The invisible cursor (operator report: HUD works, pointer missing) — build `4f2cc7ca`

First in-game report on the finished HUD: it works, but there is no mouse cursor.

**This is not a defect we introduced, and the OS route cannot fix it.** The subclass never touches
`WM_SETCURSOR` — it passes the message through to the game untouched (`hud.rs:1021`) — and nothing calls
`ShowCursor`. FC3 hides the hardware cursor and draws its own reticle, which is normal for a fullscreen
FPS. An overlay cannot un-hide a cursor the game owns, and asking Windows for one would fight the game
every frame. It also could not have been our `CopyResource`: the hardware cursor is composited by the
display path on top of the window, not part of the back buffer.

**The fix is to draw the pointer ourselves.** `io.MouseDrawCursor = true` makes `ImGui::Render()` call
`RenderMouseCursor()` (`imgui.cpp:6587`), which emits an arrow as ordinary geometry — so it lands in the
private surface and is copied over the back buffer with everything else, immune to whatever the game does
to the OS cursor. The vendored Win32 backend then calls `SetCursor(nullptr)` when that flag is set
(`imgui_impl_win32.cpp:289`), so there is no double cursor either. `MouseCursorScale` is raised to 1.5:
the software arrow is ~11x19 px before scaling, easy to miss on a 1080p fullscreen surface.

A "Software cursor" checkbox opens the Isolation section — on by default, so it should never need
finding. It is HUD-local state (`SOFT_CURSOR`), deliberately not in `cfg`: it configures the overlay, not
the proxy.

**Log evidence, from the force-opened smoketest** (`logs/proxy.log`, `SMOKE TEST PASS`, zero `panicked`):

```
taa: [hud] frame #1 draw valid=true lists=1 vtx=1290 idx=2220 display=624x441 soft_cursor=1 cursor_shape=arrow mouse=off-window
taa: [hud] frame #2 draw valid=true lists=1 vtx=1296 idx=2241 display=624x441 soft_cursor=1 cursor_shape=arrow mouse=off-window
```

`soft_cursor=1` proves the flag reached io; `cursor_shape=arrow` proves `Render()` will emit one. Those
are the two conditions `imgui.cpp:6586` tests, so the arrow is in the draw data.

Reading that line correctly took a correction: the enum is `None = -1`, `Arrow = 0`, so a first version of
this log printed `cursor_shape=0` and read like "no cursor". It now prints the name. The field is worth
keeping because it separates three failure modes that look identical on screen — flag never set, ImGui
declining to draw, and the pointer parked off-window.

**The open question is `mouse=off-window`.** The smoketest has no mouse input at all, so ImGui parks
`MousePos` at `-FLT_MAX` and the arrow is drawn off-screen; that is expected there and proves nothing
about the game. In game, if the pointer tracks, the status block shows `mouse x,y` and the arrow appears
at the real pointer. If it stays `off-window`, FC3 is feeding the mouse through DirectInput without
window messages, and the arrow would sit off-screen looking exactly like the original complaint — that
would need `GetCursorPos` polled on the Present thread instead. The status line was added so the next
report answers this without another build.

Build md5 `4f2cc7cac00769f249f812aa5c7eb452` on all five paths. Still 4 pre-existing warnings.
### 16. The HUD input leak — keyboard fixed, mouse reader finally located (build `a369c105`)

With the HUD open the game kept receiving input. The keyboard half is solved and operator-confirmed;
the mouse half took three wrong attempts before the reader was actually found. Full RE detail is in
`GHIDRA_FINDINGS.md` §9l.

**What the log proved, rather than reasoning settling it.** Swallowing every `WM_MOUSEMOVE` while the
HUD was open produced `HUD closed ... mouse=2246 swallowed=2246`. `hud_wndproc` returns 0 without
calling `CallWindowProcW` when `imgui_takes` is true, so those 2246 messages genuinely never reached
the game's window proc — and the camera still turned. That retires the entire message-layer theory:
in-game look is **polled**.

**The three failures, in order, and why each was wrong:**

1. `WH_MOUSE_LL` hook — suppressed nothing and froze the hardware cursor, which stuck the overlay's
   own pointer. Removed entirely; do not resurrect it.
2. Parking `GetCursorPos` — blocked the *menu* pointer only. `GetCursorPos` has exactly one caller
   (`FUN_11608da0`), and that is the cursor-position path, not the look path.
3. Swallowing `WM_MOUSEMOVE` — correct behaviour, wrong layer, see above.

**The fix.** The mouse driver's vtable is at file RVA `0x1f60c18`, stored into the input manager at
offset `0x2e78` by the constructor `FUN_1161f990`. Slot +7, `FUN_116094c0`, reads a buffered
`GetDeviceData` off the device at `param_1 + 0x2c` — the same shape as the keyboard reader's call on
the device at `param_1 + 0x2e28`. It is patched with `ret 4` (`C2 04 00`) over its 3-byte prologue
`55 8B EC`, saved and restored on teardown, exactly like the keyboard patch. Its single `ret` was
read as operand `0x4` before writing, so the stack is cleaned correctly.

A red herring worth recording: the pointer table at `0x1f60b50` holds the keyboard reader and is
followed by the literals `CInputDriverMouse` / `CInputDriverMouse_e_Win32`, which strongly suggested
it was the mouse driver. Its members are `ToUnicodeEx` / scan-code helpers — it is the *keyboard*
driver's vtable. The literals just happen to sit next to it in `.rdata`.

`taaproxy/src/gamepatch.rs` now carries three independently reversible operations: the keyboard code
patch, the mouse code patch, and the `GetCursorPos` park. They no longer share state flags — cursor
parking and the mouse code patch are separate and must not be coupled.

**Verification status.** Build clean (4 pre-existing warnings, none new). All five deployed copies
verified at md5 `a369c105af854310cf2a4f0a461f39cb`. Smoke test PASS, exit 0, zero panics. The
smoketest does not load `FC3_d3d11.dll`, so the patches no-op there by design.

**Verified in game by the operator: the mouse no longer turns the camera while the HUD is open.**
Both input leaks are now closed — keyboard and mouse — and the HUD owns input completely.
---

## 13. Input automation and game-state detection — see INPUT_INVENTORY.md

All input-sending scripts are inventoried in `INPUT_INVENTORY.md` (what reaches FC3,
what is flaky, and why). The consolidated harness is `tools/fc3_ctl.py`; the RE trail
for game-state detection (GRState classes, controller table, name-object registration
signal, runtime probe baselines) is recorded there too, with `tools/stateprobe.py` /
`tools/vtscan.py` as the runtime probes and `tools/ghidra_state*.java` as the static
tracers. Probe tools must stay bitness-safe: the game is 32-bit, so module and
`MEMORY_BASIC_INFORMATION` layouts differ from a 64-bit caller's defaults.
## 14. Session 48 — native depth: written but not there when we look

Full write-up in `research/docs/TAA_AUDIT.md` §10. The short version, for anyone picking this up:

**The scene depth is not missing.** The engine writes it into the 1280x720
`fmt=44` (R24G8_TYPELESS) depth attachment. Read at the moment the DSV leaves the OM
stage, that same attachment shows `mean=(128,126,246,130)` with stencil values up to
132 — real variation. Read at Present, or at an unbind that precedes the geometry
pass, the identical texture reads `(255,255,255,0)`, i.e. uniform depth 1.0. The §9
addendum's "depth reads cleared/far everywhere" was therefore a **sampling-time
artefact**, not a wrong-resource or driver problem.

**Why the earlier sweep missed it.** The wide sweep and the Present-time readback only
ever looked at Present, and Present is after the depth has been replaced. ReShade's
generic depth addon is the reference that made this concrete: it treats a depth reset
as `ClearDepthStencilView` *or* a fullscreen draw *or* an unbind, and copies before the
reset. FC3 issues no per-frame `ClearDepthStencilView`, so the unbind is the only reset
observable without draw hooks — and until this session the unbind snapshot logged only
*which* texture left, never *what it held*.

**Still open.** `capture_depth` overwrites `CAPTURE_TEX` on every unbind, so the resolve
reads whichever unbind came last — and far moments are among them. Mode 2 is still all
magenta (`evidence/goal_native/mode2_run14.png`) even though the resolve now reports
`depth=true` and `src=capture`. Picking the unbind that follows the geometry pass needs
draw-call attribution.

**Draw hooks are the blocking measurement.** `[drawstats] seen=1 with_dsv=0` against
~1110 draw calls per the in-game HUD. The slot is correct (13), and 23 contexts get the
observation hooks, so the hook is landing on a context that is not the one rendering.
Until that is fixed, "which attachment receives the scene geometry" can only be
inferred, not measured.

**Two diagnostic crashes, both ours.** Run 12: `dxgi.dll` `0xc0000005` from passing a
possibly-null `crate::DEVICE` into `readback_stats` (fixed — guard on non-null).
Run 13: `nvwgf2um.dll` `0xc0000005` with the log ending inside a readback — copying a
DSV-bound depth attachment from inside `OMSetRenderTargets` is not safe to leave armed.
Use `FLAGS_A=0x1` (TAA only) for stable in-world runs; that held to resolve #600.

**Tooling.** `tools/fc3_ctl.py` `focus()` had two defects that made in-world entry
look impossible: `GetCurrentThreadId` was looked up on `user32` instead of `kernel32`
(hard `AttributeError`), and `SetForegroundWindow` silently fails when `AttachThreadInput`
is refused — a synthetic ALT tap releases the lock. Both fixed; `enter` now reaches
in-world reliably.

### 14b. Session 49 — native depth FIXED: the capture picked the wrong attachment

§14 left the depth written-but-not-there-when-we-look. That was half right, and the
half that was wrong is the one that mattered: it was not a *timing* problem, it was a
*selection* problem.

Nineteen depth-stencil attachments exist. Reading each one at the moment it leaves the
output merger separates them cleanly:

| reads | attachments | meaning |
|---|---|---|
| 1–2 distinct pixel values | most 1280x720 and 640x360, several 512x512 | cleared, never drawn into |
| 73,066 distinct, 46% off mode | one 1280x720 | the scene depth |
| ~4,900 distinct | one 640x360 | a half-res depth field |
| ~310 distinct | three 512x512 | shadow / atlas maps |

`capture_depth` overwrote the capture on every unbind, so the resolve sampled whichever
attachment unbound last — always a cleared one. **Fix:** probe by content, capture only
from attachments that pass, and rank screen-shaped attachments above square ones so a
shadow map cannot win. See `research/docs/TAA_AUDIT.md` §10.7 for the criteria and the verification.

Verified in-world on build `8ecf8a2a`, md5-identical on all five loaded copies:
mode 2 is a real mask (terrain valid, sky invalid), mode 5 is a mixed reason map, and
the `[xchk]` cross-check reads source and capture back-to-back with identical
statistics — `distinct 73066 vs 73066 -> AGREE`.

**Two self-inflicted bugs, worth remembering.** Both were counter errors inside the same
readback loop, and both were caught by reading the log rather than by reasoning about
it: dividing the dominant count by all pixels instead of the histogrammed fifth made
every cleared buffer look written, and using the running total as the stride made the
histogram hold one entry so every buffer looked cleared. The `[dgate]` lines showed both
immediately as `dominant 1/1` and `dominant 184320/184320`. **Rule: when a statistic and
its denominator come from the same loop, assert their relationship in the log line** —
printing both made a two-run debugging detour unnecessary.

**Still open (Session 50 — spatially measured).** The sparse coverage is now measured,
not assumed. The scene depth (1280x720) carries near/left terrain but is sparse in the
sky band and on the right horizon where the elevated ridge sits, and no other attachment
(512x512, 640x360) carries the ridge bands — reproducible across runs 21–24
(`research/docs/TAA_AUDIT.md` §10.9). Rotation parallax confirms the ridges are rendered in-scene;
strafe parallax is not separable from zero at night noise. A separate 256x256 depth
attachment *does* carry the ridge-band content (b0L 5.6%, b1L 83.2%) with an identical
signature in run21 and the clean run24 — the strongest candidate for the ridge's layer.
So the ridges are in-scene but their depth lives in a separate attachment the mask's
scene-depth domain does not capture; valid coverage there would need a second
reprojection domain (or extending the capture to the 256x256). Draw-call attribution
remains unavailable — the geometry never traverses a hooked context — so workload-based
depth selection is still not an option.

**Harness.** `fc3_ctl.py enter` now polls the state readout instead of sleeping 170 s.
AGENTS.md updated.

---

## 17. Session 51 — regression test suite landed; mode-5 pins the stale-camera symptom

**The suite.** `tools/run_tests.ps1` is the single entry point (`-Part rust` / `-Part live`
to run one half); exit 0 iff everything passes. Rust side: `taaproxy/tests/` — three files,
19 tests, `cargo test`. Live side: `tests/live_depth.py` — launches the real game through
the harness, navigates in, and asserts the depth surfaces. All green on the current build.

**What the Rust tests pin** (visibility-only source changes; no behavior change): state
classification (the five name objects, `endofgame` as the in-world discriminator, `pause`
as a one-way latch), the `writes_depth` content gate (0.5 distinct floor / 2.0 dominant
ceiling, 640x360 and 1280x720 screen shapes), the 4-phase 0.5 px jitter grid, the shared
section ABI (cfg + camera offsets, flag bits), and SHOWDEPTH label <-> shader consistency.

**What the live tests pin:** state agreement (out-of-process memory read == in-process
publish), the cfg round-trip (B_TAA set, showdepth 2 -> 2.0 -> restored 0.0), `depth=true`
resolve seen, the depth gate (capture_ready, cleared_rejected, writes_depth_seen), and all
six SHOWDEPTH modes' structural characteristics.

**Mode 5 — new evidence for the stale camera (§2b / §11 item 0).** The reason map's mix
is *camera-dependent*, and two consecutive runs reproduced red 51% (R_PREVW, behind the
previous camera) + cyan 41% (R_PREVSKY, history sample is sky) with green R_ACCEPT at 0.
A one-off manual capture had shown green 39% instead. Reprojection landing on sky / behind
the previous camera is exactly what a stale or misaligned previous camera produces, so the
mode-5 histogram is corroborating evidence for the intermittent camera-upload problem, not
a test bug. The assertion is therefore structural (a multi-reason map, not flat or the
solid-blue no-depth fallback); the exact histogram is recorded to
`evidence/tests/baseline.json` for run-to-run comparison.

**Navigation fix.** `enter` alone was a silent no-op on a cold launch: the engine registers
the state name objects lazily, so `state=unknown` means the menu is not live yet. The live
test now waits for `state=main-menu` (`wait_menu_ready`) before pressing Enter, and retries
once. This is the settle signal the old 170 s sleep was standing in for.

---

## 18. Session 52 — unit-test layer over the proxy's pure logic (2026-12-10)

**What landed.** 20 `#[cfg(test)]` unit tests inside `taaproxy/src/` (camera.rs, cfg.rs,
gamepatch.rs, taa.rs), on top of the 19 integration tests in `taaproxy/tests/` — 39 total.
Verified with `cargo test --target i686-pc-windows-msvc` in debug and release (the
`run_tests.ps1 -Part rust` command); 0 failures. No game launch involved.

**One seam refactor (behavior-preserving).** `camera::decode` read `pos_w_tol()`/
`m11_sign()` from the cfg section mid-function. Extracted the pure core
`decode_with(f, tol, sign)`; `decode` is now a one-line wrapper reading the same values in
the same order. Private functions only — no exported FFI signature changed.

**What the unit tests pin.** All seven `decode` rejection guards (pos_w tolerance and the
exact==1.0 mode, w_col, norms, m22m23, identity position, ortho_norm, ortho_dot) plus
encode->decode round-trips; the `m11_sign` flip; `build_v` = [R | -R*pos], `inv_view`
carrying +pos and inverting `build_v` exactly (V*inv(V) = I), and `build_vp` = P*V with the
jitter offset in P's column 2; `gamepatch::pack`/`unpack` round-trip and the little-endian
3-byte layout (RET4 -> 0x4C2); `taa::transpose_for_hlsl` involution, `identity`, and
`capture_rank` ordering (screen-shaped beats square regardless of pixel count; within a
class larger wins — drives and restores the BACK_W/BACK_H atomics in-test); and the
`cfg::diag_code`/`diag_name` round-trip.

**Note.** Plain `cargo test` (host x64) still fails to compile by design: the const ABI
asserts (`size_of::<usize>() == 4`, `ScDesc` offsets, `SubresourceData` size) pin the 32-bit
layout. The project's test command always passes `--target i686-pc-windows-msvc`.

---

## 19. Session 52 (cont.) — smoketest is now an official tier: `run_tests.ps1 -Part smoke`

**The tier.** `run_tests.ps1` gains `-Part smoke` (included in the default `-Part all`,
between `rust` and `live`): fresh i686 release build -> deploy under both loader names
(`d3d11.dll` + `dxgi.dll`) with md5 verified against the build -> rustc-build
`smoketest.exe` (crt-static) -> run from `smoketest_bin/`. Needs a GPU, launches no game;
the proxy forwards to native D3D11/DXGI (SysWOW64 full path) — no DXVK anywhere in the
chain. Verified: PASS, exit 0, deployed md5 `25d6b865...` on all three files.

**smoketest.rs fixes that made it gateable.**
- **Exit codes:** `main()` used to always exit 0 — PASS/FAIL was print-only, so a suite
  gate would have been vacuous. Every FAIL path now goes through `fail()` (exit 1);
  PASS exits 0.
- **Log rotation at startup:** `logs/proxy.log` is renamed to `proxy_smoke_prev.log`
  before the proxy loads (the proxy opens the log lazily, so this is race-free), so the
  hook-chain check can only see hits from its own run. A running game's proxy holds the
  file open and rotation fails harmlessly — run the tier with no game running.
- **`LOGP` constant** for the (proxy-hardcoded) log path, read back as the evidence.

**Verified run.** LoadLibrary both proxies -> `D3D11CreateDevice` -> `CreateDXGIFactory1`
-> slot-15 probe -> slot-10 `CreateSwapChain` -> two depth-stencil textures -> `Present`
x4; proxy log shows `hook CreateSwapChain`, `hook Present`, `present #1..#4`; suite exit 0.

---

## 20. Session 53 — the camera fix verified end-to-end: mode-5 reason map flips from all-reject to ~95% accepted (2026-12-10)

Operator-driven in-world run on the pos_w-gate-fixed build (`98bfa52b`, `DECODE_MEASUREMENT.md`), capture `evidence/mode5_after_fix.png` vs the pre-fix baseline `evidence/tests/mode5.png` (`baseline.json`, same 963214 px):

| reason | baseline (pre-fix) | after fix |
|---|---|---|
| R_SKYDIR white | 0% | **54.32%** |
| R_ACCEPT green | 0% | **40.25%** |
| R_PREVW red | 44.04% | 0.000% |
| R_PREVSKY cyan | 51.59% | 0.007% |
| R_DEPTH yellow / R_RECON magenta | — | ≤0.01% (AA edges only) |

Distinct 1715 -> 3375. The §17 mode-5 signature (red+cyan, green 0 — attributed there to the stale camera) is gone: reprojection against a live camera lands on valid samples ~95% of the time. The §2b/§11 stale-camera symptom is resolved at the resolve level, not just the decode level.

**Test 2 result — history FEEDS (PASS); the `w=1.0` pan check was not a valid discriminator.** Mode-3 feedback pulse at `w=0.95`, 600 captures in 8 s (75 fps, 640x360 center crop, purple-fraction metric): 1.00 on pulse frames, decaying through 0.5x/0.2x bins across ~14-18 captures (~0.2 s ≈ 22-27 game frames) before dropping below detection, re-firing every ~0.4 s (PULSE_PERIOD=45 frames at ~114 fps). The envelope matches `0.95^n` (0.95^21 ≈ 0.34 ≈ detection threshold): the previous resolve reaches the next resolve and the blend weight is verified end-to-end. §2d's fail signature (magenta persisting ~1.5 frames, no decay) is gone — the blocker is resolved on this build; attribution between the DXVK->native migration (removing the aliasing/transition artefact §2d suspected) and the camera fix is not separable and not needed.

The `w=1.0` pan test (cap A -> 700 ms strafe -> cap B, `evidence/w10_before/after.png`) showed the view *tracking* the strafe (inside-window mean diff 14.5, sky band static) — consistent with BOTH feeding (one-frame-lagged reprojected history follows the camera) and broken (verbatim current frame) history. §2d's "w=1.0 freezes" expectation only holds when history content is static in screen space; under motion the test cannot discriminate. The mode-3 pulse (identical UV, no reprojection, no clamp) is the valid instrument. HW/showdepth restored to 0.5/0 after the test.

**Still open:** visual confirmation that the resolve improves the image (jitter cancellation via the on/off toggle — the pre-fix A/B found no difference; accumulation now works, so it should), then quality tuning (ghosting, the DT threshold, and the shader's known non-temporal depth-mismatch test, which compares current depth against itself at a displaced coordinate). The end-of-run `0xc0000005` remains pre-existing instability for a dedicated pass.

**Tooling fix.** `cfg_showdepth.py` and `cfg_knobs.py` opened `Local\FC3TAA_Cfg` with access 0 (returns NULL, err=5) and without `restype`s (the 64-bit view pointer truncates to `c_int`) — the defect `cfg_set.py` documents as fixed, never applied to these two. Both now open with `FILE_MAP_WRITE|FILE_MAP_READ` (0x06) with proper restypes/argtypes, and the docstring `\F` escape warnings are gone (raw strings). Verified live against a running game: round-trip read-back, `section=open magic=0x46434366`.

## 2026-12-10 — cold-start depth-debug matrix: white/blue are fallback permutations; depth selection never settles

Run: `launch_game.ps1` (no flags) -> `fc3_ctl.py enter` -> in-game (both routes agree), pid 21440.
Knobs set with `cfg_set.py` (the same shared-section words the HUD combo writes). Every row below
is a verified screen capture, not inference.

| resolve | showdepth | screen |
|---|---|---|
| off (default) | 0 | raw game scene (`evidence/cold_base.png`) |
| off | 1 depth grayscale | unchanged — dropdown inert (`evidence/cold_sd1_roff.png`) |
| off | 4 linearised | unchanged (`evidence/cold_sd4_roff.png`) |
| on | 1 | uniform **white** (`evidence/cold_sd1_ron.png`) |
| on | 4 | uniform **blue** (`evidence/cold_sd4_ron.png`) |
| on (+CAM) | 1 / 4 | white / blue unchanged (`evidence/cold_sd1_ron_cam.png`, `cold_sd4_ron_cam.png`) |

Mechanism, verified against code and this run's log:

- **resolve off => dropdown inert.** `on_present` early-returns on `!enabled()`; the resolve pass
  is the only thing that draws SHOWDEPTH. "Never shows depth at all" on a pure cold start is this
  gate, not a broken switch.
- **resolve on => `DEPTH_REJECTION == 0` permutation.** Mode 1 (grayscale) is unguarded in
  `taa_resolve.hlsl`: `depth` is the constant 1.0 -> uniform white. Modes 2/4/5 are guarded and
  return the blue "no depth bound in this permutation" fallback. Both observed colors ("always
  plain white", "linearised shows blue") are these two fallbacks.
- **Why depth never settles this run** (new finding, flaky-per-run):
  - fallback candidate `DEPTH_TEX` = 640x360 (`depth-bound texture ... 640x360 samples=1
    bind=0x48`, most recent single-sample candidate) != back buffer 1280x720 -> the probe bails
    every frame: 25,869 x `depth 640x360 != back buffer 1280x720; not using it this frame`;
    HUD status `depth=undecided`; resolve lines `depth=false` across 47,400 frames.
  - the capture path never issues: in-world `[dgate]` probes of the 1280x720 fmt=44 attachment
    verdict `uniform (dominant 180483/184320, distinct 2)` -> content gate rejects -> `CAPTURED`
    stays 0. Whether the 98% single value is probe timing (§14 lineage: read before the geometry
    pass) or the 24-bit readback mapping is unsettled; this is now the sharpest lead.
  - the earlier `-Measure` run had usable depth (mode 5's reason map drew real green/white), so
    selection is flaky-per-run: new data for the open depth-capture issue (§14b lineage).
- **HUD switch is NOT broken.** F10 opens the overlay (`evidence/cold_hud.png`, status line
  `resolve #26085 depth=undecided back 1280x720`); the combo writes the same cfg word as
  `cfg_set.py`, and the screen reacts to it once resolve runs. What differed between tests was
  (a) resolve on/off and (b) whether depth selection reached a usable state.
- **High-history-weight freeze is intended.** w->1.0 makes accepted pixels pure feedback (frozen
  for static content); the 3x3 neighbourhood clamp re-anchors live content (HUD) into the live
  frame's colour range each frame, and rejected pixels pass the current frame verbatim. w=1.0 is a
  diagnostic value, not a shipping value.

After the matrix: showdepth reset to 0; resolve left enabled (TAA/CAM/JITTER) — `cfg_set.py
clrbits 0x501` returns to a pure cold start.

## 2026-12-10 (follow-up) — depth-selection fix: the probe now tries registered candidates

**Defect (selection, not acquisition).** `probe_depth` judged exactly one source — the most
recent single-sample candidate (`DEPTH_TEX`), or the capture when present — and returned on a
size mismatch. FC3 creates a half-resolution helper depth last under some loads, so the run
that drew 640x360 for the whole life called depth unusable (`depth=undecided`, `depth=false`
on 47,400 resolves) while 20 back-buffer-shaped candidates sat registered in `DEPTH_ALL`.
The hold-guard in `note_depth_texture` never fired in that run (0 log lines), so the wrong
candidate was held outright.

**Fix.** `probe_depth` now builds a candidate list — capture first (same-frame copy), then the
held candidate, then every `DEPTH_ALL` entry (owned references, pointers stay valid) — and
takes the first back-buffer-shaped one; the SRV probe runs on it. With no shaped candidate the
old single-source accounting (null budget, mismatch log) is verbatim. Success log now names the
winner: `src= tex= size`.

**Build/deploy.** i686 release (the game exe is x86; host-target builds fail the 32-bit layout
assertions in diag.rs/hud.rs). Artifact md5 `0616d68ae9f33919d075e361491dc82e`, deployed as both
`d3d11.dll` and `dxgi.dll` in the game bin, both md5s verified equal to the artifact.

**Verified (pid 19320, cold start, no flags).** `depth SRV probe fmt=46 hr=0x0` ->
`depth reprojection AVAILABLE via SRV format 46 src=capture tex=0x43a078a4 1280x720`; every
resolve line `depth=true`. Mode 4 (`evidence/fix_sd4.png`) shows depth structure (geometry
silhouette, white sky) instead of uniform blue; mode 2 (`evidence/fix_sd2.png`) shows green
geometry / magenta sky instead of uniform blue. Note mode 4's known tuning state: LINEAR_VIS_FAR
= 200 compresses night-scene mid distances to near-black; that knob is documented in the shader
comment, not a defect. Game closed after the run.

## 2026-12-10 — §3/§4 mechanism: the accumulate is an inherent low-pass; misregistration is not the dominant cause

**Offline simulator.** `tools/analysis/taa_sim.py` + `tools/analysis/taa_diag.py` reproduce the resolve's
recurrence exactly as the shader writes it (`taa_resolve.hlsl:486-524`): EMA blend
`lerp(cur, clamp(hist), hw)`, 3x3 current-frame clamp, linear history sampling at
`p + Δ_k`, `Δ_k = J_{k-1} - J_k` (the same reprojected position `ClassifyReason` produces for
a static camera). Synthetic scene, exact registration, no depth/camera error.

**Results (W=320 H=180 ss=4, 48 frames, lap=mean|4c−neighbors|):**

| condition | result |
|---|---|
| constant scene, hw 0.5 / 0.9 | preserved exactly (mean 0.50000, lap 0.00000) — no artifact |
| hw sweep, jitter ON | lap 0.204 → 0.155 → 0.105 → 0.054 → 0.023 at hw 0/0.25/0.5/0.75/0.9 (ref 0.204): monotonic softening with hw |
| hw sweep, jitter OFF | lap 0.204 at hw 0/0.5/0.9 — **sharp at every hw** |
| frequency sweep | converged output is a LOW-PASS (frequencies eaten), not a shifted copy |
| converged vs truth | rms error ~10x the single-frame render error |

**Mechanism.** The history is re-sampled with linear interpolation at a sub-pixel offset that
cycles with the jitter phase every frame (`Δ_k` oscillates ±0.5 px across the 2x2 grid). Linear
interpolation is a low-pass; the EMA compounds that per-frame loss over its ~1/(1−hw) frame
window. Steady-state amplitude at frequency f is `(1−hw)/(1 − hw·g(f))` with `g` the
interpolation gain, so blur grows monotonically with hw and is worst at high frequencies — and
it is present **with mathematically exact registration**. The phase shimmer is the same cycle:
each jitter phase's resolved image is a slightly different (shifted, softened) copy, so the
output never locks to one image.

**Jitter-cancellation / prevUv audit (TAA_AUDIT §7.1 item 3) — done, math is correct.**
`ReconstructView` (hlsl:148-172) removes `gJitterCur` in NDC before unprojecting; `vp_prev`
bakes `J_{k-1}`; `jitter_check.py` measures reproj error 3.5e-15. The residual-offset
hypothesis (audit B4) is **not** the dominant cause of the blur.

**Reframing.** The game's hw=0.9/jitter-on blur (3.27 vs 7.02 native = 53% of ref) decomposes
into (A) the inherent low-pass above — scene-dependent, reproduced by the simulator — plus
(B) a reprojection-error component. The simulator's jitter-off case is perfectly sharp, but the
game's jitter-off capture is 4.89/7.02 = 70%: that 30% gap is component B (real camera/depth
reprojection error, or residual camera motion), which the simulator does not model. **The missing
in-game controls size A vs B**: TAA-off baseline (scene truth), hw sweep jitter-OFF (isolates B),
hw sweep jitter-ON (total). Controls are the next step; the fix follows from the split.

### Control results (2026-12-10, in-game, pid 8108, gazebo crop 500,250,700,370)

Night scene, single 27 s session (`tools/input/ctrl_sweep.py`), so all numbers are internally
consistent. **Caveat: FC3 has a day/night cycle — absolute gradient energies are valid only
within one short window; do not compare across runs separated by minutes.** The shape
signatures below are scene-robust.

| hw | grad jit-ON (frac of baseline) | grad jit-OFF (frac) |
|---|---|---|
| 0.00 | 6.101 (0.97) | 5.552 (0.88) |
| 0.25 | 5.367 (0.85) | 5.468 (0.87) |
| 0.50 | 4.710 (0.75) | 5.349 (0.85) |
| 0.75 | 4.202 (0.67) | 5.287 (0.84) |
| 0.90 | 2.938 (0.46) | 5.246 (0.83) |

TAA-off baseline (raw jittered frame): grad 6.318. Burst MAD: jit-ON mean 0.910 / max 1.297;
jit-OFF mean 0.002 / max 0.003.

Readings, matching the simulator decomposition:
- **jit-ON: monotonic softening with hw** (0.97→0.46). Component A (the accumulate low-pass)
  dominates: 54% of baseline gone at hw=0.9. Reproduces audit B1 and the simulator.
- **jit-OFF: near-flat** (0.88→0.83). Component B (reprojection/interpolation error) is small
  (~5-17%), weakly hw-dependent — the "misregistration" the audit suspected is real but minor.
- **Shimmer is phase-driven**: MAD 0.91 jit-ON vs 0.002 jit-OFF. A converged static output is
  stable; the cycling is the jitter phase leaking through.
- Static check: aligned-pair MAD on the gazebo crop 0.001/0.003 (grass crop sways 0.039/0.135,
  so the gazebo is the clean subject).

### Fix-candidate test (simulator, `taa_sim.py` primitives)

- **Coherent cyclic (box) accumulation** — average the last N raw frames at the *same* texel
  across the jitter cycle (the offsets ARE the temporal supersampling; do NOT re-align them to
  one world point, that double-bilinear and blurs): N=4 gives lap 0.0832 (0.407 of ref) and
  **phase-end MAD 0.000** — it kills the shimmer and is ~4x sharper than the EMA (0.092 of ref).
  But it averages raw texels across time, so it **ghosts on camera/scene motion**; the EMA's
  reprojection is what tracks motion. A motion-correct version needs per-frame reprojection of
  N history buffers (motion vectors), which TAA_AUDIT §7 defers.
- Therefore no accumulation swap is a free win: cyclic fixes static shimmer/blur but regresses
  motion; the EMA handles motion but blurs+cycles static content. The real fix is the
  reprojection-based cyclic accumulation (§7.3/§7.4 territory), not a one-line shader edit.

### Motion cost of the cyclic swap (simulator, correct ref = scene at the current camera)

RMS error vs the area-average target at the current camera position, 48 frames:

| camera speed v | EMA hw=0.9 | EMA hw=0.5 | cyclic N=4 |
|---|---|---|---|
| 0.0 (static) | 0.0210 | 0.0248 | **0.0205** |
| 0.25 | 0.0335 | 0.0307 | 0.0354 |
| 0.5 | 0.0315 | 0.0318 | 0.0341 |
| 1.0 | **0.0195** | 0.0230 | 0.0328 |

Static: cyclic ties EMA on RMS and is ~4x sharper on gradient energy with zero shimmer.
Motion: cyclic degrades ~1.7x at v=1.0 (raw-texel smear over the 4-frame window); the EMA's
reprojection tracks motion. So the cyclic swap is a static win / motion loss, and the
motion-correct cyclic (per-frame reprojection of N history buffers) is the only version that
wins both — it needs the motion-vector machinery TAA_AUDIT §7 defers to after items 1-3.

### Decision (2026-12-10)

§7.1's question is answered: the blur-shimmer root cause is **the accumulate scheme** (EMA +
2x2 cycling jitter + linear history resample = low-pass + phase cycling), **not** history
misregistration (component B measured at 5-17%, minor). The fix is therefore not a registration
patch but the accumulation refactor. Per repo sequencing (motion vectors deferred to after §7.1-3)
the motion-correct cyclic accumulation is the next structural step; shipping the static-only
cyclic as default would regress motion, so it is not shipped blind. No proxy source changed this
session; the deployed build is unchanged (`0616d68a`, HEAD 4921b1c). Game closed after the runs
per the new AGENTS.md GPU-contention rule.

### Fix design (approved: motion-correct cyclic accumulation) — spec, not yet shipped

Operator chose motion-correct cyclic. Clarified axes: motion correction = per-pixel displacement
for the history frames (depth + camera reprojection, i.e. the motion-vector machinery, computed
not necessarily stored); cyclic window = phase-invariance (N = jitter period = 4 for the 2x2
grid); Halton = jitter-pattern sharpness only, independent and later (§7.4).

Contained form (frame `k` is `gCurTex`, identity reprojection, so no ring slot for it):

- **Buffers (taa.rs):** mod-3 ring of 3 raw-frame color textures holding frames k-1, k-2, k-3
  (`ring[k%3] <- SRC_TEX` each present via the existing CopyResource path; modular indexing
  avoids shifting). A 3-deep VP history: `vp_prev` gives frame k-1; push it each present to also
  carry k-2, k-3. Create the 3 textures + SRVs next to HIST_COPY/SRC (owned refs, resize
  invalidation, HIST_VALID-style clear handling — copy those guards exactly).
- **cbuffer (TaaParams + HLSL b0):** add `float4x4 gViewProjM2[3]` (VP of frames k-1,k-2,k-3,
  transposed on upload like view_proj_prev) and `float4 gCyclic` (x = enable). Keep layout in
  lockstep between the Rust struct and the HLSL cbuffer (size_of memcpy depends on it).
- **Textures (HLSL):** `Texture2D gRing[3] : register(t3);` bound in `bind_resolve_srvs`
  (extend srvs to 7 slots, n_srvs up to 7; trace_srv_bind caps likewise).
- **MainPS cyclic branch** (runtime on `gCyclic.x`, after the diag modes): slot 0 = `gCurTex` at
  `uv`; slot j (1..3) = reproject `uv`+depth through `gInvViewCur` then `gViewProjM2[j-1]` to
  `uv_j`, sample `gRing[(...)]` linear, average the in-bounds samples; if none in bounds, take
  `cur`. No EMA, so no compounding low-pass and no phase cycling (the 4 samples span one jitter
  cycle). Depth-discontinuity rejection stays global for v1 (per-slot needs prev-depth ring).
- **Gate:** cfg bit (new FLAGS_A bit) so the EMA default is untouched until verified; verify
  in-game (static: shimmer MAD -> ~0, grad up toward baseline; pan: no smear) then flip default.
- **Expected:** static = sharp + phase-stable; motion = aligned (no raw-texel smear) because each
  slot is reprojected. Cost: 3 extra full-res textures + 1 copy/present + 3 VP uploads.

Not shipped this session: the refactor touches buffer lifecycle, cbuffer layout, SRV binding and
the resolve draw of a working proxy; shipping it unverified would risk regressing the resolve, and
the session's GPU budget favors closing. The spec above is mechanical to implement.

## 2026-12-10 (session 54) — cyclic accumulation implemented and measured: it runs, but does NOT reduce shimmer; root cause is base-VP jitter misregistration

Implemented the approved spec above, essentially verbatim: mod-3 ring of 3 raw-frame textures
(`RING_TEX`/`RING_SRV`, `ensure_ring` mirroring `ensure_source`, copied from `SRC_TEX` after the
resolve via the existing CopyResource path), a 3-deep `VP_HIST` pushed from `vp_prev` each present,
cbuffer `gViewProjM2[3]` + `gCyclic` (Rust struct field order verified byte-identical to the HLSL
cbuffer — both 16-byte packed, no padding), `bind_resolve_srvs` extended to 6 slots, and the
MainPS cyclic branch (current = slot 0 identity, ring slots k-1/k-2/k-3 reprojected through
`gInvViewCur` then `gViewProjM2[j]`, in-bounds samples averaged). Gated behind new FLAGS_A bit
`B_CYCLIC` (1<<17, `FC3_TAA_CYCLIC`), off by default so the EMA path is untouched. HLSL had to use
three separate textures `gRing0/1/2` (t3/t4/t5) instead of `Texture2D gRing[3]` — FXC rejects a
loop-variable resource index (X3511/X3512), so the branch is fully unrolled with literal indices.

Build/deploy: release i686, md5 `50bfd3302106ced99371ba87b4aa11d2`, deployed to all four loaded
copies (smoketest_bin d3d11/dxgi, game bin d3d11/dxgi) + the build artifact, all five md5s verified
equal. (Note: rustc 1.96 rejects a `LazyLock` static initializer for the nested-array `VP_HIST`
type; used the file's existing `OnceLock<Mutex<..>>` pattern instead.)

In-game verification (game launched `-Measure 1`, which arms the camera-decode probe via env —
`FC3_TAA_CAM`/B_CAM is what enables decode, NOT B_CAMPROV):
- `taa: cyclic ring 1280x720 fmt=87` appears once cyclic is armed; resolve runs #1→#24600 with no
  panic; depth auto-decides usable (DEPTH_MODE=2); camera decodes and publishes
  (`decodes=291485`, `camframe=1042/1041`, full pos/fwd/yaw/pitch) so `gResolve.w=1` and the
  cyclic branch is reachable.
- Shimmer measurement, daytime scene (mean brightness ~146), consecutive-frame mean-abs-diff on
  static-geometry crops, EMA (cyclic off) vs cyclic (cyclic on), 4 frames each: ratio 1.01–1.24
  (center 1.013, gazebo 1.058, terrain 1.237, full 1.149). **Cyclic does not reduce frame-to-frame
  variation** — it is equal-or-slightly-worse than EMA. The MAD is dominated by scene animation
  (clouds/foliage), so it cannot cleanly confirm a jitter-shimmer reduction either way.

Root-cause gap found (the reason the box is not phase-invariant): in the Unmap hook,
`camera::note()` decodes the camera **before** `camera::patch_jitter()` applies the jitter
(`taaproxy/src/thunks.rs:401/467` note vs `:485` patch_jitter). So the published VPs — `vp_prev`,
and therefore `VP_HIST`/`gViewProjM2` — are the **base** (unjittered) camera, while each ring frame
was rendered with its own jitter added. Reprojecting a ring frame through its base VP lands ~the
per-frame jitter (±0.25 px) away from where that frame actually put the world point, so the four
box samples do not align to one world point at four jitter phases. The same base-VP gap applies to
the EMA depth reprojection (`gViewProjPrev`).

Next step (not done): make the cyclic reprojection jitter-aware — either compensate each ring
slot's reprojected UV by that frame's jitter offset (the 2x2 grid is deterministic, `grid[k%4]`,
so the shader can derive ring jitter without new uploads), or publish the jittered VP (decode after
patch_jitter — but that also changes the EMA path). Then re-measure on a controlled/static scene
(no animated clouds/foliage in the crop) to confirm phase-invariance.

Default change (now BUILT + DEPLOYED): `cfg.rs` defaults B_TAA and B_JITTER **on**
(`env_ne0(.., true)`; `FC3_TAA=0`/`FC3_TAA_JITTER=0` disables) — a TAA mod whose resolve ships
disabled does nothing, and TAA-on/jitter-off is inert. Rebuilt release i686, md5
`1ae9371594743d37e7c4dd9e7690a19d`, deployed to all five copies (md5s verified equal). Verified in
game with a plain launch (no env, no `-Measure`): startup logs `taa=1 jitter=1`, the resolve runs
from boot (#1800+) without being enabled, and no `cyclic ring` (cyclic stays opt-in). Cosmetic:
the startup line still reads "env overrides:" although taa/jitter now come from the defaults, not
the environment — pre-existing label, not fixed.

## 2026-12-11 — plain launch leaves B_CAM off; control matrix re-confirmed; session 54's base-VP claim disproven

**A plain launch does not arm the camera decode.** `launch_game.ps1` with no `-Measure`/env starts
`FLAGS_A=0x10401` — B_TAA|B_JITTER|B_DUMPGATE but **not** B_CAM (1<<8). `watch_enabled()` =
`cfg::cam_watch()` = `flag(B_CAM)`, seeded `env_ne0("FC3_TAA_CAM", false)`, so `note()` never runs:
`taa: cam ... watch=false valid=0 decodes=0`, and the resolve logs `mode=off` with no VP to
reproject through. The first ctrl_sweep of the session measured the raw frame (grad flat ~4.8,
MAD ~0) — invalid. Enabling B_CAM live (`tools/input/cfg_knobs.py --flags 0x100` on section
`Local\FC3TAA_Cfg`) starts the decode within a frame (`decodes` climbing 59k→297k,
`camframe=822/821 cur/prev`, `stale=no`, `patch=ok:3369`, full pos/fwd/yaw/pitch), `upload_params`
then sets `p.resolve[3]=1.0` and the temporal path is live. Session 54 armed decode via
`-Measure 1`; a plain launch does not — decide whether the shipping default should arm it.

**Control matrix re-confirmed** (pid 23248, gazebo crop 500,250,700,370, B_CAM on, same tool):
TAA-off baseline grad 7.679. hw sweep jit-ON 1.00→0.91→0.87→0.75→0.62 of baseline (monotonic
softening); jit-OFF 0.99→0.99→0.98→0.97→0.96 (near-flat). Burst MAD jit-ON mean 1.38 (vals
0.8-1.87), jit-OFF mean 0.003. Shape signatures identical to §1335's pid-8108 run: component A
(the inherent accumulate low-pass) dominates jit-ON, component B is small, shimmer is phase-driven.

**Session 54's base-VP root cause (§1477) is wrong — do not re-litigate.** Its argument: because
`note()` decodes before `patch_jitter()`, the published `vp_prev`/`VP_HIST`/`gViewProjM2` are the
base camera. But `take_for_present` does not publish the decoded camera — it rebuilds:
`cur = build_vp(&cam, jitter_ndc(k))`, and `build_vp` (camera.rs:820) bakes the offset into
P[0][2]=-jx, P[1][2]=-jy before composing P*V. `vp_prev` is the previous present's `cur`, so it
carries the previous frame's jitter; the frame index is read pre-advance precisely so the patcher
and the rebuild agree on which offset was rendered. This is what §1335's prevUv audit already
established (`vp_prev` bakes J_{k-1}, reproj error 3.5e-15 via `jitter_check.py`) and what the
shader depends on (`gJitterPrev` stays zero; `ReconstructView` removes `gJitterCur`). The
base-VP/misregistration hypothesis is disproven at the code level; §1335's conclusion stands —
misregistration is not the dominant cause of the blur.

**Open (unchanged from §1335):** the fix is the reprojection-based cyclic accumulation
(§7.3/§7.4), not a shader one-liner. Session 54 shipped the motion-correct cyclic (B_CYCLIC) but
its in-game measurement was inconclusive (daytime scene, MAD dominated by clouds/foliage). The
controlled re-measure it called for — static gazebo crop, EMA vs cyclic MAD — is still owed.

## §Confidence-weighted moving history — A/B at 1920x1080 (2026-12-19)

Audit item 2 (`evidence/fc3_confidence_1080/`). `tools/taa_resolve.hlsl` `AddMotionHistory` now
multiplies each depth-accepted tap by `conf = saturate(1 - 2*maxChannelAbsDiff(tapLin, curLin))`
and accumulates `sum += tap*conf*tapLin; weight += tap*conf`; `ResolveMotionGrid` seeds
`sum = curLin`. Moving branch only; the static phase-repeat roof path is untouched.

**Method.** No 2560x1440 mode exists on this display, so the run is native 1920x1080 and the
1440p weapon/foliage probe baselines are unreachable. Both sessions load the same save and run
the identical scripted input (`sample.py`: fixed per-frame `look` deltas, four phases static /
turn-right / settle / turn-left) from the same spawn, so the sweep is comparable between builds.
Scene is the safehouse interior the camera is boxed in: bright fluorescent strip, GUNS FOR SALE
sign, window slats, crates. Crops are HUD-free (`scene` 520,60,1900,760; `sign` 930,200,1180,440).

**Result: the term is inert here.** Per-phase on/off metrics (`analyze.py`, `metrics.json`):

| phase | grad on/off | tstd on/off | fdelta on/off |
| --- | --- | --- | --- |
| static | 1.741 / 1.750 | 0.574 / 0.635 | 0.210 / 0.217 |
| turn-right | 1.750 / 1.757 | 19.682 / 19.736 | 6.517 / 6.528 |
| turn-left | 1.403 / 1.416 | 20.294 / 20.336 | 6.861 / 6.878 |

On-vs-off pixel difference on the moving phase: mean 0.39 RGB8 levels, p99 4. `side-by-side.png`
and `turn-left-ab.gif` (on above off) show no visible difference. Interpretation: in this scene
every depth-accepted tap already agrees in color, so `conf` stays near 1 and the weighting changes
essentially nothing. The controls that would exercise the term — the weapon swap (color change at
valid depth) and a lighting change with valid depth — are not reproducible from this position: the
weapon is not visible in any heading and the camera cannot leave the shack.

**Decision: kept.** Measured cost is negligible (all three metrics within 0.5% on/off) and it is a
guard against the observed stale-color failure, but its benefit is unmeasured. Re-test against a
scene that changes color with valid depth (outdoor foliage, weapon swap) before claiming a win.
