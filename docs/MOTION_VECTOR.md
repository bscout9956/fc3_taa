# Motion vectors — investigation, implementation and verdict

Branch `motion-vec`, 2026-12-19. Evidence: `evidence/fc3_motionvec_1080/`. (Compacted 2026-12-25; section numbering unchanged.)

Question: can motion vectors improve the mod's temporal resolve, and how should the proxy obtain them?

**Verdict.** The current opt-in estimator infers object motion from recent color and depth via the proxy's camera/render hooks; it reads no engine-provided velocities, transforms, or bones. The engine census found no named velocity render target (unnamed resources not ruled out). §§8–11 trace native per-draw inputs and build capture-only replay prototypes; the fan and NPC paths are the validated live results.

## 1. Engine resource census

Censuses over the 40 MB `bin\FC3_d3d11.dll` string table (byte-oriented, symbols and config keys alike):

| pattern | hits |
|---|---|
| `[A-Za-z_]*[Vv]elocit[A-Za-z_]*` | Havok `hkp*` symbols only, plus motion-blur `VelocityClampMultiplier` |
| `MotionBlur\|VelocityClamp\|PreviousView\|VelocityBuffer\|MotionVector\|PrevDepth\|PrevZ\|VelocityRT` | `CPostFxMotionBlurParameterProvider`, `PreviousViewMatrix`, `PreviousViewProjectionMatrix`, `VelocityClampMultiplier`, `NumSamples`, `gfx_disablePostMotionBlur`, `MotionBlurOverride` |
| `Flow\|MotionBuf\|MotionTex\|OpticalFlow\|VelBuf\|PrevBuffer\|PrevColor\|PrevDepth\|HistoryBuffer\|AccumBuffer` | one hit: `FlowerGirl` (a character name) |

The named previous-view inputs belong to the motion-blur post effect (camera motion only); provider inspection in `docs/GHIDRA_FINDINGS.md` §2b.

## 2. What the existing resolve already compensates

The Motion Grid resolve (`tools/hlsl/taa_resolve.hlsl`, `AddMotionHistory`) reprojects every history slot through *that slot's own* view-projection and checks each tap against its frame's depth — exact for static geometry, which leaves no residual for a motion vector to fix. The only error a motion vector could compensate is **independent object motion**: foliage in wind, a fan blade, an animal, a vehicle.

## 3. The implemented stage (opt-in)

Estimates object motion per pixel from the history ring itself; no engine source needed.

- **Switch:** shared-section words `OFF_MOTIONVEC = 40`, `OFF_MVRAD = 44` (`taaproxy/src/cfg.rs`); env `FC3_TAA_MOTIONVEC` (default `0.0` = off) and `FC3_TAA_MVRAD` (default 3 px, clamped 1–8); launcher `-MotionVec` / `-MvRad`; runtime `tools/input/cfg_set.py motionvec <0|1>` / `mvrad <px>` for same-session A/B.
- **Upload:** `TaaParams.motion_vec[4]` = {enable, radius, depth weight 1.0, colour weight 0.5} → cbuffer `float4 gMotionVec` (`taaproxy/src/taa.rs`, `tools/hlsl/taa_resolve.hlsl`).
- **Estimator** (`tools/hlsl/taa_resolve.hlsl`, `DEPTH_REJECTION == 1`): `ObjectMotion` reprojects the pixel into ring slot 0 and early-outs when that position already holds geometry with matching depth and color; otherwise `SearchMotion` scans a `(2r+1)²` window, rejecting candidates outside the depth tolerance or foreground mask, preferring smaller offsets, requiring a low-cost match that improves on the direct tap. Texel-center offsets; the same estimate scales by the gap to each slot (assumes constant screen-space velocity over three frames).
- **Diagnostic:** `SHOWDEPTH=6` cannot validate the estimate as wired — it bypasses the normal pre-HUD path and leaves the history ring unbound. Probe bits: 128 = searched, 256 = nonzero offset.
- **Build:** clean i686 deploy, md5 `f356ad4c95c82a6868ee3279e8fdb855` identical in build output, `smoketest_bin\d3d11.dll`, and the game bin; `run_tests.ps1 -Part rust` and `-Part smoke` pass.

## 4. Original measurements

Scene: loaded save's hut interior, 1920×1080, camera levelled. 360° yaw sweep, walk sweep, and interact test found **no independent object motion** — only the vendor ("Hold E to interact"), walls, tarp. The repo's earlier object-motion scenes (outpost foliage east of Amanaki Town, Amanaki Town fan trials) used save spots this reload did not reproduce.

| measurement | off | on | reading |
|---|---|---|---|
| resolve A/B same pose, MAD (0–255) | — | — | off-vs-on **0.4442** vs same-arm control **0.4410** → inside scene noise |
| pixels differing >8 levels | — | — | 0.193% vs 0.172% (control) |
| diff map | — | — | unstructured specks, no ghosting (`resolve-off_vs_resolve-on.diff.png`) |
| frame time, HUD window (OCR) | 12.15 / 12.16 / 12.11 ms | 12.37 / 12.43 / 11.95 ms | within noise; early-out makes the stage free on static geometry |
| MV field `SHOWDEPTH=6` | olive | olive | byte-identical (`mvfield-off.png` / `mvfield-on.png`): search never fires |

Inertness is the design working as intended (exact camera reprojection → early-out wherever the direct tap matches); a static-scene A/B can show neither benefit nor search cost.

### Second attempt — the Amanaki save (2026-12-19, operator-loaded, 2560×1440)

Two scenes each blocked the measurement (`evidence/fc3_mv_fan/`):

- **Indoor fan.** Static this session: blade box (990,550)–(1580,880) byte-identical 0.4 s apart (MAD 0.0000), full frame MAD 0.0043; a 360° sweep found a second stationary fan.
- **Outdoor village.** Real motion: canopy box (1700,40)–(2500,420) MAD 1.1407 (3.9% >8 levels), NPC box MAD 1.5431 (5.4%) over 0.4 s. But resolve depth reads `1.0` everywhere: `SHOWDEPTH=4` white, `=6` black (the `depth < 1.0` guard fails), while `logs/proxy.log` shows `resolve … depth=true` with two capture sources (`0x6d50f064`, `0x6d509624`) copying into the same slot (`dst=0x6df790e4`) every frame. `SearchMotion` skips all candidates as sky → the stage cannot fire outdoors, and the depth-checked motion path is equally blind. This is the depth-capture rotation of `docs/CURRENT-ISSUES.md` issue 8, not a motion-vector problem.

## 5. Original coverage and remaining validation

- Benefit exists only where geometry moves independently of the camera; no such scene is reachable from the available save.
- Search cost on moving content unmeasured; bounded by `(2r+1)²` taps × 2 textures per pixel per resolve (49 taps at radius 3).
- **Decision:** ship off by default; keep opt-in (`-MotionVec`, `FC3_TAA_MOTIONVEC=1`); do not enable by default until an object-motion scene can be captured and the A/B repeated. **Blocker:** validation unreachable on two independent conditions — reachable indoor scenes have no moving geometry, and outdoor scenes with motion read depth `1.0` everywhere, disabling both the stage and depth rejection (issue 8). Fixing outdoor depth capture is the prerequisite for outdoor measurement.

## 6. Re-running

```bash
pwsh -NoProfile -File tools/build/launch_game.ps1 -MotionVec   # arm the stage
./harness/.venv/Scripts/python.exe tools/input/cfg_set.py motionvec 1   # same-session toggle
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/grab.py <pid> out.png
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/analyze_ab.py a.png b.png control.png
./harness/.venv/Scripts/python.exe evidence/fc3_motionvec_1080/hud_fps.py shot.png   # F10 opens the HUD
```

1440p weapon-swap A/B without camera motion: launch `-MotionVecProbe -NoWeaponMask -ResolveComparison <directory>`; create `off`/`on` under the capture directory; in each mode select the same starting weapon and run `evidence/fc3_weapon_1440/trigger.py <pid> <slot-key-hex> <directory-for-mode>` (weapon mask off so the foreground reaches the estimator). Review build deployed cleanly, hash `4FB8B38F2CE179487E70AABB3FFD892C`; Rust suite and D3D11 smoke test passed.

## 7. Live 1440p weapon swap

Outpost east of Amanaki; both runs same position outside the safehouse, no camera input, 3 px radius, foreground mask disabled, daylight unlocked. Each captured 32 raw/resolved pairs across four jitter phases; all 64 pairs used the pre-HUD depth path with a fresh camera, no HUD fallback. Slot-1 input after pair 6 in both runs; raw sequences show the same swap, closely matched poses.

At pair 21 phase 3 (950×760 crop with weapon + ground): vectors off → search/estimate counts zero; on → 96,351 pixels searched, 47,515 produced an offset and used history, 42,273 of those resolved RGB ≠ raw RGB. The crop includes moving foliage; counts measure activity, not correspondence correctness.

Doubled red scope reflection and arm/gun trails remained visible in both resolves. Mean resolved-to-raw RGB difference: scope crop 4.37 (off) vs 4.03 (on); arm 5.77 vs 5.87. Separately captured raw images differed by 1.76 and 4.15 levels in those crops — the differences do not establish a quality win. **Keep the estimator opt-in and retain the default weapon mask.**

Evidence: `evidence/fc3_mv_review_1440/` (`comparison.png`, `measurements.json`, raw/resolved/depth/history-probe files under `trace/`).

## 8. Native inputs captured at 2560×1440

Two four-frame render traces at the same outpost with the default weapon/arm mask: ordinary pass census and a targeted camera-turn trace with native motion blur on (blur enabled only for the second session). Covers immediate-context graphics draws and sampled pixel-shader bindings in this configuration. Evidence: `evidence/fc3_native_motion_1440/`.

- **Native blur derives camera motion.** Its pixel shader reads current depth, source color, and a scalar PostFX mask; reconstructs position from depth, projects with current and previous view-projection, subtracts, clamps, samples color, writes blended RGB to one target. No displacement provided. See `transforms/ps-0x68858af8.asm` lines 66–74, 110–150 and `transforms/phase-3.txt` event 5226.
- **No reusable geometry velocity surface found.** Weapon/arm deferred draws use four full-res color targets; the fourth is single-channel R8 typeless. Arm PS moves one scalar there; weapon shader also writes a scalar. Native blur inputs don't include these as a velocity texture. Traces observed passes only; unobserved configurations not ruled out.
- **Viewmodel has the needed current-pose inputs.** RGB8 before/after comparison identified weapon (5,076 indices) and arm (9,549 indices). Both VS declare `_WorldMatrix` in `cb0`, camera block in `cb1`, `_BlendMatrices[48]` in `cb3` (2,304 bytes), dynamically indexing the palette from vertex inputs; the engine supplied distinct palettes. Frames 6839–6842: weapon world matrix changed while finite palette matrices stayed identical; arm world matrix changed and all 24 finite arm palette entries changed each transition (nonfinite entries excluded).

**Viewmodel velocity pass recipe:** retain the matching prior draw's object transform, blend palette, and viewmodel projection; evaluate original vertex positions from mesh vertex weights/bone indices with both snapshots; rasterize current coverage; write previous-screen-UV minus current-screen-UV in a consistent jitter convention. History lookup needs previous visibility and matching mesh identity (a swap or newly uncovered pixel can lack a predecessor). The sight aperture may need its own material coverage — its world depth doesn't describe the sight. (Traces preceded §9's prototype.)

**Capture reproduction:** create empty `trace-geometry` and `trace-vertex` markers in the `-RoofTrace` dir before launch; at 2560×1440 write a ≤160×160 crop rect to `trace-crop` to arm four frames. Constants-only: write verified decimal draw counts into `trace-geometry`. Identify draws by crop changes + shader signature; counts alone are only a diagnostic filter.

## 9. Viewmodel vector prototype and same-frame A/B

`-ViewmodelProbe -ResolveComparison <trace>` replays recognized opaque shotgun/rifle/arm draws into a private vector/depth target, retaining each matching previous draw's copied object and viewport constant buffers and the bone palette for skinned draws. Replay uses the game's indexed geometry and observed vertex transforms; records previous UV minus current UV (including actual jitter), replay depth, and per-draw history identity (geometry buffers + indexed draw range). Reappearing/changed draws start without history. The rigid rifle shares its shader with world geometry, so it is additionally filtered by traced index counts and viewmodel camera binding. Capture-only hook.

Final outpost test: 32 pre-HUD pairs at 2560×1440, 1.5-unit weapon mask every frame, shotgun-to-scoped-rifle input after pair 6, no camera movement, Windows scaling 125%. Deployed DLL matched `D710D7FB3A333E8F2BA2ACDF184B7080`; all 85 Rust tests passed.

A/B offline on identical inputs: A = regular masked resolve; B blends current raw with one reprojected raw frame only where both samples pass foreground-mask, draw-identity, and depth checks; uncovered/rejected samples keep A. Debug PNGs: hue = accepted motion direction, amber = surface samples without accepted history, magenta = replay fragments failing the current surface check.

- Pair 16 (rifle raise): 473,385 pixels in the displayed crop accepted history; prior raw RGB error vs current raw dropped 17.51 → 4.08 levels after reprojection (alignment on the accepted set, not a quality metric vs the default mask).
- Pairs 9–13 accepted zero history through the transition; A/B stay close because the default mask already excludes most arm/weapon ghosting. Pair 8: outgoing reflex lens leaves a faint orange trail in both resolves — the prototype doesn't track the transparent sight material.

Evidence: `evidence/fc3_viewmodel_vectors_1440/final/`; regenerate with `evidence/fc3_viewmodel_vectors_1440/review_vectors.py <capture-root> --pairs 8 15 16 21`.

## 10. Reflex sight coverage and history rejection

1440p post-lighting trace isolated the circular shotgun sight's red-orange rim: same indexed draw in all four phases, 192 indices to the HDR scene target, PS `2397d27fde20d33d`, VS `d75f2e75490bbc23`; before/after color difference covers the rim while the scene stays visible through the aperture. Paired snapshots + shader assembly: `evidence/fc3_reflex_sight_1440/discovery/`.

`-ViewmodelProbe -SightProbe -ResolveComparison <trace>` adds a second offscreen Motion Grid output to the weapon-swap capture: compares the identified draw's HDR color before/after in each of four consecutive presents; the alternate resolve keeps current color under the current rim and rejects older taps where the rim contributed at the tap's own coordinates. Duplicate matching draws / missing present stamps leave the slot unarmed; normal live output keeps the default weapon mask. Diagnostic uses a large paired HDR array; no shipping implementation or frame cost established.

Final test: 32 pairs at 2560×1440. A = normal masked resolve; B = in-game GPU offscreen sight variant; C = B images + §9's offline opaque-geometry blend where history passed validation. Pair 9 (outgoing sight gone): normal resolve left an orange crescent over fence and grass; sight variant rejected 10,419 history pixels, mean RGB difference from current raw in that region fell 5.20 → 0.79 levels. C contributed zero pixels there; rifle/arm crops later showed no clear win over B. Ground control: no difference above one RGB8 level across 4,198,400 A/B samples (exact comparison includes BGRA8 vs floating-point quantization). Covers the circular shotgun material. Build `CE6468CDE698ED2E36A753CA3BB95B08`; all 85 Rust tests passed. Evidence: `evidence/fc3_reflex_sight_1440/ab/` (`rim-zoom.png`, `comparison.png`, `measurements.json`, `trace/`); regenerate with `evidence/fc3_reflex_sight_1440/review_swap.py <comparison-root>`.

The outpost save's map showed no fast-travel markers (even with TAA paused); the operator later teleported to the spinning fan.

**Rectangular rifle sight**, same 1440p outpost: in all four phases the 168-index rim draw (`d75f2e75490bbc23` VS / `2397d27fde20d33d` PS) is followed by 132-index edge and 186-index glass draws (`985261cc30dcd0da` VS, `40d733f409eb88bb` PS, start indices 3198 and 3330). Before/after HDR snapshots isolate the aperture in the last draw; the capture-only probe brackets rim→glass on the same color target.

Fixed-camera rifle-to-shotgun swap: 32 paired pre-HUD frames, 1.5-unit weapon mask in both outputs. Pair 9: old red rim and dark glass footprint visibly recede from the fence. Pair 10: 30,226 pixels rejected older sight history; mean absolute RGB8 error vs current raw fell 3.48 → 0.94 levels. Ground crop: no sight decisions, max A/B difference one RGB8 level across the run. Evidence: `evidence/fc3_rect_sight_1440/` (`discovery/sight-draws.png`, `ab/rectangular-sight-zoom-pair-09.png`, `ab/rectangular-sight-zoom-pair-10.png`, `ab/measurements.json`).

Clean build `7D5EFFB47481B651C34BB02F12ECB5C3` passed the D3D11 smoke test. The sight path is still **capture-only**: paired HDR array uses 225 MiB at 1440p, and pixels affected by the current sight use current color without temporal smoothing. A live implementation needs a compact mask and a check for shimmer through the aperture while aiming and panning.

## 11. Amanaki spinning fan draw

At 2560×1440, no camera input: paired render-target snapshots isolated the moving blades to the same indexed 756-index draw on frames 7239–7242 — changed 7,638 / 7,417 / 7,239 / 8,106 pixels in the 150×145 blade crop; successive draw coverage changed at 1,607 / 10,126 / 9,541 pixels. Images and changed-pixel silhouettes: `evidence/fc3_rigid_prop_1440/fan-draw-coverage.png`. The trace identifies the G-buffer draw and constant-buffer slots 0–3 but not the VS bytecode (first shader bound with that pixel pass was a different VS).

**Pose trace:** write `756` into `trace-geometry`, leave `trace-vertex` present → captured vertex code and constant buffers 0–3 directly at the draw on frames 3867–3870 (weapon mask on, no camera input); one color draw per frame matched the earlier G-buffer signature with the slot-3 palette.

The fan uses the same VS bytecode as the traced skinned shotgun draw (FNV-1a `a38f7cd233bce12b`): reads vertex weights/bone indices, combines rows of `_BlendMatrices[48]` in `cb3`, applies `_WorldMatrix` in `cb0`, projects with viewport matrices in `cb1`. Object and camera view matrices byte-identical across all four frames; only palette entry 0 changed — orthonormal, determinant ≈ +1, rotated about local Z by 1.58°, 18.00°, 12.76° across transitions (synchronous readback; intervals don't measure ordinary fan speed). **Blades use rigid rotation encoded in a bone matrix.** Vertex DXBC, disassembly, constant buffers, `transform-measurements.json`: `evidence/fc3_rigid_prop_1440/pose/`.

### Capture-only fan vector prototype

`-FanProbe -ResolveComparison <new-directory>`: 2560×1440 fan probe, adaptive Motion Grid, weapon mask on; place an empty `start` marker in the comparison directory while facing the fan to save 32 paired frames. Matches the traced VS, 756-index draw, 1440p G-buffer color target; reuses the indexed skinning replay with copies of the previous draw's bone palette, object constants, jittered camera constants. History requires matching geometry in consecutive frames; multiple candidates in one frame suppress the vector file and break the pose chain. Capture-only.

`*-fan.f32` capture: 4 floats/pixel — RG = previous UV − current UV, B = replay current device depth, A packs mesh ID + previous depth (A=0 uncovered, A<0 invalid history). Paired capture also saves world depth, raw color, masked pre-HUD resolve. Private depth target → captures still need current + previous world-depth checks before blending history.

Live 1440p run: 32 frames (1830–1861), one fan draw per frame, 1.5-unit weapon mask throughout. Over 31 transitions with both frames saved, 2,611,713 of 2,638,441 valid vectors (99.0%) landed on the same fan draw at matching previous depth; same pixel coordinates matched 579,124 (21.9%). Frame 1847 overlay shows vectors on all five blades, endpoints on the earlier frame's blades; stationary hub/ceiling outside the replay. Checked alignment, gathered inputs for the resolve comparison. Evidence: `evidence/fc3_rigid_prop_1440/fan-live/`; regenerate with `evidence/fc3_rigid_prop_1440/review_fan.py evidence/fc3_rigid_prop_1440/fan-live/trace`.

### Offline fan resolve A/B

A = saved pre-HUD Motion Grid output; B = 50/50 linear-light blend with one previous raw frame on blade pixels after checking current depth and previous draw identity + depth at each bilinear tap; where the fan moved away, B removes only older blade taps Motion Grid accepted and reweights remaining taps; elsewhere B = saved output. 1.5-unit weapon mask in both.

Across 29 frames with complete saved three-frame history: mean absolute RGB8 difference from current raw fell 3.07 → 0.38 on 2,420,679 blade samples where reprojection was accepted, and 2.14 → 0.52 on 2,508,295 samples where old blade taps were removed. Zoom shows ceiling texture bleeding through the blade and a blade silhouette left on the ceiling in A, both reduced in B. Same-position replay of A agreed with the saved GPU output within 1.5 RGB8 levels at every pixel considered for tap removal. Raw is the trail reference in this fixed-camera sequence; A/B does not measure temporal edge stability or live-integration performance.

`fan-resolve-ab.png` / `fan-resolve-ab.json` in `evidence/fc3_rigid_prop_1440/fan-live/`; reproduce with `evidence/fc3_rigid_prop_1440/compare_fan_resolve.py evidence/fc3_rigid_prop_1440/fan-live/trace`.

**Map route from the outpost save:** M opens the map; middle-click centers on the player if blank; zoom out, pan west/north. Amanaki Town ≈ map X 426, Y 742; yellow fast-travel marker overlaps Knife Throwing. Zoom in, hover the marker's lower-right until the Amanaki Town tooltip appears, Enter, confirm. Fast travel loads directly into the fan room (`evidence/fc3_rigid_prop_1440/fan-live/amanaki-arrival.png`).

### Live fan resolve

`-FanResolve` enables the fan path in the pre-HUD 2560×1440 adaptive Motion Grid resolve (weapon mask on): keeps four present-stamped fan textures; visible blades sample a previous raw frame via the last bone transform; resolve checks draw identity and depth at each bilinear tap and uses current color when the previous surface can't be verified; for pixels the blade vacated, the existing world resolve rejects historical blade taps at their own coordinates. Gated by pre-HUD, valid-depth, consecutive Motion Grid history.

`-FanResolve -FanClip <directory>` enables the same-frame recorder: once the camera settles, write `left top right bottom` in `<directory>/start` for an even-sized crop. A = second GPU draw with the normal shader; B = copied live pre-HUD result; both use the same raw inputs, history, 1.5-unit weapon mask.

Amanaki run, build `F9CC1666D6C618D4771B626C8D48BD9F`: 180 consecutive pairs at 2560×1440, presents 11624–11803. On pixels changed by the live variant, RGB8 error vs current raw fell 1.22 → 0.21 levels; within one pixel of a high-contrast raw edge where variants differed in either frame, frame-to-frame change in signed RGB residual fell 4.05 → 1.28 levels. Measures temporal artifacts introduced by the resolve relative to raw (incl. trails); raw aliasing outside the measurement.

`evidence/fc3_rigid_prop_1440/live-resolve/` retains paired clips, a still, measurements; side-by-side clip uses the same shadow lift both sides. Regenerating with `evidence/fc3_rigid_prop_1440/review_live_fan.py` requires a fresh capture of the three lossless streams.

### Reusing native vectors for world objects

`-FanResolve` uses the built-in Amanaki rule; custom profiles via `-ObjectVectorRules <file>`, one traced draw per line. Both opt-in, adaptive Motion Grid with weapon mask on; if the mask is turned off during play, native object resolve falls back to normal Motion Grid.

```text
# vertex-hash        layout   index-count start-index base-vertex instance-source
a38f7cd233bce12b     skinned  756         0           0           single
```

Hex FNV-1a VS hash + exact indexed-draw parameters. `rigid` uses object + camera constants; `skinned` also uses current/previous three-weight bone palettes. Both need traced packed vertex data, projection conventions, full-size slot-0 world G-buffer pass at 2560×1440. Wind/morph/other deformation needs its own replay support.

`single` for draws occurring once per frame; for shared geometry use `object-cb` or (skinned) `bone-cb` after verifying the buffer is stable across frames and distinct per object. Geometry/buffer identities retained across consecutive presents; duplicate identities and excess draws invalidate the vector target and restart pose history. Resolve checks current and previous scene depth before accepting object history. Profiles mix rigid/skinned draws; additional draws need their own trace + visual validation before gameplay use.

### Amanaki Rakyat trial

`tools/object_profiles/amanaki_rakyat.rules`: 17 draw ranges traced on blue- and green-shirted villager variants (1440p crop traces isolated materials by changed pixels). Skinned layouts: three blend weights + 48-matrix palette; e.g. green-shirt torso `e8d9d3694e695620`, 7,863 indices from 2,316, same slot-3 buffer across four frames while all 48 matrices changed. `d891ad7e48b5bad9` materials omit an object-position offset that was zero in both traces. Profile scoped to traced draws/mesh LODs.

Same-frame A/B: `-ObjectVectorRules tools/object_profiles/amanaki_rakyat.rules -ObjectClip <directory>`; write the crop rect into `start` once the NPC enters the walking lane. Recorder keeps 1440p pre-HUD inputs identical, normal Motion Grid shader for A, live result as B; timing CSV flags frames with vector textures bound; weapon mask on for both draws.

- `evidence/fc3_rakyat_1440/walk-ab/` (180 pairs): normal and experimental RGB identical in the walking lane, incl. the 86 frames with object textures bound. Published-depth probe at the same viewpoint: 0.940586–0.999432 across 32 frames, no far-plane pixels in the crop; the full-screen depth marker read white there, so the marker alone didn't establish what the normal resolve sampled.
- `evidence/fc3_rakyat_1440/matched-ab/` (180 pairs, textures bound throughout): outputs differed only on another villager behind the planter; all 49,989,600 walking-lane samples identical RGB. Per-frame texture binding tracked; whether the walking villager's draw supplied accepted vectors not established.
- **Diagnostic:** `object-diagnostic` marker in the `-ObjectClip` directory before `start` → extra BGRA8 crop per present, drawn separately from A/B; red byte = outcome, green/blue = low/high bytes of replay mesh ID. Reasons: 0 bindings unavailable, 1 no replay coverage, 2 foreground/sight mask, 3 current depth disagreement, 4 no valid previous pose, 5 invalid previous position, 6 insufficient history (previous depth), 7 insufficient previous coverage/mesh identity, 8 accepted history.
- `evidence/fc3_rakyat_1440/diagnostic-ab/`: zero replay coverage on a yellow-shirted walker despite textures bound in all 180 pairs; draw trace isolated torso/pants/head across four presents — six ranges missing from the 17-rule profile; updated profile adds them with traced three-weight layouts and per-part bone buffer identity.
- `evidence/fc3_rakyat_1440/fixed-walker-ab/`: added draw IDs propagated; accepted 942,250 pixel samples across 149/180 frames (weapon mask on); gray-shirt variant still had no torso coverage; detail image shows accepted head/leg history with silhouette rejections; depth-check thresholds retained.
- Gray T-shirt coverage: distant trace 702 shirt + 2,358 arm indices; close trace 2,466 shirt indices (`d891ad7e48b5bad9`) + 6,288 arm indices from 2,466 (`e8d9d3694e695620`); both near draws kept slot-3 buffer identity across four presents with changing bone data. Traces: `evidence/fc3_rakyat_1440/gray-torso-near/`, `evidence/fc3_rakyat_1440/gray-torso-far/`.
- `evidence/fc3_rakyat_1440/gray-torso-ab/`: 180 same-present pairs, weapon mask on; 2,466-index shirt accepted 2,634,803 samples across 92 presents; of 90 frames with ≥1,200 accepted shirt pixels, 83 had less RGB error to current raw in the silhouette band; median per-frame error 4.00 → 2.27 (RGB8). `torso-zoom.png` = present 7553; `torso-comparison.mp4` = full sequence. Distant draws traced separately.
- Follow-up added eleven ranges for the gray-shirted walker: distant trace supplies three head/face + two lower-body ranges; close count-filtered trace isolated 1,128-, 6,522-, 252-index face/head materials and a 2,604-index lower-body variant; earlier close trace supplies 3,360- and 2,328-index lower-body ranges. Profile now 39 rules (limit 64); per-frame replay limit remains 32.
- `evidence/fc3_rakyat_1440/gray-full-ab/`: 180 paired pre-HUD 2560×1440 frames, gray-shirted villager sweeping, fixed camera, weapon mask on; new head and 2,604-index lower-body draw used reprojected history in every pair; measured head/lower-body edges closer to current raw in all 180 pairs. Zoom = present 17293. One close lower-body variant exercised.

### Automatic NPC matching

Launch: `pwsh -NoProfile -File tools/build/launch_game.ps1 -AutoNpcVectors`. Opt-in; uses verified opaque NPC VS/PS pairs; checks full-size 2560×1440 world G-buffer, triangle topology, and object/camera/clip-plane/bone buffer sizes; a compatible draw can use any index range. The two manual modes remain for individual objects and other verified layouts.

Replay key = live vertex + index buffers, offsets, draw range, material shader, and both object and bone buffers. New key or frame gap → fresh history; large object-origin jump invalidates the previous pose even with reused buffers; distinct draws over the 32-draw budget are skipped; a duplicate admitted key withholds that frame's vector target. Resolve still checks both depths and requires the weapon mask. Use `-ObjectClip <directory>` with the same markers; log records newly matched ranges + mesh IDs; optional diagnostic crop shows accepted history.

First live automatic-only capture at Gaztown (fixed camera, 1440p, weapon mask): 180 paired pre-HUD frames of a villager shifting stance and raising an arm; object history accepted in every frame; six of the eight accepted draw IDs had shader/index ranges absent from the Amanaki rules. Zoom shows accepted head/torso/arms/legs; color-output difference subtle; clip doesn't establish full-walk-cycle effect. Evidence: `evidence/fc3_gaztown_auto/diagnostic-detail.png`, `evidence/fc3_gaztown_auto/gaztown-npc-ab.mp4`, `evidence/fc3_gaztown_auto/diagnostic-measurements.json`, `evidence/fc3_gaztown_auto/matched-draws.log`.

**Still needs validation:** two NPCs wearing the same outfit; an on-camera mesh detail transition; opaque materials outside the verified shader pairs; alpha-tested materials.