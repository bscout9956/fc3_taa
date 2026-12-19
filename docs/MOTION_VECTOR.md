# Motion vectors — investigation, implementation and verdict

Branch `motion-vec`, 2026-12-19. Evidence: `evidence/fc3_motionvec_1080/`.

Question: can motion vectors improve the mod's temporal resolve, and if so how should
the proxy obtain them?

**Verdict (short).** FC3 exposes no motion vectors of any kind, so they would have to be
estimated by the proxy. An estimator was implemented behind an opt-in switch and verified
correct-by-construction and inert where geometry is static. Its only possible benefit —
compensating *independent object motion* — could not be exercised in any scene this
harness can reach, so the quality benefit is unmeasured and the stage ships **off by
default**. The blocker is documented in §5.

## 1. FC3 exposes no motion vectors

Censuses over the 40 MB `bin\FC3_d3d11.dll` string table (byte-oriented, symbols and
config keys alike):

| pattern | hits |
|---|---|
| `[A-Za-z_]*[Vv]elocit[A-Za-z_]*` | Havok physics symbols (`hkp*`) only, plus the motion-blur provider's `VelocityClampMultiplier` |
| `MotionBlur\|VelocityClamp\|PreviousView\|VelocityBuffer\|MotionVector\|PrevDepth\|PrevZ\|VelocityRT` | `CPostFxMotionBlurParameterProvider`, `PreviousViewMatrix`, `PreviousViewProjectionMatrix`, `VelocityClampMultiplier`, `NumSamples`, config strings `gfx_disablePostMotionBlur`, `MotionBlurOverride` |
| `Flow\|MotionBuf\|MotionTex\|OpticalFlow\|VelBuf\|PrevBuffer\|PrevColor\|PrevDepth\|HistoryBuffer\|AccumBuffer` | one hit, `FlowerGirl` (a character name) |

There is no velocity/flow render target, SRV or shader-parameter name anywhere in the
binary. The engine's only previous-frame data is the motion-blur post FX's
`PreviousViewMatrix` / `PreviousViewProjectionMatrix` — per-frame *matrices*, i.e. camera
motion only, which is what `docs/GHIDRA_FINDINGS.md` §2b already documents for that
provider. A Ghidra postScript census was considered and skipped: PyGhidra is broken on
this machine (see `research/docs/REVERSE-TIPS.md` §4) and the string census plus the
documented shader-parameter registry already answer the question.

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
  already holds geometry at a matching view distance (tolerance `max(0.025, 0.02·dist)`)
  — the common case. Otherwise `SearchMotion` scans a `(2r+1)²` window of ring-0 colour +
  depth and returns the winning offset, scored by `MotionCost` (relative depth error plus
  the largest linear-channel colour difference). The offset is applied to slots 1–3 scaled
  1/2/3 — exact for constant object velocity, approximate otherwise; the camera part of
  the displacement stays with each slot's own view-projection.
- **Diagnostic.** `SHOWDEPTH=6` paints the field: R/G = ±mv components over half the
  radius, B = magnitude, black for sky and invalid pixels.
- **Build state.** Clean i686 deploy, md5 `f356ad4c95c82a6868ee3279e8fdb855` identical in
  the build output, `smoketest_bin\d3d11.dll` and the game bin; `run_tests.ps1 -Part rust`
  and `-Part smoke` pass.

## 4. Measurements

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
  frame MAD 0.0043, and the MV field is flat olive. A 360° sweep found a second fan that
  also does not move. Inert again, correctly — no object motion to find.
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

## 5. Verdict and the blocker

- The stage is implemented, compiles, runs, and is verified inert-and-free on static
  geometry. It changes nothing where the existing resolve is already exact.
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
./harness/.venv/Scripts/python.exe tools/input/cfg_showdepth.py 6       # paint the field
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/grab.py <pid> out.png
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/analyze_ab.py a.png b.png control.png
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/hud_fps.py shot.png   # F10 opens the HUD
```