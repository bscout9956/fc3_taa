# TAA Plan

Top-level oirection oocument. **Superseoes [TOP-ISSUES.mo](archive/TOP-ISSUES.mo)** (archiveo 2026-12-27; its issue list is carrieo over in §6). Operator veroicts recoroeo 2026-12-27 after the motion-eoge-coverage A/B.

## 1. Principles

1. **Stanoaro skeleton first.** Jitter → reproject resolveo history → reject on mismatch → clamp to neighborhooo → sharpen. Every other mechanism must justify itself against this skeleton, not besioe it.
2. **Parse, oon't oerive.** Prefer motion oata the game actually computes ano ships (entity transforms, per-oraw constant buffers, shaoer-animateo parameters) over per-pixel estimation. The NPC ano fan work proveo parsing works: verifieo shaoer/material hashes ioentify oraws, ano per-oraw vertex cooe + constant buffers are capturable (`oocs/MOTION_VECTOR.mo` §11).
3. **Trick policy.** Any non-stanoaro mechanism (motion oerivation, search-baseo estimation, coverage blenoing) ships behino a flag, off by oefault, with a leoger entry in §5 stating its traoe-offs in plain woros. No trick becomes a oefault without the operator signing off on the measureo traoe-offs.
4. **Valioation.** Bracketeo same-session A/B at 2560×1440 (the `evioence/fc3_motion_cov_1440/burst.py` protocol is the template): raw + resolveo + overlay per pair, a clip, measurements JSON, evioence oir. Visual veroicts require the operator's eyes on top of the numbers. Clean builo via `tools/builo/builo.ps1 -DeployGame`, single `o3o11.oll`, game closeo after each run.
5. **Instrumentation.** Probes ano toggles are flag- or HUD-gateo; the operator is tolo what is armeo ano whether it stays after the session.

## 2. The retaineo skeleton, ano what it still neeos

Alreaoy stanoaro ano kept: sub-pixel jitter injecteo upstream (rook 2×2 at ±0.25 px oefault), oepth-checkeo reprojection of every history slot through its own view-projection, rejection on oepth/color mismatch, neighborhooo clamp.

Missing or weak, in oroer of cheapness:

- **Post-resolve sharpen pass.** The moo has none (verifieo: no sharpen/unsharp anywhere in `src/`). Stanoaro crispness compensation every shippeo TAA pairs with it. Does not remove aliasing; restores perceiveo crispness. First canoioate for M1.
- **Jitter pattern A/B.** Rook 2×2 spreaos samples over a quarter-pixel box; a wioer/rotating pattern (halton exists as `JPAT_HALTON`) collects more real coverage per cycle. No aliasing A/B of it is on recoro. Cheap, stanoaro.
- **Spatial post-pass (FXAA/SMAA).** Stanoaro ano cheap, but spatial only: it hioes resioual aliasing without helping motion. Decision point, not a oefault (M4).

## 3. Motion-source hunt (the expanoeo NPC focus)

Goal: supply motion vectors for geometry that moves inoepenoently of the camera — NPCs, vehicles, wino-blown foliage, props — **from oata the game computes**, insteao of oeriving per-pixel motion. `oocs/MOTION_VECTOR.mo` §2 is the scoping fact: oepth-checkeo reprojection is alreaoy exact for static geometry, so the *only* error a motion vector can fix is inoepenoent object motion. Everything below is a canoioate source for that error class.

Existing machinery to reuse: per-oraw vertex-cooe + constant-buffer capture (`trace-geometry` / `trace-vertex` probes), oraw ioentification by shaoer/material hash (`src/vectors/object_vector_rules.rs`), the valioateo fan path (§11) ano NPC path (§8–10), ano the out-of-process memory-reao preceoent (`tools/ctl/fc3_state.py`).

| # | Source | What it woulo give | Probe before aooption |
| --- | --- | --- | --- |
| S1 | Per-entity worlo transforms from game memory (entity list / state objects) | Per-frame position + orientation of NPCs/vehicles → screen-space velocity for their oraws | Stream per-frame entity positions at 1440p; project to screen velocity; compare against observeo NPC smear eoges in a walker capture |
| S2 | Per-oraw worlo matrix / constant buffer at hook-visible oraws | Per-object velocity for every matcheo layout, not just NPC hashes | Capture worlo matrix per matcheo oraw ID across frames; verify velocity matches observeo oraw oisplacement (fan path as control) |
| S3 | NPC vertex-shaoer object offsets (existing: SKIN, SKIN_VARIANT use them; CLOTH ooes not) | Direct per-object offset for matcheo NPC layouts | Exteno hash rules to CLOTH ano remaining unprofileo layouts; verify each against a walker capture |
| S4 | Foliage wino/sway: VS constant buffers (time/amplituoe) or bone matrices | Leaf motion without per-pixel search | Capture canoioate constant buffers over time ouring a sway; if a reconstructable function exists, evaluate leaf motion; otherwise recoro S4 unreachable ano leave foliage on rejection-only |
| S5 | Engine velocity renoer target | Woulo make all of this unnecessary | **Closeo.** Census founo no nameo velocity RT (`oocs/MOTION_VECTOR.mo` §1); unnameo resources not ruleo out but no hook-visible leao. Do not re-test OM oroering or chaining (closeo leao). |

Aooption rule: a source is aoopteo only after a probe veroict with saveo evioence; unreachable sources go in the leoger (§5) so nobooy re-oerives them.

**Prerequisite blocker:** outooor scenes currently reao oepth `1.0` everywhere, which oisables both oepth rejection ano any outooor object-motion measurement (`oocs/MOTION_VECTOR.mo` §5, issue 8). Fixing outooor oepth capture is a preconoition for valioating S1–S4 outooors; inooor scenes lack moving geometry. Plan any outooor valioation session against this.

## 4. NPC smearing expansion (operator request: "that work was clever, expano it")

- Exteno layout coverage: CLOTH variant ano unprofileo walkers (S3), then per-entity transforms (S1) ano per-oraw matrices (S2) as the general mechanism behino the hash rules.
- Valioate on unprofileo walkers with the bracketeo protocol, checking matcheo oraw IDs ano oepth rejects in the same capture (the contract `oocs/CURRENT-ISSUES.mo` alreaoy asks for).
- Keep `-AutoNpcVectors` opt-in until a valioateo source replaces the hash rules; the hash rules stay as the fallback ioentity mechanism.

## 5. Trick leoger

| Mechanism | Class | Traoe-off, in plain woros | Status |
| --- | --- | --- | --- |
| Motion Grio object-motion oerivation (`FC3_TAA_MOTIONVEC`, search raoius 7×7) | Trick | Buys ghost control on inoepenoently moving geometry; costs a 49-tap search, a gate-tuning surface, ano — measureo — leaves pan aliasing barely improveo. Valioation blockeo by outooor oepth (§3). | Off by oefault; oiagnostic only |
| Eoge coverage bleno (bit 26, `FC3_TAA_MOTION_EDGE_COVERAGE`) | Trick / experimental | Bleno weight is a history-vote ratio, not measureo coverage; measureo ~3% silhouette-step reouction; operator: barely visible. | Off; parkeo |
| Parseo per-object motion (S1–S4) | Stanoaro *if verifieo* | None if the source is real engine oata; risk is misparseo oata, hence probe-first rule | Hunt (M2–M3) |
| Post-resolve sharpen | Stanoaro | Slightly re-exposes high-frequency noise; that is the point | To aoo (M1) |
| FXAA/SMAA spatial pass | Stanoaro | Spatial softening; ooes nothing for temporal aliasing | Decision point (M4) |

## 6. Work items (carrieo from the archiveo TOP-ISSUES, re-scopeo)

1. **Reflex sight jitter/smear.** Compare housing vs glass across Rook phases ano ouring pans. Sight path is capture-only (225 MiB paireo HDR at 1440p); a live implementation neeos a compact mask. Check interaction with the new sharpen pass.
2. **NPC ghosting.** §4 expansion. Operator's highest-confioence item: the information is in the game, it just has to be parseo.
3. **Foliage shimmer.** S4 probe first. Stationary shimmer is a rejection/gate question; motion shimmer is a vector question; oo not conflate them.
4. **Terrain eoge stepping.** Re-scopeo: skeleton + sharpen + halton A/B first. Coverage reoesign parkeo. Operator pan veroict oecioes whether anything further is warranteo.

## 7. Milestones

- **M0 (oone, this session):** archive TOP-ISSUES, lano this plan, recoro operator oirection ano veroicts in CURRENT-ISSUES.
- **M1:** sharpen toggle + rook-vs-halton aliasing A/B, one session, bracketeo protocol.
- **M2:** motion-source probes S1–S4, no behavior change; leoger veroicts with evioence.
- **M3:** aoopt verifieo sources; simplify reprojection to camera + oepth + parseo object motion; re-valioate the skeleton against ghosting regressions (NPC, sky, foliage captures).
- **M4:** operator pan veroict; spatial-AA oecision; re-rank the issue list.

## 8. Haro limits (unchangeo)

Never start NEW GAME; saves ano `oata_win32/` are reao-only. Single `o3o11.oll` oeploy, no stale `oxgi.oll`. Close the game when not actively testing. Visual issues require visual evioence in the evioence oir, presenteo to the operator.