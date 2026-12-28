# TAA Plan

Top-level direction document. **Supersedes [TOP-ISSUES.md](archive/TOP-ISSUES.md)** (archived 2026-12-27; its issue list is carried over in §6). Operator verdicts recorded 2026-12-27 after the motion-edge-coverage A/B.

## 1. Principles

1. **Standard skeleton first.** Jitter → reproject resolved history → reject on mismatch → clamp to neighborhood → sharpen. Every other mechanism must justify itself against this skeleton, not beside it.
2. **Parse, don't derive.** Prefer motion data the game actually computes and ships (entity transforms, per-draw constant buffers, shader-animated parameters) over per-pixel estimation. The NPC and fan work proved parsing works: verified shader/material hashes identify draws, and per-draw vertex code + constant buffers are capturable (`docs/MOTION_VECTOR.md` §11).
3. **Trick policy.** Any non-standard mechanism (motion derivation, search-based estimation, coverage blending) ships behind a flag, off by default, with a ledger entry in §5 stating its trade-offs in plain words. No trick becomes a default without the operator signing off on the measured trade-offs.
4. **Validation.** Bracketed same-session A/B at 2560×1440 (the `evidence/fc3_motion_cov_1440/burst.py` protocol is the template): raw + resolved + overlay per pair, a clip, measurements JSON, evidence dir. Visual verdicts require the operator's eyes on top of the numbers. Clean build via `tools/build/build.ps1 -DeployGame`, single `d3d11.dll`, game closed after each run.
5. **Instrumentation.** Probes and toggles are flag- or HUD-gated; the operator is told what is armed and whether it stays after the session.

## 2. The retained skeleton, and what it still needs

Already standard and kept: sub-pixel jitter injected upstream (rook 2×2 at ±0.25 px default), depth-checked reprojection of every history slot through its own view-projection, rejection on depth/color mismatch, neighborhood clamp.

Missing or weak, in order of cheapness:

- **Post-resolve sharpen pass.** The mod has none (verified: no sharpen/unsharp anywhere in `src/`). Standard crispness compensation every shipped TAA pairs with it. Does not remove aliasing; restores perceived crispness. First candidate for M1.
- **Jitter pattern A/B.** Rook 2×2 spreads samples over a quarter-pixel box; a wider/rotating pattern (halton exists as `JPAT_HALTON`) collects more real coverage per cycle. No aliasing A/B of it is on record. Cheap, standard.
- **Spatial post-pass (FXAA/SMAA).** Standard and cheap, but spatial only: it hides residual aliasing without helping motion. Decision point, not a default (M4).

## 3. Motion-source hunt (the expanded NPC focus)

Goal: supply motion vectors for geometry that moves independently of the camera — NPCs, vehicles, wind-blown foliage, props — **from data the game computes**, instead of deriving per-pixel motion. `docs/MOTION_VECTOR.md` §2 is the scoping fact: depth-checked reprojection is already exact for static geometry, so the *only* error a motion vector can fix is independent object motion. Everything below is a candidate source for that error class.

Existing machinery to reuse includes per-draw vertex code and constant-buffer capture (`trace-geometry` / `trace-vertex`), draw identification by shader and material hash (`src/vectors/object_vector_rules.rs`), and the out-of-process state reader (`tools/ctl/fc3_state.py`). The [fan replay](archive/MOTION_VECTOR.md#11-amanaki-spinning-fan-draw) and [automatic NPC matching](archive/MOTION_VECTOR.md#automatic-npc-matching) provide reference captures.

| # | Source | What it would give | Probe before adoption |
| --- | --- | --- | --- |
| S1 | Per-entity world transforms from game memory (entity list / state objects) | Per-frame position + orientation of NPCs/vehicles → screen-space velocity for their draws | Stream per-frame entity positions at 1440p; project to screen velocity; compare against observed NPC smear edges in a walker capture |
| S2 | Per-draw world matrix / constant buffer at hook-visible draws | Per-object velocity for every matched layout, not just NPC hashes | Capture world matrix per matched draw ID across frames; verify velocity matches observed draw displacement (fan path as control) |
| S3 | NPC vertex-shader pose inputs | World transform and bone palette, plus fractional position on SKIN and SKIN_VARIANT | CLOTH is already matched and uses its world transform and bone palette. Check missing draws on an unprofiled walker and identify their position inputs. |
| S4 | Foliage wind/sway: VS constant buffers (time/amplitude) or bone matrices | Leaf motion without per-pixel search | Capture candidate constant buffers over time during a sway; if a reconstructable function exists, evaluate leaf motion; otherwise record S4 unreachable and leave foliage on rejection-only |
| S5 | Engine velocity render target | Would make all of this unnecessary | **Closed.** Census found no named velocity RT (`docs/MOTION_VECTOR.md` §1); unnamed resources not ruled out but no hook-visible lead. Do not re-test OM ordering or chaining (closed lead). |

Adoption rule: a source is adopted only after a probe verdict with saved evidence; unreachable sources go in the ledger (§5) so nobody re-derives them.

**Depth status (corrected 2026-12-27):** the "outdoor depth reads `1.0` everywhere" blocker is **not current**. It was a single 2026-12-19 instance (Amanaki village); issue 8 was CLOSED 2026-12-25 by operator decision ("not observed to recur… stable with `-Validate 1`"), and the 2026-12-27 ridge session recorded real depth values outdoors (`fc3_motion_cov_1440` analyses filter `depth < 1` on the Motion Grid depth probe and find depth breaks at the road crest). The original claim traced to `docs/archive/MOTION_VECTOR.md` §5, which predates the closure. The 12-19 instance shows the symptom can recur, so M2/M3 outdoor sessions should confirm the published depth slot holds non-1.0 values at startup rather than assume it — but no fix is a precondition. Indoor scenes still lack moving geometry.

## 4. NPC smearing expansion (operator request: "that work was clever, expand it")

- Check layout coverage on an unprofiled walker (S3), then investigate per-entity transforms (S1) and per-draw matrices (S2) for more general coverage.
- Validate on unprofiled walkers with the bracketed protocol, checking matched draw IDs and depth rejects in the same capture (the contract `docs/CURRENT-ISSUES.md` already asks for).
- Keep `-AutoNpcVectors` opt-in until a validated source replaces the hash rules; the hash rules stay as the fallback identity mechanism.

## 5. Trick ledger

| Mechanism | Class | Trade-off, in plain words | Status |
| --- | --- | --- | --- |
| Motion Grid object-motion derivation (`FC3_TAA_MOTIONVEC`, search radius 7×7) | Trick | Buys ghost control on independently moving geometry; costs a 49-tap search, a gate-tuning surface, and — measured — leaves pan aliasing barely improved. Validation blocked by outdoor depth (§3). | Off by default; diagnostic only |
| Edge coverage blend (bit 26, `FC3_TAA_MOTION_EDGE_COVERAGE`) | Trick / experimental | Blend weight is a history-vote ratio, not measured coverage; measured ~3% silhouette-step reduction; operator: barely visible. | Off; parked |
| Parsed per-object motion (S1–S4) | Standard *if verified* | None if the source is real engine data; risk is misparsed data, hence probe-first rule | Hunt (M2–M3) |
| Post-resolve sharpen | Standard | Slightly re-exposes high-frequency noise; that is the point | Landed 2026-12-27 (M1); **dormant** — operator verdict 2026-12-27: not needed (image already sharp; remaining aliasing is an edge-blend problem sharpen cannot fix); stays off by default |
| FXAA/SMAA spatial pass | Standard | Spatial softening; does nothing for temporal aliasing. 2026-12-27 finding strengthens the case: the residual silhouette stair-steps are spatial in nature (under-sampled raster edge), so a spatial pass is the class-matched lever for them | **Decided 2026-12-27: no new pass implemented.** The engine's own FXAA is the spatial lever; mod default keeps it disabled (`B_FXAA_OFF` on by default), existing HUD toggle re-enables it. Operator can trade blur for softening in-game if wanted |
| Resolve-path split by jitter pattern | Structural | Rook arms the motion-grid repeat path; halton runs the fallback resolve (HUD warns "Motion Grid requires Rook jitter"). History weight is inert on the grid path at converged static edges but cuts fallback edge contrast 57% across 0.2→0.9 (sweep1-7) | Recorded 2026-12-27; informs M4 |

## 6. Work items (carried from the archived TOP-ISSUES, re-scoped)

1. **Reflex sight jitter/smear.** Compare housing vs glass across Rook phases and during pans. Sight path is capture-only (225 MiB paired HDR at 1440p); a live implementation needs a compact mask. Check interaction with the new sharpen pass.
2. **NPC ghosting.** §4 expansion. Operator's highest-confidence item: the information is in the game, it just has to be parsed.
3. **Foliage shimmer.** S4 probe first. Stationary shimmer is a rejection/gate question; motion shimmer is a vector question; do not conflate them.
4. **Terrain edge stepping.** Re-scoped: skeleton + sharpen + halton A/B first. Coverage redesign parked. Operator pan verdict decides whether anything further is warranted. *(2026-12-27: all three preconditions done — sharpen dormant, halton default, pan verdict = halton. Residual steps measured as under-sampling of the silhouette raster edge: history weight softens contrast on the fallback path (103.6→44.7 peak) without erasing the step structure, and is inert on the motion-grid path; pattern change does not erase them either. Only remaining levers: the parked coverage redesign or an M4 spatial pass. Trace metric in `evidence/fc3_m1_1440/plateau_viz.py`.)*

## 7. Milestones

- **M0 (done, this session):** archive TOP-ISSUES, land this plan, record operator direction and verdicts in CURRENT-ISSUES.
- **M1 (done):** sharpen toggle and jitter-pattern validation. Halton is the default and sharpen stays off. Residual silhouette stepping remains tracked separately.
  *(Code landed 2026-12-27: `taa_sharpen.hlsl` separate pass, `B_SHARPEN` bit 28, amount word
  88 default 0.25, HUD/console/`cfg_set.py` knobs; clean build 1434A023…, md5-differs OK;
  90 unit tests pass. Operator decisions recorded: separate pass, off until verdict, amount
  0.25, ridge-road scene. Session run 2026-12-27: town-hut exit → fast travel to Amanaki
  Outpost → ridge-yard framing; bracketed stills in `evidence/fc3_m1_1440/run3` (zero-pan —
  multi-pulse pans don't retrace, see the CURRENT-ISSUES row), sharpen ON measures
  lap-variance 9.8k–11.1k vs rook OFF 6.0k–7.6k at identical luma; rook-vs-halton stills
  near-identical at 2× zoom; zooms `ab_*.png`. Operator verdict 2026-12-27: sharpen stays
  OFF by default. Motion arm run the same day (`run6`, retrace fixed — deadline-scheduled
  pulse legs): side-by-side clip `pan_rook_vs_halton.mp4`, rook left / halton right.
  Operator live verdict then closed it: halton removes motion aliasing better, rook
  shimmers in motion, so **halton is the default** (code switched, clean build
  81AFF256… deployed, md5-differs OK); sharpen declared not needed outright (image
  already sharp; residual aliasing is an edge-blend problem sharpen cannot fix) and is
  dormant. Residual aliased edges remain under halton: stair-step silhouettes on the
  wood-piece wall are identical in rook and halton same-facing stills at 5×
  (`step_zoom_wall.png`, `step_zoom_fence.png`) — not a pattern artifact; the silhouette
  is simply not being blended (history rejection or under-sampling), open.)*
- **M2 (in progress):** motion-source probes S1–S4. Keep runtime behavior unchanged while establishing which sources are usable.
- **M3:** adopt verified sources; simplify reprojection to camera + depth + parsed object motion; re-validate the skeleton against ghosting regressions (NPC, sky, foliage captures).
- **M4:** operator pan verdict; spatial-AA decision; re-rank the issue list. *(Pan verdict done 2026-12-27: halton. Spatial-AA decision done 2026-12-27: no new pass — engine FXAA off by default via the existing toggle (§5 ledger). M4 remainder: re-rank the issue list.)*

### M2 probe results

| Source | Evidence and status |
| --- | --- |
| S1 · Entity transforms | Open. Entity identity and linkage to draws need a separate probe. |
| S2 · Draw transforms | The saved CLOTH shader reads the draw's world matrix and indexed bone palette before projection. This confirms access for that NPC layout. General instance matching remains open. [Amanaki vertex trace](../evidence/fc3_rakyat_1440/gray-full-trace/phase-0-event-2368-vs.asm#L151) |
| S3 · NPC layout coverage | The automatic matcher already accepts two opaque CLOTH material signatures. The Gaztown log records three CLOTH draw IDs. Bytecode from the Amanaki trace matches the CLOTH hash and marks fractional position unused. Remaining work is to identify missed draws on an unprofiled walker. [Gaztown match log](../evidence/fc3_gaztown_auto/matched-draws.log) |
| S4 · Foliage wind | The 840-index `Leaf` draw ignores the bound `cb2` wind vectors. Its leaf deformation constants stayed fixed, and jitter predicted the short-run silhouette shift within 0.04 px. Over a longer 1440p run (48 samples across 10.97 s), all three whole instance buffers changed, but the elements read by the selected draw stayed byte-identical for both instances. The residual screen shift after projection jitter reached 1.11 px. Those instance records cannot explain it. The cause of that residual remains open. Grass uses `cb2` and remains a separate candidate. [Long-run measurements](../evidence/fc3_m2_foliage_1440/branch-instance-analysis.json) · [Coverage](../evidence/fc3_m2_foliage_1440/branch-instance-coverage.png) · [Launch diagnosis](../evidence/fc3_m2_foliage_1440/instance-launch-status.md) |

The captured sources can be investigated independently of the resolve. Their existing live replay was validated with Motion Grid. With Adaptive Motion Grid dropped from the release direction, feeding verified vectors to the Halton resolved-history path belongs to M3.

**S4 broad-leaf palm follow-up.** The operator chose a swaying palm leaf against the sky. At 1440p, a before/after world draw isolated the leaf and identified the 1,068-index instanced shader `f9ec6c69d3d2362d`. The engine's `Grass` shader variant directly uses `_WindSimParamsX` and `_WindSimParamsY` from vertex `cb2`. It combines them with packed vertex wind weights and a height-dependent factor, applies the resulting XY bend, then projects through `cb1[4..7]`. The 24 samples across 5.37 s contained 24 distinct pairs of wind vectors and each sample isolated visible palm coverage. [Position instructions](../evidence/fc3_m2_foliage_1440/broad-leaf/draw-1014-vs.asm#L152) · [Wind capture](../evidence/fc3_m2_foliage_1440/broad-leaf/wind-capture.json) · [Isolated palm sway](../evidence/fc3_m2_foliage_1440/broad-leaf/isolated-palm-sway.gif)

**S4 palm replay.** The opt-in `trace-palm-replay` probe streams native clip positions without rasterizing its extra draws. It replays previous `cb2` wind inputs with the current camera to isolate wind, then with the previous camera to validate full reprojection. Across 47 consecutive 1440p pairs, the 95th-percentile screen-space vertex endpoint error was 0 px in every pair. Reprojecting the prior G-buffer draw mask cut mismatches from 5,052 to 1,735 across comparable in-crop pixels. The debug view isolates wind direction and magnifies its arrows fourfold. M3 owns integration with resolved history. [Vector debug view](../evidence/fc3_m2_foliage_1440/broad-leaf/palm-vector-debug.png) · [Replay measurements](../evidence/fc3_m2_foliage_1440/broad-leaf/palm-vector-replay.json)

**M3 palm integration.** Start with `tools/build/launch_game.ps1 -PalmVectors` (or set `FC3_TAA_PALM_VECTORS=1` before launch). The switch arms the traced 1,068-index palm draw with batches of one to three instances at 2560×1440 with Halton jitter. The F10 TAA tab and `palmvec` console command can disable and re-enable it in that session. The live pass streams the native shader's current and previous clip positions entirely on the GPU. Halton samples its resolved-history buffer through the resulting previous UV, validates each tap against the previous palm mask and scene depth, then applies the normal neighborhood clamp. Background pixels reject taps from a vacated palm. Halton's default and other foliage layouts use the standard resolve.

**M3 live result.** The original hook skipped single-instance batches and keyed continuity on transient input buffers. At the close-up palm, the old identity check dropped prior poses even with 120 successful replays and fresh depth. Accepting the observed batch sizes and tracking the static geometry and index stream kept vectors bound for all 180 consecutive paired frames. Both branches used the same current input, prior resolved history, and a 0.85 history weight to emphasize trails. Across 84,604 clear sky samples recently covered by the leaf, mean residual darkening fell from 7.71 to 0.32 on an 8-bit scale. The zoom also shows a harder silhouette with vectors enabled. This is a paired resolve comparison on one palm, with the normal comparator reading the live branch's history. [Zoom](../evidence/fc3_m2_foliage_1440/broad-leaf/halton-ab/same-frame-comparison.png) · [Clip](../evidence/fc3_m2_foliage_1440/broad-leaf/halton-ab/same-frame-ab.mp4) · [Measurements](../evidence/fc3_m2_foliage_1440/broad-leaf/halton-ab/measurements.json) · [Capture gates](../evidence/fc3_m2_foliage_1440/broad-leaf/halton-ab/capture-gates.log)

**Foliage follow-up.** Profile the wind and projection inputs once per vertex-shader family. Reuse the native replay and depth-checked coverage across compatible meshes and LODs, grouping matches by shader and stable geometry range so separate draws can contribute to the same frame. Validate the `Grass` family on a second mesh and across an LOD switch before widening coverage. The traced `Leaf` shader needs its own input profile because it ignores the palm's `cb2` wind vectors.

## 8. Hard limits (unchanged)

Never start NEW GAME; saves and `data_win32/` are read-only. Single `d3d11.dll` deploy, no stale `dxgi.dll`. Close the game when not actively testing. Visual issues require visual evidence in the evidence dir, presented to the operator.
