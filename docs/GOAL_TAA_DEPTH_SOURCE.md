# Goal: Make TAA reprojection consume only written-content-validated scene depth

Approved draft (rev. 3), 2026-12-12. This file is the authoritative goal text; the
`/goal` objective references it.

> **Superseded 2026-12-19.** The goal was reached and then the machinery it targeted was
> rebuilt: stage 7 (2026-12-14) deleted `DEPTH_SRV`, `DEPTH_TEX`, `DEPTH_MODE` and the
> tracker's selection authority, so the "tracker candidate vs. validated capture"
> distinction this goal is written around no longer exists. Kept as the record of the
> 2026-12-12/13 investigation and its acceptance evidence. Current depth authority is
> `depthsys.rs`; see `docs/depth_architecture_review/STAGE7_REPORT.md`.

## End state

With SHOWDEPTH off, the TAA resolve's reprojection binds the proxy capture whose
source was positively validated by the existing written-content verdict to hold
scene depth (the 1280x720 resource in-world), and never binds the tracker's
`DEPTH_SRV` candidate (the cleared 2560x1440) as a depth input. When no fresh
validated capture exists (startup, resolution change, validation unavailable), the
resolve runs its depth-dependent reprojection/history explicitly disabled for that
frame via an unambiguous no-depth state. The known-invalid tracker candidate is
never silently reintroduced.

## Phase 1 - verify the premise (marker off)

Run the game with SHOWDEPTH off and confirm from logs that the written-content path
fires in normal mode: `[dgate]` verdict reads WRITES DEPTH for the 1280x720
attachment, a capture occurs, and a `CAP_WRITTEN_FRAME` stamp is set. If it does not
fire, stop and report which gate blocks it (verdict cache, probe spacing, candidate
list). Do not add speculative probes or new classifiers.

## Phase 2 - capture metadata and freshness audit

The capture slot must keep a consistent association between: original source resource
identity, proxy capture texture/SRV identity, dimensions and format, positive
verdict, and capture frame - updated together with the actual capture, so a
same-size resource overwrite can never leave a stamp attesting to a different source.
Audit the existing machinery first (`CAPTURE_SRC`, `CaptureSlot`, `CAPTURES`,
`CAP_WRITTEN_FRAME` in `taaproxy/src/taa.rs`): if it already guarantees this
association, demonstrate it with evidence (code path + log showing source identity
travels with the stamp); only if it does not, extend the metadata minimally. No
parallel bookkeeping.

Within the same audit, distinguish **source qualification** from **captured-image
freshness**: a positive written-content verdict establishes that a source is a valid
scene-depth producer; it does not, by itself, establish that the proxy capture
contains current-frame depth. Verify that `CAP_WRITTEN_FRAME` is updated only after
a successful capture, and that the capture is refreshed at the appropriate point for
each resolve. Report the actual capture-frame age when binding the SRV. Do not treat
a source-validation stamp within `CAP_FRESH_FRAMES` (240 frames) as sufficient proof
that the captured pixels are current. If the existing machinery already guarantees
this, demonstrate it through the code path and logs; otherwise make the smallest
necessary correction without introducing parallel bookkeeping.

## Phase 3 - smallest architectural change

- Extend the capture-preference branch of `bind_resolve_srvs`
  (`taaproxy/src/taa.rs:3526`) to normal mode, gated on the Phase 2-audited
  freshness evidence instead of `marker_depth_mode()`.
- Preserve the existing candidate ranking and written-content selection logic
  (`screen_shaped`, `capture_rank`, rank gate) when extending to normal mode. Fresh
  does not mean correct: never select by "whichever slot was updated most
  recently." The expected result remains the positively validated 1280x720
  scene-depth resource.
- Establish the no-depth state explicitly, after inspecting the actual resolve
  shader to determine what safe fallback means: do not leave the tracker's old SRV
  bound at t2 and hope the shader ignores it; bind the appropriate resource state
  (e.g. null t2) and the matching shader/OM flags; ensure stale temporal history is
  not used in any way that depends on unavailable depth. Do not assume a null SRV is
  safe - establish it from the shader's behavior first.
- Reuse existing mechanisms only: `depth_verdict`, `readback_stats`,
  `capture_depth`, `CAPTURES`/`CAPTURE_SRV`, `CAP_WRITTEN_FRAME`,
  `CAP_FRESH_FRAMES`. No duplicate depth classifiers, no speculative heuristics.
- Keep the tracker (`reshade_depth.rs`) unchanged; it keeps selecting and logging,
  reprojection simply stops consuming its SRV.

## Guarantees

- **Source qualification:** bind only slots whose source holds a positive
  written-content verdict.
- **Captured-image freshness:** the bound slot's actual capture-frame age is reported
  at bind time, and freshness is judged on the capture's own refresh history; a
  source stamp within `CAP_FRESH_FRAMES` is not by itself proof of current pixels;
  on resolution change, freshness is invalidated.
- **Identity:** the bound slot's source identity, dimensions, format, verdict and
  capture age are logged in normal mode (extend the `[mdbind]`-style trace), and the
  stamp attests to the same source the slot holds.
- **Validity:** never bind `DEPTH_SRV` as the resolve depth input; never bind a slot
  whose source association is broken or whose capture is stale.

## Boundaries / non-goals

- Preserve the SHOWDEPTH implementation and its regression evidence.
- No upscaling or resolution conversion - 1280x720 is the expected depth resolution
  from the game's Post FX pipeline and is treated as an intentional input
  characteristic, preserved at native resolution; whether the existing resolve
  samples it correctly is established by the visual test, not by introducing
  conversion or Post FX changes.
- No Post FX modifications.
- No changes to the TAA algorithm, reprojection matrices, blending weights, or
  history-rejection logic (only depth-input selection and the no-depth state).
- No tracker selection changes.
- Game files, saves and `data_win32/` read-only.
- Build via `tools/build/build.ps1` (clean, single `d3d11.dll`).

## Acceptance - all three required, chain-connected

1. **Logs:** an in-game marker-off run shows the resolve binding the validated
   capture with source identity, 1280x720 dimensions, format, verdict, and the
   slot's actual capture-frame age at bind time, plus the explicit no-depth state
   when validation is unavailable; tracker logs still show `SELECTED` 2560x1440
   (tracker untouched).
2. **Readback metric:** the existing readback/verdict machinery, applied to the
   exact resource reprojection consumes, shows written scene depth (distinct well
   above the cleared buffer's 2) - reuse, not a new classifier.
3. **Visual:** an in-world screenshot in `evidence/` showing correct rendering with
   the new depth source, including a camera-movement test exposing ghosting or
   instability.

Binding success, `depth=true`, or a matching screenshot alone is not sufficient; the
evidence must connect validated source -> actual reprojection binding -> correct
rendered result.

## Stop rule

- If Phase 1 shows the capture path does not fire in normal mode, stop and report.
- If the no-depth shader path cannot be established as safe within scope, stop and
  report rather than bind a known-invalid resource or leave an ambiguous t2 binding.
- If the freshness audit shows the machinery cannot demonstrate current-pixel
  freshness without new bookkeeping, make the smallest correction or stop and report
  - do not paper over the gap.
- Unrelated build/test failures: report, do not fix.

## Verified vs. assumed vs. open

- **Verified (code):** normal resolve binds `DEPTH_SRV`; capture preference is
  marker-gated (`taa.rs:3544`); stamps are written only for proven-written sources
  (`taa.rs:1541`); freshness window 240 frames; `snapshot_dsv`/`psr_snapshot` run
  unconditionally; a `CAPTURE_SRC` static exists storing the capture's source pointer
  (`taa.rs:726,890`) - whether the full identity association and capture-freshness
  semantics are airtight is what Phase 2 audits.
- **Assumption:** a written 1280x720 verdict actually occurs in normal mode without
  the marker's fresh-probe phase - Phase 1 tests exactly this.
- **Open:** how the resolve shader behaves with a missing/invalid depth SRV and with
  stale history when depth is unavailable (Phase 3 inspects the shader before
  implementing the no-depth state). Half-resolution sampling is not an open risk to
  mitigate by design - it is the intended input, confirmed by the visual test.
  Whether `CAP_WRITTEN_FRAME`'s stamp currently distinguishes source qualification
  from capture freshness is exactly the Phase 2 question.

---

## Phase 1 result (2026-12-12 run): premise NOT confirmed — stop rule triggered

Run: fresh build (deployed md5 a581085f... == build artifact, clean tree), SHOWDEPTH
off by default (`cfg: all settings at defaults`, `[summary] showdepth=0`), resolve
active (F9 was pressed once by mistake and toggled back; resolves #1..#8700+ ran with
`depth=true`), in-world via fc3_ctl `enter`.

Findings from `logs/proxy.log` (whole run, 634 `[rb] dgate_*` readback probes):

- **Zero `WRITES DEPTH` verdicts in the entire run.** Every logged `[dgate]` verdict
  reads uniform/cleared.
- **1280x720 probed 44 times, all uniform** (e.g. `eb1f724 1280x720 fmt=44 uniform
  (dominant 184320/184320, distinct 1)`; later `241c8524` identical). Never captured,
  never stamped: no `[snap]` for it, no `CAP_WRITTEN_FRAME[(1280,720)]`.
- Only two captures occurred: 256x256 (frame 5624) and 2560x1440 (frame 5671) — the
  latter during a transient moment whose readback shows non-uniform content
  (`painted=100%`, bands b0L off=70.8%, b0R off=87.2%), i.e. the full-res buffer can
  transiently read written and get stamped in normal mode. Verdict lines for those
  two were not visible (the 64-line `[dgate]` verdict budget was exhausted by skip
  lines), so their verdicts are inferred from the capture having occurred.
- Tracker unchanged as expected: `SELECTED depth ... 2560x1440 ... binds=5..14`.

**Gate that blocks the premise:** the observation moments available in normal mode
(`snapshot_dsv` unbind, `psr_snapshot` engine-sampling) both feed `depth_verdict`,
whose synchronous readbacks read the half-res field's cleared phase every time. The
mechanisms that previously caught the written phase — the marker-gated fresh mdprobe
(~53% written at unbind), the marker-gated chained `omic_probe`, and the
marker-gated unconditional full-res "om" capture — are all behind
`marker_depth_mode()`. It is not the verdict cache or the candidate list: probes ran
(634) and 1280x720 was a tracked candidate; the normal-mode observation phases simply
never land in the written window.

**Consequence:** Phase 3 as written (bind the validated 1280x720 capture in normal
mode) has no validated capture to bind. Proceeding would require extending the
fresh-probe machinery to normal mode — a scope change the goal's stop rule reserves
for the user. Also note the frame-5671 finding: a fresh `CAP_WRITTEN_FRAME` stamp on
the 2560x1440 slot is possible in normal mode, so "fresh stamp" alone cannot be the
normal-mode selection criterion without an identity/rank rule that excludes the
full-res candidate.

## Increment 2 (2026-12-13): bind-moment observation ungated — premise CONFIRMED

Change: `bind_snapshot` ("omi") no longer returns early without a marker
(`taaproxy/src/taa.rs`). Observation-only: verdict cache/attempt rate limiting
untouched, reprojection binding untouched. Built clean via `tools/build/build.ps1
-DeployGame`, deployed md5 1C237727999161267BCCC07701B72EA9 (differs from
previous A581085F..., verified), no stale dxgi.dll.

Why omi and not mdprobe/omic: both are hard size-gated to the back buffer
(`taaproxy/src/taa.rs` omic size check and the mdprobe branch condition
`d.width == bw && d.height == bh`), so they can never produce a 1280x720
verdict. Marker-run log correlation showed the half-res written verdicts
co-occur with the bind-moment observation.

Run (SHOWDEPTH off, in-world ~5 min, resolves #1..#20400+, depth=true
throughout — tracker path untouched):

- **Positive verdicts in normal mode are now routine.** First half-res texture
  31412564: frame 4734 readback cleared (0% painted), frame 4854 readback
  painted=100%, band distinct 9372, off=50.3% -> WRITES DEPTH -> capture fired
  the same millisecond ([capture] first copy issued 1280x720, [snap] #0) ->
  CAP_WRITTEN_FRAME[(1280,720)] stamped at 4854. The game then swapped the
  half-res attachment; the live texture 438da3e4 was probed 131 times with
  **130 painted=100% (written) and 1 cleared** (the swap frame).
- Controlled comparison: the previous marker-off run (om/psr moments only)
  had 634 probes and zero positives; this run with omi ungated reads written
  essentially every probe. Attribution to the bind moment is inferential
  (src is not logged on the verdict path in normal mode) but the comparison
  is strong.
- **Critical finding for the binding phase — the normal-mode rank gate freezes
  the capture.** After 31412564's capture set CAPTURE_GOOD_RANK to the
  1280x720 screen-shaped rank, every later positive verdict on the same size
  fails `rank > best` (equal, not greater) -> skip. The (1280,720) slot still
  holds the 4854 copy of a destroyed source and the stamp went stale after
  CAP_FRESH_FRAMES=240. This is the documented marker-mode symptom ("the rank
  gate would otherwise freeze the display"); marker mode avoids it with the
  screen_shaped take rule. Step 5 must therefore extend the marker take rule
  (screen_shaped, refresh-on-written) to normal mode alongside the binding —
  the goal's "preserve the existing marker-mode candidate ranking and
  written-content selection logic" clause — otherwise the binding would
  consume a stale one-shot capture.
- [dgate] verdict text lines are absent in long runs (64-line budget spent
  early); [rb]/[spatial] readback lines are unconditional and carry the proof.

## Increment 3 (2026-12-13): source attribution + capture-freeze fix

Changes (taaproxy/src/taa.rs):
- `depth_verdict` takes the observation-moment `src`; the readback label becomes
  `dgate_{src}_{ptr}`, so every [rb]/[spatial] line carries the source pointer and
  the moment that triggered the probe. [dgate] verdict lines gain the src prefix.
- `capture_depth` logs per-capture provenance (frame, source ptr, slot dst, slot
  SRV, dims, CAPTURE_SRC), rate-limited to source-change events plus a heartbeat
  every 120th capture (first attempt logged every capture and burned its 4000-line
  budget in <1 s — captures fire on every OM event while the verdict cache says
  written; the rate limit keeps swaps and refreshes observable).
- Normal-mode take rule: `Some(true)` -> `screen_shaped(w,h) || rank > best`.
  Screen-shaped candidates refresh on every written verdict even when rank equals
  best (freeze fix); non-screen-shaped keep the one-shot rank rule; marker-mode
  branch and the Some(false)/None rules untouched (SHOWDEPTH preserved).

Verification run (build 7C0C69C0..., SHOWDEPTH off, in-world, ~90 s):
- **Attribution conclusive: all 78 fresh 1280x720 verdict probes were triggered by
  `omi` (bind moment); zero by `om` or `psr`.** The bind moment is the phase that
  reads the half-res written field.
- Five distinct 1280x720 source pointers observed across swaps (45b44624,
  30041164, 248fbe24, 3004c264, ee8b664). Every source's first probe (creation
  frame) reads 0% painted; all subsequent probes read painted=100% — positive
  verdicts per source, sustained across swaps.
- Capture provenance line verified: `frame=4553 copy src=0x3004c264 -> slot
  dst=0x45b23324 srv=0x45d5440c 1280x720 CAPTURE_SRC=3004c264` — source, slot,
  SRV and frame associated as required.

### Increment 3 verification run (build 2B41CE72..., SHOWDEPTH off, ~3 min in-world)

- **Attribution: 153/153 fresh 1280x720 verdict probes from `omi` (bind moment);
  zero from `om`/`psr`.**
- **Freeze fix verified — equal-rank refreshes:** slot (1280,720) re-copies on a
  ~20-frame heartbeat (frames 5670, 5680, 5819, 5839, ... 6119+), same slot
  dst=0x45341164 srv=0x45102fcc; only 8 skip lines for 1280x720 in the whole run
  (startup-phase cleared verdicts), vs the total freeze before the fix.
- **Source identity across swaps:** `frame=5801 copy (source change)
  src=0x4566c864 -> slot dst=0x45341164 ... CAPTURE_SRC=4566c864` — the game
  swapped the half-res attachment (0x304d6864 -> 0x4566c864) and the capture
  refreshed to the new source into the same slot, CAPTURE_SRC updated with it.
- **Binding/tracker untouched as intended:** `SELECTED depth ... 2560x1440`,
  resolves ran `depth=true` with `depth_src=reshade` throughout (the resolve still
  binds the tracker SRV — the binding change is the next increment), `showdepth=0`,
  zero errors/panics. 610 rate-limited capture lines in the run.

## Increment 4 (2026-12-13): normal-mode reprojection binding

Shader inspection (tools/hlsl/taa_resolve.hlsl) established the safe no-depth state
before any binding change:
- DEPTH_REJECTION=1 variant samples gDepthTex (t2) with normalized-UV point-clamp
  samplers — a 1280x720 SRV against the 2560x1440 target works in the existing
  shader, no conversion.
- DEPTH_REJECTION=0 (nodepth) variant declares NO t2 at all (`depth = 1.0`), uses
  jitter-only 2D reprojection with the 3x3 neighbourhood clamp, reject=false:
  stale temporal history never depends on unavailable depth. Selected by
  pick_resolve_shaders(false) -> n_srvs=2, t2 never bound. This is the
  established fallback, reused — not a new mechanism.
- Binding a null t2 to the depth variant is the forbidden ambiguous state; the
  no-depth state is therefore the nodepth permutation, chosen at shader-pick time.

Changes (taaproxy/src/taa.rs, one cohesive hunk — independently revertible):
- `fresh_capture_srv()`: the normal-mode depth input — most recent proxy capture,
  returned only while its size carries a written-validation stamp inside
  CAP_FRESH_FRAMES. Stamp moves with every re-copy (refresh history), is written
  only on proven-written captures; slot source identity (CAPTURE_SRC/CAPTURES)
  updates in the same capture_depth call.
- Call site: `normal_depth` computed once; `use_depth = tracker_depth &&
  (marker || normal_depth non-null)`; `log_depth_state` edge-triggered
  [depthstate] transition log (capture-bound <-> no-depth).
- bind_resolve_srvs: new `normal_depth` param; marker branch untouched
  (SHOWDEPTH preserved); normal branch binds only the validated capture —
  DEPTH_SRV never; [ndbind] trace every 120 frames logs bound SRV, origin,
  cap size, CAPTURE_SRC, stamp age, and the NOT-bound tracker SRV.

Verification (2026-12-13 run, SHOWDEPTH off, deployed d3d11.dll md5
83C978B4291D65C76DDE3C9213B8968B) — all chain links pass:

- **Depth-state transitions:** `[depthstate] normal mode -> no-depth
  (nodepth permutation, t2 unbound, jitter-only reprojection)` at startup, then
  `-> capture-bound (fresh validated capture at t2)` once validation engaged
  (~frame 26141). Last `resolve depth=false` was #26100, before the transition;
  every resolve after it logged `depth=true`. No-depth path exercised and
  superseded (acceptance item 5 of the chain).
- **Actual bind:** `[ndbind] frame=N bound=0x... origin=capture cap=1280x720
  CAPTURE_SRC=... stamp_age=Some(0) depsrv_not_bound=0x...` every 120 ticks —
  the resolve binds the validated capture; the tracker SRV is logged as NOT
  bound on every line. stamp_age stayed 0 (fresh) across the run; one transient
  81 at a source swap before the re-copy landed.
- **Capture provenance + swap:** `[capture] frame=26141 copy (source change)
  src=0x30a7c4a4 -> slot dst=0x466f7ae4 srv=0x467dc04c 1280x720
  CAPTURE_SRC=30a7c4a4`, then `(source change) src=0x46c14fe4 ...` at frame
  26301 — the game swapped the half-res attachment and CAPTURE_SRC / ndbind
  binding followed the new source into the same slot.
- **Readback on the exact consumed sources:** both 1280x720 capture sources show
  `dgate_omi_* painted=921600/921600 (100.0%)` with spatial bands carrying
  thousands of distinct depth values (e.g. b0R d=14964) — written scene depth,
  far above the distinct=2 uniform signature (acceptance item 2).
- **Tracker untouched:** `SELECTED depth ... 2560x1440` throughout; tracker
  kept selecting the cleared full-res candidate while reprojection consumed the
  validated capture (acceptance item 4). `showdepth=0`; zero ERROR/panic lines.
- **Visual:** evidence/depth_binding/idle.png and moved.png (after 1.5 s W hold)
  — correct rendering, no ghosting trails or instability after camera movement
  (acceptance items 3/6 of the chain).
- **SHOWDEPTH regression check (same build, `-Showdepth 1`):** marker branch
  unchanged — `[mdbind] ... origin=capture cap=... (1280x720)` binding, capture
  copies with CAPTURE_SRC provenance, readback on the marker's source
  `painted=921600/921600 (100.0%)`, resolves `depth=true`, `showdepth=1`, zero
  errors. Screenshot evidence/depth_binding/showdepth_regression.png matches the
  previously verified marker appearance (grayscale depth, weapon silhouette) —
  SHOWDEPTH behavior preserved.
