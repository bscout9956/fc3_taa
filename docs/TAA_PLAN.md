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
| Post-resolve sharpen | Standard | Slightly re-exposes high-frequency noise; that is the point | To add (M1) |
| FXAA/SMAA spatial pass | Standard | Spatial softening; does nothing for temporal aliasing | Decision point (M4) |

## 6. Work items (carried from the archived TOP-ISSUES, re-scoped)

1. **Reflex sight jitter/smear.** Compare housing vs glass across Rook phases and during pans. Sight path is capture-only (225 MiB paired HDR at 1440p); a live implementation needs a compact mask. Check interaction with the new sharpen pass.
2. **NPC ghosting.** §4 expansion. Operator's highest-confidence item: the information is in the game, it just has to be parsed.
3. **Foliage shimmer.** S4 probe first. Stationary shimmer is a rejection/gate question; motion shimmer is a vector question; do not conflate them.
4. **Terrain edge stepping.** Re-scoped: skeleton + sharpen + halton A/B first. Coverage redesign parked. Operator pan verdict decides whether anything further is warranted.

## 7. Milestones

- **M0 (done, this session):** archive TOP-ISSUES, land this plan, record operator direction and verdicts in CURRENT-ISSUES.
- **M1:** sharpen toggle + rook-vs-halton aliasing A/B, one session, bracketed protocol.
- **M2:** motion-source probes S1–S4, no behavior change; ledger verdicts with evidence.
- **M3:** adopt verified sources; simplify reprojection to camera + depth + parsed object motion; re-validate the skeleton against ghosting regressions (NPC, sky, foliage captures).
- **M4:** operator pan verdict; spatial-AA decision; re-rank the issue list.

## 8. Hard limits (unchanged)

Never start NEW GAME; saves and `data_win32/` are read-only. Single `d3d11.dll` deploy, no stale `dxgi.dll`. Close the game when not actively testing. Visual issues require visual evidence in the evidence dir, presented to the operator.