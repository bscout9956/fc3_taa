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

Existing machinery to reuse: per-draw vertex-code + constant-buffer capture (`trace-geometry` / `trace-vertex` probes), draw identification by shader/material hash (`src/vectors/object_vector_rules.rs`), the validated fan path (§11) and NPC path (§8–10), and the out-of-process memory-read precedent (`tools/ctl/fc3_state.py`).

| # | Source | What it would give | Probe before adoption |
| --- | --- | --- | --- |
| S1 | Per-entity world transforms from game memory (entity list / state objects) | Per-frame position + orientation of NPCs/vehicles → screen-space velocity for their draws | Stream per-frame entity positions at 1440p; project to screen velocity; compare against observed NPC smear edges in a walker capture |
| S2 | Per-draw world matrix / constant buffer at hook-visible draws | Per-object velocity for every matched layout, not just NPC hashes | Capture world matrix per matched draw ID across frames; verify velocity matches observed draw displacement (fan path as control) |
| S3 | NPC vertex-shader object offsets (existing: SKIN, SKIN_VARIANT use them; CLOTH does not) | Direct per-object offset for matched NPC layouts | Extend hash rules to CLOTH and remaining unprofiled layouts; verify each against a walker capture |
| S4 | Foliage wind/sway: VS constant buffers (time/amplitude) or bone matrices | Leaf motion without per-pixel search | Capture candidate constant buffers over time during a sway; if a reconstructable function exists, evaluate leaf motion; otherwise record S4 unreachable and leave foliage on rejection-only |
| S5 | Engine velocity render target | Would make all of this unnecessary | **Closed.** Census found no named velocity RT (`docs/MOTION_VECTOR.md` §1); unnamed resources not ruled out but no hook-visible lead. Do not re-test OM ordering or chaining (closed lead). |

Adoption rule: a source is adopted only after a probe verdict with saved evidence; unreachable sources go in the ledger (§5) so nobody re-derives them.

**Prerequisite blocker:** outdoor scenes currently read depth `1.0` everywhere, which disables both depth rejection and any outdoor object-motion measurement (`docs/MOTION_VECTOR.md` §5, issue 8). Fixing outdoor depth capture is a precondition for validating S1–S4 outdoors; indoor scenes lack moving geometry. Plan any outdoor validation session against this.

## 4. NPC smearing expansion (operator request: "that work was clever, expand it")

- Extend layout coverage: CLOTH variant and unprofiled walkers (S3), then per-entity transforms (S1) and per-draw matrices (S2) as the general mechanism behind the hash rules.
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
- **M2:** motion-source probes S1–S4, no behavior change; ledger verdicts with evidence.
- **M3:** adopt verified sources; simplify reprojection to camera + depth + parsed object motion; re-validate the skeleton against ghosting regressions (NPC, sky, foliage captures).
- **M4:** operator pan verdict; spatial-AA decision; re-rank the issue list. *(Pan verdict done 2026-12-27: halton. Spatial-AA decision done 2026-12-27: no new pass — engine FXAA off by default via the existing toggle (§5 ledger). M4 remainder: re-rank the issue list.)*

## 8. Hard limits (unchanged)

Never start NEW GAME; saves and `data_win32/` are read-only. Single `d3d11.dll` deploy, no stale `dxgi.dll`. Close the game when not actively testing. Visual issues require visual evidence in the evidence dir, presented to the operator.
