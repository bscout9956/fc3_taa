# Motion vectors — investigation, implementation and verdict

Branch `motion-vec`, 2026-12-19. Evidence: `evidence/fc3_motionvec_1080/`.

Question: can motion vectors improve the mod's temporal resolve, and if so how should
the proxy obtain them?

**Verdict.** The current opt-in estimator infers object motion from recent color and
depth. The proxy's camera and render hooks supply its inputs. The estimator reads no
engine-provided object velocities, transforms, or bones. The engine census found no
named velocity render target. It cannot rule out an unnamed resource.

## 1. Engine resource census

Censuses over the 40 MB `bin\FC3_d3d11.dll` string table (byte-oriented, symbols and
config keys alike):

| pattern | hits |
|---|---|
| `[A-Za-z_]*[Vv]elocit[A-Za-z_]*` | Havok physics symbols (`hkp*`) only, plus the motion-blur provider's `VelocityClampMultiplier` |
| `MotionBlur\|VelocityClamp\|PreviousView\|VelocityBuffer\|MotionVector\|PrevDepth\|PrevZ\|VelocityRT` | `CPostFxMotionBlurParameterProvider`, `PreviousViewMatrix`, `PreviousViewProjectionMatrix`, `VelocityClampMultiplier`, `NumSamples`, config strings `gfx_disablePostMotionBlur`, `MotionBlurOverride` |
| `Flow\|MotionBuf\|MotionTex\|OpticalFlow\|VelBuf\|PrevBuffer\|PrevColor\|PrevDepth\|HistoryBuffer\|AccumBuffer` | one hit, `FlowerGirl` (a character name) |

The named previous-view inputs belong to the motion-blur post effect and describe
camera motion. See `docs/GHIDRA_FINDINGS.md` §2b for the provider inspection.

## 2. What the existing resolve already compensates

The Motion Grid resolve reprojects every history slot through *that slot's own*
view-projection and checks each tap against its frame's depth (`tools/taa_resolve.hlsl`,
`AddMotionHistory`). For static geometry that reprojection is exact — camera translation
and rotation carry no residual for a motion vector to fix. The residual error a motion
vector could compensate is therefore **independent object motion only**: foliage in wind,
a fan blade, an animal, a vehicle.

## 3. The implemented stage (opt-in)

Estimates object motion per pixel from the history ring itself; no engine source needed.

- **Switch.** Shared-section words `OFF_MOTIONVEC = 40`, `OFF_MVRAD = 44`
  (`taaproxy/src/cfg.rs`); env seeds `FC3_TAA_MOTIONVEC` (default `0.0` = off) and
  `FC3_TAA_MVRAD` (default 3 px, clamped 1–8); launcher `-MotionVec` / `-MvRad`;
  runtime verbs `tools/input/cfg_set.py motionvec <0|1>` and `mvrad <px>` so an A/B can
  run inside one session.
- **Upload.** `TaaParams.motion_vec[4]` = {enable, radius, depth weight 1.0, colour
  weight 0.5} → cbuffer `float4 gMotionVec` (`taaproxy/src/taa.rs`,
  `tools/taa_resolve.hlsl`).
- **Estimator** (`tools/taa_resolve.hlsl`, `DEPTH_REJECTION == 1` block):
  `ObjectMotion` reprojects the pixel into ring slot 0 and early-outs when that position
  already holds geometry with matching depth and color. Otherwise `SearchMotion` scans
  a `(2r+1)²` window. It rejects candidates outside the depth tolerance or foreground
  mask, prefers smaller offsets, and requires a low-cost match that improves on the
  direct tap. Offsets use texel-center coordinates. The same estimate is scaled by the
  gap to each slot, which assumes constant screen-space velocity over three frames.
- **Diagnostic.** `SHOWDEPTH=6` cannot validate the estimate as currently wired.
  Enabling the marker bypasses the normal pre-HUD path and leaves its history ring
  unbound. The normal resolve's probe records bit 128 when it searches and bit 256
  when it produces a nonzero offset. These bits describe estimator activity.
- **Build state.** Clean i686 deploy, md5 `f356ad4c95c82a6868ee3279e8fdb855` identical in
  the build output, `smoketest_bin\d3d11.dll` and the game bin; `run_tests.ps1 -Part rust`
  and `-Part smoke` pass.

## 4. Original measurements

Scene: the loaded save's hut interior, 1920×1080, camera levelled. A 360° yaw sweep, a
walk sweep and an interact test found **no independent object motion** in view — only the
vendor ("Hold E to interact"), walls, and a tarp. The object-motion evidence elsewhere in
this repo — the outpost foliage trials (east of Amanaki Town) and the Amanaki Town fan
trials — was captured in other sessions from save spots this reload did not reproduce.

| measurement | off | on | reading |
|---|---|---|---|
| resolve A/B at same pose, MAD (0–255) | — | — | off-vs-on **0.4442**; same-arm control (on vs on2) **0.4410** → the arm difference is inside scene noise |
| pixels differing >8 levels | — | — | 0.193% (off-vs-on) vs 0.172% (control) |
| diff map | — | — | unstructured specks, no ghosting or structured residue (`resolve-off_vs_resolve-on.diff.png`) |
| frame time, HUD Frame Time window (OCR) | 12.15 / 12.16 / 12.11 ms | 12.37 / 12.43 / 11.95 ms | within noise; the search does not run on static geometry, so the early-out makes the stage free here |
| MV field, `SHOWDEPTH=6` | olive | olive | byte-identical frames (`mvfield-off.png` / `mvfield-on.png`): the estimator returns zero everywhere in this scene — the diagnostic path executes, the search never fires |

The inertness is the design working as intended, not a failure: with exact camera
reprojection the early-out suppresses the search wherever the direct tap already matches.
It also means a static-scene A/B can never show either a benefit or the search's cost.

### Second attempt — the Amanaki save (2026-12-19, operator-loaded, 2560×1440)

Two scenes, each blocking the measurement for a different reason
(`evidence/fc3_mv_fan/`):

- **Indoor, fan in frame.** The ceiling fan is *static* in this session: the blade box
  (990,550)–(1580,880) is byte-identical between frames 0.4 s apart (MAD 0.0000), full
  frame MAD 0.0043. A 360° sweep found a second stationary fan. Neither fan exercised
  independent motion, and the flat debug field did not validate the estimator.
- **Outdoor village.** Real object motion is present: over 0.4 s the canopy box
  (1700,40)–(2500,420) differs by MAD 1.1407 (3.9% of pixels >8 levels) and an NPC box
  by 1.5431 (5.4%). But the resolve's depth reads `1.0` at every pixel there:
  `SHOWDEPTH=4` paints white and `=6` paints black (the `depth < 1.0` guard fails), while
  `logs/proxy.log` reports `resolve … depth=true` and two capture sources
  (`0x6d50f064`, `0x6d509624`) copying into the same slot (`dst=0x6df790e4`) every frame.
  With no usable depth, `SearchMotion` skips every candidate as sky and returns zero, so
  the stage cannot fire outdoors in that session — and the depth-checked motion path is
  equally blind there. This is the depth-capture rotation of
  `docs/CURRENT-ISSUES.md` open issue 8, not a motion-vector problem.

## 5. Original coverage and remaining validation

- The original static captures showed no visible change. The flat vector diagnostic
  was inconclusive because it did not bind the history ring.
- Its benefit exists only where geometry moves independently of the camera. No such scene
  is reachable from the available save, and the object-motion scenes this repo measured
  before (Amanaki Town fan, outpost foliage east of the town) used save spots this reload
  did not reproduce.
- The search's cost on moving content is unmeasured; it is bounded by `(2r+1)²` texture
  taps per pixel, which at the default radius 3 is 49 taps × 2 textures per pixel per
  resolve.
- **Decision:** ship off by default; keep as an opt-in experiment (`-MotionVec`,
  `FC3_TAA_MOTIONVEC=1`). Do not enable it as a default until an object-motion scene can
  be captured and the A/B repeated on it. **Blocker:** validation is unreachable on two
  independent conditions — the indoor scenes reachable have no moving geometry, and the
  outdoor scenes that do have motion read depth `1.0` at every pixel, which disables both
  the stage and depth rejection there (open issue 8). Fixing the outdoor depth capture is
  the prerequisite for any outdoor motion-vector measurement.

## 6. Re-running

```bash
pwsh -NoProfile -File tools/launch_game.ps1 -MotionVec   # arm the stage
./harness/.venv/Scripts/python.exe tools/input/cfg_set.py motionvec 1   # same-session toggle
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/grab.py <pid> out.png
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/analyze_ab.py a.png b.png control.png
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/hud_fps.py shot.png   # F10 opens the HUD
```

For a 1440p weapon-swap A/B without moving the camera, launch with
`-MotionVecProbe -NoWeaponMask -ResolveComparison <directory>`. Create `off` and `on`
under the capture directory. In each mode, select the same starting weapon and run
`evidence/fc3_weapon_1440/trigger.py <pid> <slot-key-hex> <directory-for-mode>`.
The weapon mask is disabled for this test so the foreground reaches the estimator.

The review build compiled and deployed cleanly. Its deployed DLL matched the output
hash `4FB8B38F2CE179487E70AABB3FFD892C`. The Rust suite and D3D11 smoke test passed.

## 7. Live 1440p weapon swap

The outpost east of Amanaki loaded after launcher sign-in. Both runs used the same
position outside the safehouse, with no camera input, a 3 px radius, and the foreground
mask disabled for the diagnostic. Daylight was unlocked. Each run captured 32
raw/resolved pairs across four jitter phases. All 64 pairs used the pre-HUD depth path
with a fresh camera and no HUD fallback. The slot-1 input went in after pair 6 in both
runs. The raw sequences show the same weapon swap and closely matched poses.

At pair 21, phase 3, the 950 × 760 crop included the weapon and surrounding ground.
With vectors off, the search and estimate counts were zero. With vectors on, 96,351
pixels searched, 47,515 produced an offset and used history, and 42,273 of those had
resolved RGB different from raw RGB. The crop includes moving foliage, and these
counts measure activity rather than whether the estimated correspondence was correct.

The doubled red scope reflection and the arm and gun trails remained visible in both
resolves. On a scope crop, the mean resolved-to-raw RGB difference was 4.37 levels
with the estimator off and 4.03 on. On the arm it was 5.77 off and 5.87 on. These
figures describe the selected frames. The separately captured raw images differed by
1.76 and 4.15 levels in those crops, respectively, so the small differences do not
establish a quality win. Keep the estimator opt-in and retain the default weapon mask.

Evidence is in `evidence/fc3_mv_review_1440/`: `comparison.png`,
`measurements.json`, and both sets of raw, resolved, depth, and history-probe files
under `trace/`.

## 8. Native inputs captured at 2560×1440

Two four-frame render traces at the same outpost used the default weapon and arm mask.
The ordinary pass census and the targeted camera-turn trace with native motion blur on
are under `evidence/fc3_native_motion_1440/`. Motion blur was enabled only for the second
session. The observations cover the immediate-context graphics draws and sampled
pixel-shader bindings in this configuration.

- **Native blur derives camera motion.** Its captured pixel shader reads current depth,
  source color, and a scalar PostFX mask. It reconstructs position from depth, projects
  it with current and previous view-projection, subtracts the projected positions,
  clamps the resulting offset, and samples color. It writes blended RGB to one color
  target. The PostFX mask changes sampling weights and count. It does not provide
  a displacement. See `transforms/ps-0x68858af8.asm`, lines 66–74 and 110–150,
  and `transforms/phase-3.txt`, event 5226.
- **No reusable geometry velocity surface was found.** The weapon and arm deferred
  draws use four full-resolution color targets. The fourth is single-channel R8
  typeless storage. The captured arm pixel shader moves one scalar to that target;
  the weapon shader also writes a scalar. The native blur inputs do not include
  any of these as a velocity texture. This traces the observed passes and does not
  rule out resources in unobserved renderer configurations.
- **The viewmodel has the necessary current-pose inputs.** Comparing the RGB8 target
  before and after draws identified the weapon (5,076 indices) and arm (9,549 indices).
  Their vertex shaders both declare `_WorldMatrix` in `cb0`, the camera block in `cb1`,
  and `_BlendMatrices[48]` in `cb3` (2,304 bytes). Both shaders dynamically index the
  palette using vertex inputs. The engine supplied distinct palettes. Across frames
  6839–6842 the weapon world matrix changed while its finite palette matrices stayed
  identical. The arm world matrix changed and all 24 finite arm palette entries
  changed on each transition. The other entries contained nonfinite values and
  were excluded from this comparison.

For a viewmodel velocity pass, retain the matching prior draw's object transform,
blend palette, and viewmodel projection. Evaluate the original vertex positions from
the mesh's vertex weights and bone indices with both snapshots, rasterize current
coverage, and write previous-screen-UV minus current-screen-UV in a consistent jitter
convention. The pixel history lookup also needs previous visibility and matching
mesh identity. A weapon swap or newly uncovered pixel can lack a valid predecessor.
The sight aperture may need its own material coverage because its world depth does not
describe the sight. These traces preceded the velocity prototype in §9.

To reproduce the capture, create empty `trace-geometry` and `trace-vertex` marker
files in the `-RoofTrace` directory before launch. At 2560×1440, write a crop rectangle
of at most 160×160 pixels to `trace-crop` to arm the four frames. For a constants-only
capture, write the verified decimal draw counts into `trace-geometry` before launch.
Use the crop changes and shader signature to identify draws. A count alone is useful
only as a diagnostic filter.

## 9. Viewmodel vector prototype and same-frame A/B

`-ViewmodelProbe -ResolveComparison <trace>` replays recognized opaque shotgun,
rifle and arm draws into a private vector/depth target. It retains each matching
previous draw's copied object and viewport constant buffers, and the bone palette
for skinned draws. The replay uses the game’s indexed geometry and its observed
vertex transforms. It records previous UV minus current UV including each pose’s
actual jitter, the replay depth, and a per-draw history identity. Part identity
includes the geometry buffers and indexed draw range. Reappearing or changed draws
start without history. The rigid rifle shares its shader with world geometry, so
the prototype additionally filters it by the traced index counts and viewmodel
camera binding. This is a capture-only hook.

The final outpost test recorded 32 pre-HUD pairs at 2560×1440, with the 1.5-unit
weapon mask enabled in every frame. The local rerun had stopped at 1920×1080.
The completed run used the shotgun-to-scoped-rifle input after pair 6, with no
camera movement during the capture and Windows scaling at 125%. The deployed DLL
matched build hash `D710D7FB3A333E8F2BA2ACDF184B7080`. All 85 Rust tests passed.

The A/B is offline on identical inputs. A is the regular masked resolve. B blends
the current raw pixel with one reprojected raw frame only where both samples pass
the foreground-mask, draw-identity, and depth checks. Uncovered and rejected
samples keep A. The debug PNGs show accepted motion direction by hue, surface
samples without accepted history in amber, and replay fragments that fail the
current surface check in magenta.

- At pair 16 during the rifle raise, 473,385 pixels in the displayed crop
  accepted history. Their prior raw RGB error against current raw dropped from
  17.51 levels at fixed screen coordinates to 4.08 levels after reprojection.
  This measures history alignment on the accepted set. It is not a quality
  metric against the default mask.
- Pairs 9–13 accepted zero history through the transition. The A/B images remain
  close because the default mask already excludes most visible arm and weapon
  ghosting. On pair 8 the outgoing reflex lens leaves a faint orange trail in
  both resolves. The prototype does not track the transparent sight material.

Full comparison, per-frame measurements, vector PNGs, and original captures are
under `evidence/fc3_viewmodel_vectors_1440/final/`. Regenerate the comparison
with `evidence/fc3_viewmodel_vectors_1440/review_vectors.py <capture-root> --pairs 8 15 16 21`.

## 10. Reflex sight coverage and history rejection

The 1440p post-lighting draw trace isolated the circular shotgun sight's red-orange
rim. The same indexed draw appeared in all four phases. It emits 192 indices to
the HDR scene target, using pixel shader hash `2397d27fde20d33d` and vertex shader
hash `d75f2e75490bbc23`. The before/after color difference covers the rim while
leaving the scene visible through the aperture. Paired snapshots and shader
assembly are under `evidence/fc3_reflex_sight_1440/discovery/`.

`-ViewmodelProbe -SightProbe -ResolveComparison <trace>` adds a second, offscreen
Motion Grid output to the existing weapon-swap capture. It compares the identified
draw's HDR color before and after in each of four consecutive presents. The
alternate resolve keeps current color under the current rim and rejects older
taps where the rim contributed at the tap's own coordinates. Duplicate matching
draws and missing present stamps leave that slot unarmed. The normal live output
retains the default weapon mask. The diagnostic uses a large paired HDR array.
The capture does not establish a shipping implementation or frame cost.

The final test recorded 32 pairs at 2560×1440. A uses the normal masked resolve.
B is the in-game GPU's offscreen sight variant. C uses the identical B images
with the earlier offline opaque-geometry vector blend where its history passed
validation. On pair 9 the outgoing sight was gone and the normal resolve left its
orange crescent over the fence and grass. The sight variant rejected 10,419
history pixels on that frame. Mean RGB difference from current raw in that
region fell from 5.20 to 0.79 levels. C contributed zero pixels on that frame,
and the rifle and arm crops in later frames showed no clear visual win over B.
The separate ground control saw no difference above one RGB8 level across
4,198,400 A/B pixel samples. The exact comparison includes BGRA8 versus
floating-point output quantization. This test covers the circular shotgun
material.

The build hash was `CE6468CDE698ED2E36A753CA3BB95B08`. All 85 Rust tests passed.
Evidence is in `evidence/fc3_reflex_sight_1440/ab/`, including `rim-zoom.png`,
`comparison.png`, `measurements.json`, and captures in `trace/`. Regenerate with
`evidence/fc3_reflex_sight_1440/review_swap.py <comparison-root>`.

The outpost save's map showed no fast-travel markers, including with TAA paused.
The operator later teleported to the spinning fan for the targeted trace below.

The rectangular rifle sight was traced at the same 1440p outpost. In all four
phases, the 168-index rim draw (`d75f2e75490bbc23` VS, `2397d27fde20d33d` PS)
was followed by 132-index edge and 186-index glass draws (`985261cc30dcd0da`
VS, `40d733f409eb88bb` PS, start indices 3198 and 3330). Before/after HDR
snapshots isolate the aperture contribution in the last draw. The capture-only
probe brackets the sequence from the rim to the glass on the same color target.

The fixed-camera rifle-to-shotgun swap saved 32 paired pre-HUD frames with the
1.5-unit weapon mask in both outputs. On pair 9, the old red rim and dark glass
footprint visibly recede from the fence. On pair 10, 30,226 pixels rejected
older sight history, and their mean absolute RGB8 error versus current raw fell
from 3.48 to 0.94 levels. A separate ground crop had no sight decisions and a
maximum A/B difference of one RGB8 level across the run. Evidence is in
`evidence/fc3_rect_sight_1440/`, including `discovery/sight-draws.png`,
`ab/rectangular-sight-zoom-pair-09.png`, `ab/rectangular-sight-zoom-pair-10.png`,
and `ab/measurements.json`.

The clean build (`7D5EFFB47481B651C34BB02F12ECB5C3`) passed the D3D11 smoke
test. The sight path is still capture-only. Its paired HDR array uses 225 MiB
at 1440p, and pixels affected by the current sight use current color without
temporal smoothing. A live implementation needs a compact mask and a check
for shimmer through the aperture while aiming and panning.

## 11. Amanaki spinning fan draw

At 2560×1440 with no camera input during capture, paired render-target snapshots
isolated the moving blades to the same indexed 756-index draw on frames 7239–7242.
The draw changed 7,638, 7,417, 7,239, and 8,106 pixels in the 150×145 blade crop.
Successive draw coverage changed at 1,607, 10,126, and 9,541 pixels. The frame
images and exact changed-pixel silhouettes are in
`evidence/fc3_rigid_prop_1440/fan-draw-coverage.png`. The trace identifies the
G-buffer draw and constant-buffer slots 0–3. It did not log this draw's vertex
shader bytecode or contents because the first shader bound with that pixel pass
was a different vertex shader.

For a pose trace, write `756` into `trace-geometry` and leave `trace-vertex` present.
This captured vertex code and constant buffers 0–3 directly at the selected draw
on frames 3867–3870 after the operator returned to the same spinning fan, with
the weapon mask on and no camera input. Of the draws with 756 indices, one color
draw per frame matched the earlier G-buffer signature with the slot-3 palette.

The fan uses the same vertex shader bytecode as the traced skinned shotgun draw
(FNV-1a `a38f7cd233bce12b`). The shader reads vertex weights and bone indices,
combines rows from `_BlendMatrices[48]` in `cb3`, applies `_WorldMatrix` in `cb0`,
and projects with the viewport matrices in `cb1`. The object and camera view
matrices were byte-identical across all four frames. Only palette entry 0 changed.
Its basis remained orthonormal with determinant near +1 and rotated about local Z
by 1.58°, 18.00°, and 12.76° across the captured transitions. The trace performs
synchronous readback, so these intervals do not measure ordinary fan speed.

The blades use a rigid rotation encoded in a bone matrix. The vertex DXBC,
disassembly, constant buffers, and `transform-measurements.json` are under
`evidence/fc3_rigid_prop_1440/pose/`.

### Capture-only fan vector prototype

`-FanProbe -ResolveComparison <new-directory>` enables the 2560×1440 fan probe
with adaptive Motion Grid and the weapon mask on. Once facing the spinning fan,
place an empty `start` marker in the comparison directory to save 32 paired
frames. The probe matches the traced vertex shader, 756-index draw, and 1440p
G-buffer color target. It reuses the indexed skinning replay with copies of the
previous draw's bone palette, object constants, and jittered camera constants.
History requires matching geometry in consecutive frames. Multiple candidates
in one frame suppress its vector file and break the pose chain.

The `*-fan.f32` capture stores four floats per pixel. RG is previous UV minus
current UV, B is the replay's current device depth, and A packs the mesh ID and
previous depth. Zero A is uncovered and negative A marks invalid history. The
paired capture also saves world depth, raw color and the masked pre-HUD resolve.
The fan replay uses a private depth target, so the captures still need a
current and previous world-depth check before using the vectors to blend
history. The prototype is capture-only.

The live 1440p run saved 32 frames (1830–1861) with one fan draw per frame
and the 1.5-unit weapon mask active throughout. Over the 31 transitions with
both frames saved, 2,611,713 of 2,638,441 valid vectors (99.0%) landed on the
same fan draw at matching previous depth. Keeping the same pixel coordinates
matched 579,124 (21.9%) under the same check. Frame 1847's overlay shows the
vectors on all five blades, with their endpoints on the blades in the earlier
frame. The stationary hub and ceiling are outside the fan replay. This test
checked alignment and gathered inputs for a resolve comparison.

The debug image, per-frame measurements, and capture files are under
`evidence/fc3_rigid_prop_1440/fan-live/`. Regenerate the image with
`evidence/fc3_rigid_prop_1440/review_fan.py evidence/fc3_rigid_prop_1440/fan-live/trace`.

### Offline fan resolve A/B

A uses the saved pre-HUD Motion Grid output. B uses a 50/50 linear-light blend
with one previous raw frame on blade pixels, after checking the current depth
and the previous draw identity and depth at each bilinear tap. Where the fan
has moved away, B removes only the older blade taps Motion Grid accepted and
reweights the remaining taps. Outside those two regions B uses the saved
output. The 1.5-unit weapon mask is active in both variants.

Across 29 frames with a complete saved three-frame history, the mean absolute
RGB8 difference from the current raw frame fell from 3.07 to 0.38 on the
2,420,679 blade samples where reprojection was accepted. It fell from 2.14 to
0.52 on the 2,508,295 samples where old blade taps were removed. The zoom shows
ceiling texture bleeding through the blade and a blade silhouette left on the
ceiling in A, both reduced in B. The same-position replay of A agreed with
the saved GPU output within 1.5 RGB8 levels at every pixel considered for tap
removal. Raw is a reference for trails in this fixed-camera sequence. This A/B
does not measure temporal edge stability or performance of a live integration.

See `fan-resolve-ab.png` and `fan-resolve-ab.json` in
`evidence/fc3_rigid_prop_1440/fan-live/`. Reproduce with
`evidence/fc3_rigid_prop_1440/compare_fan_resolve.py evidence/fc3_rigid_prop_1440/fan-live/trace`.

The map route worked from the outpost save. Open the map with M, middle-click
to center on the player if the map opens blank, then zoom out and pan west and
north. Amanaki Town is near map coordinates X 426, Y 742. Its yellow fast-travel
marker overlaps Knife Throwing. Zoom in and hover the lower-right side of the
yellow marker until the Amanaki Town tooltip appears, then press Enter and
confirm. Fast travel loads directly into the room with the fan. The arrival is
recorded in `evidence/fc3_rigid_prop_1440/fan-live/amanaki-arrival.png`.

### Live fan resolve

`-FanResolve` enables the fan path in the pre-HUD 2560×1440 adaptive Motion Grid
resolve with the weapon mask on. It keeps four present-stamped fan textures.
Visible blades sample a previous raw frame using the last bone transform. The
resolve checks the draw identity and depth at each bilinear tap and uses current
color when the previous surface cannot be verified. For pixels the blade has
vacated, the existing world resolve rejects historical blade taps at their own
coordinates. The pre-HUD, valid-depth and consecutive Motion Grid history
requirements gate the live shader.

Launch with `-FanResolve -FanClip <directory>` to enable the same-frame recorder.
Once the camera is settled, write `left top right bottom` in `<directory>/start`
to capture an even-sized crop. A is a second GPU draw using the normal shader,
and B is copied from the live pre-HUD result. Both use the same raw inputs,
history and 1.5-unit weapon mask.

The Amanaki run on build `F9CC1666D6C618D4771B626C8D48BD9F` recorded 180
consecutive pairs at 2560×1440, presents 11624–11803. On pixels changed by
the live variant, the RGB8 error against the current raw frame fell from 1.22
to 0.21 levels. Within one pixel of a high-contrast raw edge where the variants
differed in either frame, the frame-to-frame change in the signed RGB residual fell from
4.05 to 1.28 levels. This measures temporal artifacts introduced by the resolve
relative to raw, including trails. Aliasing present in the raw frames is outside
that measurement.

`evidence/fc3_rigid_prop_1440/live-resolve/` contains the paired clips, a still,
the measurements, and `source-frames.zip` with the three lossless raw streams.
The side-by-side clip uses the same shadow lift on both sides. Extract the
archive in that directory, then regenerate with
`evidence/fc3_rigid_prop_1440/review_live_fan.py evidence/fc3_rigid_prop_1440/live-resolve`.

### Reusing native vectors for world objects

`-FanResolve` uses the built-in Amanaki rule. To enable a custom profile, use
`-ObjectVectorRules <file>` with one traced draw per line. Both switches are
opt-in and select adaptive Motion Grid with the weapon mask on. If the mask is
turned off during play, the native object resolve falls back to normal Motion
Grid.

```text
# vertex-hash        layout   index-count start-index base-vertex instance-source
a38f7cd233bce12b     skinned  756         0           0           single
```

Use the hexadecimal FNV-1a vertex shader hash and the exact parameters of the
indexed draw. `rigid` uses the object and camera constants. `skinned` also uses
the current and previous three-weight bone palettes. Both layouts require the
traced packed vertex data, projection conventions, and full-size slot-0 world
G-buffer pass at 2560×1440. Position paths that add wind, morph targets, or other
deformation need their own replay support.

Use `single` for a draw known to occur only once per frame. For shared geometry,
use `object-cb` or, on skinned draws, `bone-cb` after verifying that the chosen
constant buffer is stable across frames and distinct per object. Geometry and
buffer identities are retained across consecutive presents. Duplicate identities
and excess draws invalidate the vector target and restart pose history. The
resolve checks both current and previous scene depth before accepting object
history. Profiles can mix supported rigid and skinned draws. Additional draws
need their own trace and visual validation before use in gameplay.

### Amanaki Rakyat trial

`tools/object_profiles/amanaki_rakyat.rules` lists the 17 draw ranges traced
on the blue- and green-shirted villager variants. The 1440p crop traces isolated
their materials by the pixels each draw changed. The observed skinned layouts
used three blend weights and a 48-matrix palette. For example, the green-shirt
torso used `e8d9d3694e695620`, 7,863 indices starting at 2,316, and the same
slot-3 buffer across four consecutive frames while all 48 matrices changed.
The `d891ad7e48b5bad9` materials omit an object-position offset that was zero
in both traces. The profile is scoped to these traced draws and mesh LODs.

For the same-frame A/B, launch with `-ObjectVectorRules
tools/object_profiles/amanaki_rakyat.rules -ObjectClip <directory>`. Write
the crop rectangle into `start` once the NPC enters the walking lane. The
recorder keeps the 1440p pre-HUD inputs identical, uses the normal Motion Grid
shader for A, and saves the live result as B. The timing CSV identifies frames
where vector textures were available. The weapon mask remains on for both draws.

The initial walking sequence in `evidence/fc3_rakyat_1440/walk-ab/` contained
180 paired frames. Normal and experimental RGB were identical in the walking
lane, including the 86 frames with object textures bound. A subsequent
published-depth probe at the same viewpoint measured depth values from
0.940586 to 0.999432 across 32 frames, with no far-plane pixels in the walking
crop. The separate full-screen depth marker read white in this area, so the
marker alone did not establish what the normal resolve was sampling.

The follow-up in `evidence/fc3_rakyat_1440/matched-ab/` captured 180 paired
frames with object vector textures bound throughout. The outputs differed on
another villager behind the planter. Across the walking lane, all 49,989,600
pixel samples had identical RGB in both outputs. Texture binding is tracked
per frame, and the capture did not establish whether the walking villager's
draw supplied vectors accepted by the resolve. The folder contains the paired
clip, detail still, difference image, and measurements.

To diagnose whether a live vector reaches the resolve, create an
`object-diagnostic` marker in the `-ObjectClip` directory before writing
`start`. The paired recorder saves an extra BGRA8 crop per present. Its
red byte records the outcome and green/blue carry the low/high bytes of
the replay mesh ID. Reason 0 means bindings unavailable, 1 no replay
coverage, 2 the foreground or sight mask, 3 current depth disagreement,
4 no valid previous pose, 5 invalid previous position, 6 insufficient
history due to previous depth, 7 insufficient previous coverage or mesh
identity, and 8 accepted history. The diagnostic draws separately from
both A/B outputs.

The follow-up in `evidence/fc3_rakyat_1440/diagnostic-ab/` showed zero
replay coverage on a yellow-shirted walker, even though object textures
were bound in all 180 pairs. The draw trace isolated its torso, pants,
and head across four presents. Their six draw ranges were missing from
the original 17-rule profile. The updated profile adds those ranges using
the traced three-weight layouts and each part's bone buffer for identity.

The 1440p same-frame rerun in `evidence/fc3_rakyat_1440/fixed-walker-ab/`
propagated the added draw IDs into the resolve. It accepted 942,250
pixel samples across 149 of 180 paired frames with the weapon mask on.
The gray shirt variant in this run still had no torso replay coverage.
The detail image shows accepted head and leg history alongside silhouette
rejections. The current and previous depth checks retain their thresholds.

The gray T-shirt coverage traces isolated the shirt draw and separate
arm materials. The distant trace used 702 shirt indices and 2,358 arm
indices. The close trace used 2,466 shirt indices with shader
`d891ad7e48b5bad9` and 6,288 arm indices starting at 2,466 with shader
`e8d9d3694e695620`. Both near draws kept their slot-3 buffer identity
across the four traced presents and their bone data changed. The profile
includes the traced close and distant ranges. Trace evidence is in
`evidence/fc3_rakyat_1440/gray-torso-near/` and `gray-torso-far/`.

The close walking A/B in `evidence/fc3_rakyat_1440/gray-torso-ab/` saved
180 same-present 2560×1440 pairs with the weapon mask on. The 2,466-index
shirt draw accepted 2,634,803 pixel samples across 92 presents. Of the
90 frames with at least 1,200 accepted shirt pixels, 83 had less RGB
error to the current raw frame in the measured silhouette band. Median
per-frame error there fell from 4.00 to 2.27 on the 8-bit RGB scale.
`torso-zoom.png` shows present 7553, and `torso-comparison.mp4` shows
the full paired sequence. The distant draws were traced separately.

The follow-up added eleven ranges for the gray-shirted walker. The
distant trace supplies three head/face ranges and two lower-body ranges.
At close range the wider, count-filtered trace isolated the 1,128-,
6,522-, and 252-index face and head materials. It also identified the
2,604-index lower-body variant in the same draw group. The earlier close
trace supplies the 3,360- and 2,328-index lower-body ranges. The profile
now contains 39 rules, within the 64-rule limit. The separate limit on
draws replayed per frame remains 32.

`evidence/fc3_rakyat_1440/gray-full-ab/` contains 180 paired pre-HUD
2560×1440 frames of the gray-shirted villager sweeping, with a fixed
camera and the weapon mask on. The new head and 2,604-index lower-body
draw used reprojected history in every pair. The measured head and
lower-body edges were closer to the current raw frame with the
expanded profile in all 180 pairs. The zoom shows present 17293 and
the clip uses the same inputs in both panels. This run exercised one
close lower-body variant.

### Automatic NPC matching

Launch with `pwsh -NoProfile -File tools/launch_game.ps1 -AutoNpcVectors`.
This opt-in path uses the verified opaque NPC vertex and pixel shader pairs
and checks the full-size 2560×1440 world G-buffer, triangle topology, and
the object, camera, clip-plane, and bone buffer sizes. A compatible draw
can use any index range. The two manual modes remain available for
individual objects and other verified shader layouts.

The replay key uses the live vertex and index buffers, their offsets,
the draw range, the material shader, and both the object and bone
buffers. A new key or a frame gap starts with fresh history. A large
object-origin jump invalidates the previous pose even when the same
buffers were reused. Distinct draws over the 32-draw budget are skipped.
A duplicate admitted key withholds that frame's vector target. The
resolve still checks both depths and requires the weapon mask.

Use `-ObjectClip <directory>` with the same capture markers described
above. The log records newly matched ranges and their mesh IDs, and
the optional diagnostic crop shows where history was accepted.

The first live automatic-only capture at Gaztown used a fixed camera,
1440p, and the weapon mask. The 180 paired pre-HUD frames show a
villager shifting stance and raising an arm. Object history was accepted
in every frame. Six of the eight accepted draw IDs had shader and index
ranges absent from the Amanaki rules. The zoom shows accepted history on
the head, torso, arms, and legs. The difference in the color output is
subtle, and the clip does not establish the effect on a full walk cycle.
See `evidence/fc3_gaztown_auto/diagnostic-detail.png`,
`gaztown-npc-ab.mp4`, `diagnostic-measurements.json`, and
`matched-draws.log` in the same directory.

Two NPCs wearing the same outfit, an on-camera mesh detail transition,
opaque materials outside the verified shader pairs, and alpha-tested
materials still need validation.
