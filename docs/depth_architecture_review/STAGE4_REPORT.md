# Stage 4 report — unify acquisition (REDESIGN_SPEC Rev. 4.3, §7)

Date: 2026-12-14. Checkpoint base: `10e2f46` (stage 3). Build: `tools/build.ps1 -DeployGame`
(clean, i686 release) — BUILD OK; deployed `d3d11.dll` md5
`3A5BE5A74D39E8A6BF13C45ACCF06CF5`, differs from the previously deployed binary
(`47B4B9CBE689C170E9B8AEE52064C67E`) and from the stage-3 build (`752E953E…`, per
STAGE3_REPORT — a later test/deploy cycle had replaced the bin copy before this build);
single DLL in the game bin, no stale `dxgi.dll`.
Code touched: `taaproxy/src/{depthsys,taa,reshade_depth}.rs` only — `git diff
taaproxy/src/thunks.rs` is empty (0 lines).

## 1. Removal inventory (what was deleted)

| Removed | Was | Replaced by |
|---|---|---|
| `CAPTURE_TEX/SRV/W/H/SRC` atomic group + `CAPTURE_FAIL_LOGGED/NULL_LOGGED/LOGGED` (taa.rs) | pointer/size aliases stamped by the marker capture path | `CaptureRecord` fields (`src`, `slot_tex`, `size`, `ctx`) + pool statistics; a comment at the old statics site points at `depthsys::CaptureManager` |
| `CAPTURES` map `(w,h)→CaptureSlot`, `CAPTURED`, `CAP_WRITTEN_FRAME` (taa.rs) | (w,h)-keyed slot map with a write-only counter and a (w,h)-keyed freshness stamp | `depthsys::CapturePool`: one slot per exact (w,h), budget-gated; freshness is the per-record capture frame (§1.5 rule 5) — a stamp another resource cannot inherit |
| `ensure_capture` (taa.rs) | per-size slot (re)creation | `CaptureManager::create_slot`/`ensure_slot`: budget gate **before** allocation, same descriptors as before (R24G8_TYPELESS tex + R24_UNORM_X8_TYPELESS SRV), device calls issued outside the pool lock (they re-enter hooked thunks), explicit `release` on every race-lost path (SyncPtr is Copy and never releases on drop) |
| `capture_depth` (taa.rs) | the marker-branch GPU-to-GPU copy | `depthsys::capture` — same `CopyResource` via the context vtable (slot 47) on the hook's context; the `RESOLVE_OM_ACTIVE` suppression guard is untouched (it lives in the `snapshot_dsv` path, unchanged) |
| `note_clear_dsv` capture trigger (taa.rs) | capture side effect on DSV clears | observation-only per the §2.1/§2.2 rows; the `[clear-dbg]` diagnostic is kept |
| Tracker `Backup` struct, `backups` field, `create_backup`, `BackupDesc`, `need_backup`/`SelectionPlan.backup`, the fallback copy, and the `on_clear` backup-copy branch (reshade_depth.rs) | per-clear full-screen backup copy (REVIEW.md §5.4) | deleted per §2.2's `on_clear` row; clears are recorded as observations only; `ClearStats.copied_during_frame` is always `false` (its dead-field warning is the same baseline warning as stages 2–3, line shifted 235→236) |
| `run()`'s use of `ctx` | backup creation needed the device+context | signature keeps `ctx` (call site unchanged), parameter unused; `run` now samples the **live** depth-stencil |

## 2. Conformance per spec section

| Spec item | Status |
|---|---|
| §7 stage-4 row: single `CaptureManager` path, async GPU-to-GPU at OM unbind, `RESOLVE_OM_ACTIVE` guard carried | Implemented: `taa::snapshot_tex` (marker branch) → `depthsys::capture` issues `CopyResource` on the hook's context inside `snapshot_dsv`, enqueued before the original `OMSetRenderTargets`; the guard and `ResolveOmGuard` are byte-identical to the base (zero diff hunks touch them) |
| §7 stage-4 row: marker divergence deleted | Implemented: there is one capture function; the marker branch no longer owns a separate mechanism (it is the trigger — see deviation (a)) |
| §7 stage-4 row: tracker backup copy deleted | Implemented (§1 above); the tracker's selection heuristic is unchanged (OM-state-change counts) and its `SELECTED` milestone stays as the migration-period diagnostic §5.2 authorizes |
| §7 stage-4 row: slots → budgeted pool | Implemented: `CapturePool` under `CAPTURE_BUDGET_BYTES = 83_886_080`, checked in exact bytes before every allocation; a request that would exceed the ceiling is skipped and logged, never partially satisfied |
| §1.6: ceiling value and accounting | Implemented: ceiling is the spec's exact 83,886,080 B; `slot_bytes = w*h*4`; unit tests assert the ceiling value, the reference pool total (27,648,000 B ≤ ceiling) and per-class sizes (1440p/720p/360p) |
| §1.6: exhaustion behavior | Implemented: no Available slot under budget → skip + `[capture] skipped` / `[capstats]` census; nothing is evicted or unreferenced by budget pressure (the pool only grows) |
| §1.7 K1: issuance point | Preserved exactly: same OM hook (`thunk_omset_rt`), same context (`this`), same enqueue-before-original ordering (thunks.rs:539-591 untouched), same thread behavior; `snapshot_dsv`/`bind_snapshot` entry moments unchanged |
| §2.1 rows (`snapshot_tex` split, `capture_depth`, `ensure_capture`, `CAPTURES`, `CAP_WRITTEN_FRAME`, `note_clear_dsv`) | Implemented as dispositioned (see §1); `capture_rank`/`CAPTURE_GOOD_RANK` stay dead-annotated until stages 5/7 assign them (§2.1 rows place their replacement in the selector stage) |
| §2.2 rows (`on_clear` backup deleted; `run` demotion) | `on_clear` implemented; tracker selection authority + `publish_depth_source` deletion is a §7 stage-7 row, so the tracker remains the resolve-path publisher during stages 4–6 (`[mdbind] … origin=depthsrv` in normal mode) — stage plan, not a deviation |
| §5.2 vocabulary | `[capture]` keeps its fields and gains `cand=<device_id>:<generation>` + `ctx=<ptr>`; `[capstats]` returns as the pool census (slots, bytes/budget, captures, skipped); `[mdbind]`/`[depthstate]`/`[mdcap]`/`[depthcand]` keep their exact formats; `[mdsnap]` stays wired but emits 0 in FC3 (same as stages 3–4 — its census gate never passes in this game) |
| §12 / stage-4 dependency (line 751): safe before experiments iff issuance preserved | Verified: thunks.rs diff empty; no hunk touches `RESOLVE_OM_ACTIVE`; capture still enqueues inside `snapshot_dsv` before the original call |

## 3. Deviations (explicit)

- **(a) Acquisition trigger stays marker-gated — user decision 2026-12-14 (mechanism-only).**
  The spec-literal reading of the §7 stage-4 row ("one capture mechanism for normal and
  diagnostic operation") would fire the unified capture in normal mode too. The user
  decided the conservative scope: the unified `CaptureManager` mechanism lands, but the
  trigger stays in `taa::snapshot_tex`'s marker branch; normal mode remains no-depth
  (`[depthstate] normal mode -> no-depth`) until the stage-5 selector decides publication.
  No capture machinery was added to the normal path; stage 5 wires the trigger to the
  selector.
- **(b) One slot per exact (w,h) stands in for §1.6's per-size-class K counts.** FC3
  captures exactly one size (2560x1440, observed live); the class table's K=3/K=2 slots
  for 720p/360p would allocate nothing in this game. The budget ceiling and exact-byte
  accounting are enforced as specified; class-based pre-allocation is deferred.
- **(c) `slot_tex` pointer stands in for `CaptureSlotId`.** Records carry the slot texture
  pointer; a dedicated slot-id type adds nothing while one slot per size exists.
- **(d) `[capture]` gains `cand=`/`ctx=` fields** — §5.2 conformance (each diagnostic gains
  candidate-context fields where it referenced a pointer), additive to the old format.
- **(e) `[capstats]` returns as pool statistics.** The stage-0 reference's `[capstats]`
  lines came from the readback block deleted at stage 2 (different content). Equivalence
  is read as capture cadence/behavior; the tag now reports pool stats per §5.2's row
  (slot refcounts arrive with stages 5–6).
- **(f) The tracker samples the live depth-stencil.** With the backup copy deleted, the
  tracker's per-frame sample reads the buffer as cleared at present time in FC3. Acceptable:
  marker mode prefers the capture (`origin=capture_full`), normal mode never binds the
  tracker SRV in this build, and the selection heuristic runs on OM-state-change counts,
  not on sampled content.
- **(g) §1.6 slot state machine / consumer refcounts deferred.** Available/BeingWritten/
  Captured/Published/PendingValidation transitions and refcount-based reclamation require
  the stage-5 publication boundary and stage-6 validation; stages 2–5 keep one in-flight
  copy per slot and never overwrite a slot a record can reference (the record's frame
  stamps freshness instead).
- **(h) UAV-variant ordering unification not performed — spec inconsistency, user decision
  2026-12-14.** §1.7's last paragraph says stage 4 "unifies the UAV variant onto the
  `thunk_omset_rt` ordering"; §2.3's disposition row for `thunk_omset_rt_uav` says
  "KEEP — unchanged". The user resolved it: interpret §1.7 as requiring **behavioral
  ordering parity** (capture/registration ordering), not source-code unification; preserve
  issuance behavior absent evidence of a real violation. Verified against the current code
  (thunks.rs:539-599 vs 629-668): both variants enqueue the capture
  (`snapshot_dsv` → `depthsys::capture`) **before** the original call, and both run the
  registration observation (`note_bound_dsv`) before the capture — the load-bearing §1.7
  property holds in the UAV variant. The remaining differences are observation-only (the
  UAV thunk has no `bind_snapshot`/`note_om_event` call; `publish_dsv`/`on_bind` interleave
  before the capture instead of after). No capture/registration ordering discrepancy was
  found, so `thunks.rs` is untouched per the user's instruction. The user's suggested
  §1.7 wording ("must preserve the same relevant capture/registration ordering as
  `thunk_omset_rt`; forwarding and issuance unchanged unless a demonstrated discrepancy
  requires correction") is recorded here for a future spec revision — REDESIGN_SPEC.md was
  not edited (goal boundary).
- **(i) `capture_rank`/`CAPTURE_GOOD_RANK` retained, dead-annotated.** §2.1 assigns their
  replacement to the stage-5 selector and their deletion to stage 7; stage 4 leaves them
  unused rather than deleting early.

## 4. Verification (green on this code)

- `cargo test --target i686-pc-windows-msvc`: **65 passed, 0 failed** (52 lib incl. 3 new
  `depthsys` pool tests — slot-byte accounting, ceiling/reference-pool fit, wrapping
  freshness; plus contracts 4, depth_logic 2, state_logic 7). Baseline was 62.
- Clippy parity (stash-based, per-file warning-text multisets vs the base): reshade_depth
  identical set minus one `doc_markdown` lint (deleted backup docs) and `too_many_lines`
  217→194; taa.rs warnings only at the pre-existing sites (680, 2047) — none in the
  changed ranges; depthsys's 10 warnings all pre-existing, none inside the CaptureManager
  section. Three lints introduced during development (two `doc_markdown`, one
  `cast_lossless`) were fixed before measurement.
- `tools/run_tests.ps1 -Part rust`: SUITE PASSED. `-Part smoke`: SMOKE TEST PASS.
- Stale-artifact rules: single `d3d11.dll` in the game bin (md5 re-verified by hand),
  no `dxgi.dll`, md5-differs verified by the build script.

## 5. In-game A/B runs (`tools/launch_game.ps1` + `tools/fc3_ctl.py`)

Protocol per `evidence/stage0_reference/README.md`; artifacts under
`evidence/stage4_reference/`. Game closed after every run; no `logs/crash.log`, no WER
entries in either run.

**Run A (default config).** In-world dwell ~3 min, present #15900.
- Frame-time windows (300-present metric, like-for-like with stages 2–3): initial stable
  regime **8.3–8.4 ms** (present #900–#5100) — identical to the stage-3 baseline;
  world-load spike 27.9 ms at #5400 (stage 3's was 23.17 at #7500); sustained regime
  ~11.0–12.0 ms thereafter. Full-run median 11.08 / p90 13.10 / max 38.0 (max is the
  2-frame startup window #3). The sustained step matches the game-side progression stage 3
  attributed to scene progression + the Ubisoft overlay (stage-3 full-run median was
  12.49; this run's 11.08 is lower). **PASS — no ~200 ms spike signature.**
- Registry: **20 candidates** stable (`[candump]` tick12600 and tick14400), 36
  `[depthcand] … src=create` registrations, **zero evictions** (`[mdcapall]` = 0).
- Default mode emits no `[capture]`/`[capstats]` (marker-gated trigger — deviation (a)).
- Screenshot `runA_scene.png`.

**Run C (`-Showdepth 2`).** In-world dwell ~60 s, present #12000.
- **The unified path captures a registered depth resource**: `[capture] frame=11993 copy
  src=0x4281bc24 -> slot dst=0xe963724 srv=0x23f91f8c 2560x1440 CAPTURE_SRC=4281bc24
  cand=1:19 ctx=0x92bd1a0` — the source is exactly the tracker `SELECTED depth 4281bc24`
  (binds=11) and registry `cand=1:19` (`[depthcand] … tex=0x4281bc24 src=create`).
  12,270 `[capture]` lines; the provenance rate limit (source change or every 120th
  capture) is preserved.
- **`[capstats]` census**: 600 lines, every one
  `slots=1 bytes=14745600/83886080 budget … skipped=0` — one 1440p slot, **within budget**,
  zero skips; captures counter climbs ~120 per census line.
- **`[mdbind]`**: 100 lines, all `origin=capture_full cap=0x23f91f8c (2560x1440)
  full_fresh=true` — the stage-3 run-C behavior, preserved through the new pool.
- `[mdcap]` 601 lines (marker capture executions from the single path, §5.2 KEEP).
- **Visual validation (AGENTS.md rule)**: `runC_showdepth.png` shows the green field with
  magenta geometry specks — the frozen stage-0/stage-3 reference view. Marker view live.
- Tag counts vs references (run-C process segment): stage 0 had `[capstats]` 44 /
  `[mdbind]` 96 / `[mdsnap]` 2244 (pre-stage-2 vocabulary, different mechanisms); stage 3
  had `[capture]` 44458 / `[mdbind]` 178 / `[capstats]` 0 in a 2.3x-longer segment. This
  run: `[capture]` 12270 / `[mdbind]` 100 / `[capstats]` 600 / `[mdsnap]` 0 — same
  vocabulary and behavior as stage 3, with the §5.2 pool census added.
- Screenshot saved; game closed cleanly (`taskkill /IM farcry3_d3d11.exe /F`).

## 6. Status of the proof items

1. Clean build + deploy, md5 differs, cargo tests green: **PASS** (§4).
2. Live A/B run, marker view live, `[capture]`/`[capstats]` equivalent to reference,
   slot bytes within budget, evidence saved: **PASS** (§5; evidence below).
3. Conformance review with deviations explicit: **this document** (§2–§3).
4. Git checkpoint commit: this commit.

## 7. Evidence

`evidence/stage4_reference/`: `proxy_runA_default.log`, `tags_runA_default.log`,
`runA_scene.png`, `proxy_runC_showdepth.log`, `tags_runC_showdepth.log`,
`runC_showdepth.png`. Reference comparisons: `evidence/stage0_reference/` (protocol +
frozen views), `evidence/stage3_reference/` (stage-3 run A/C behavior baseline).