# STAGE 7 REPORT — retire legacy (`REDESIGN_SPEC.md` Rev 4.3 §7 stage-7 row)

Date: 2026-12-14. Branch: `depth-rewrite`. Working tree (uncommitted at time of writing).

## 1. What was deleted

All deletions are per the §7 stage-7 row, the §1.4 publication-boundary rule, the §2.2
`run` REPLACED row and the §7 switch mechanics ("the switch and the legacy path are
deleted together").

### `taaproxy/src/taa.rs`

- `DEPTH_TEX`, `DEPTH_SRV`, `DEPTH_MODE`, `DEPTH_W`, `DEPTH_H`, `DEPTH_FMT` statics and
  `DEPTH_REFUSE_LOGGED` — the legacy publication state (§2.1 `DEPTH_MODE` REPLACED row).
- `publish_depth_source` (§1.4: deleted after retirement; §7 stage-7 row).
- The tracker hold logic inside `note_depth_texture` (back-buffer preference, QI hold,
  SRV swap, `DEPTH_MODE` reset). The function now only forwards to
  `depthsys::register_from_create` — the registry is the sole observation authority.
- `fresh_capture_srv` — the legacy dual-run pick (its own doc comment: "stays for the
  legacy dual-run path until stage 7 deletes it"; §2.1 REPLACED row).
- `depth_mode()` / the `DEPTH_MODE`-backed `depth_mode_name()`. The HUD readout now
  sources `depthsys::policy()` (`published` / `none`) — §5.2: HUD depth source comes
  from `PublishedDepth`.
- `on_present`: the `reshade_depth::run` call site (§2.1 `on_present` row: "keeps the
  call site only until stage 7 removes tracker authority"); the `depthsel` switch
  branches around `select_and_publish` and `read_published` — the selector now runs
  and publishes unconditionally.
- `bind_resolve_srvs`: the `normal_depth` parameter and the marker branch's
  `DEPTH_SRV` one-time-probe source (the marker view binds the capture pool only);
  `depsrv`/`depsrv_not_bound` fields dropped from the `[mdbind]`/`[ndbind]` lines.
- The marker-mode `use_depth` gate: was `DEPTH_MODE == 2` (tracker publication state);
  now `depthsys::latest_slot().is_some()` — the pool's own contents are the honest gate.
- `snapshot_tex` capture gate: `(marker_depth_mode() || cfg::depth_selector())` →
  `src == "om"` (normal mode always issues the proven K1 capture; the switch is gone).
- `[summary]` line: `depth_mode=` field removed; `depth_src` is always the selector's
  policy (`published` / `published-none`).

### `taaproxy/src/reshade_depth.rs`

- `run` (frame commit + selection loop + SRV creation + publish) and `SelectionPlan`.
- `better_than` / `workload()` (REVIEW.md A7: a degraded input is never a selection
  signal), `best_copy_stats`, the `selected*` publication fields, the per-frame `agg`
  merge buffer, `reset_on_present`, `frame_index`, and the selection-era counters
  (`PRESENTS`, `DRAW_SEEN`, `DRAW_WITH_DSV`, `NOSEL_LOGGED`, `SRV_FAIL_LOGGED`) with
  their diag lines. The `SELECTED depth …` milestone is deleted here — §5.2
  explicitly authorizes it ("a diagnostic of a removed mechanism cannot outlive it").
- KEPT per §2.2 observation rows: `note_texture`, `note_dsv`, `on_bind`, `on_draw`,
  `on_viewport`, `on_clear` (no backup copy), `on_execute_command_list`,
  `rewrite_texture_desc`, `dsv_view_format`, `resource_typeless_format`, and the
  format helpers (`format_to_typeless`, `format_to_default_typed`,
  `format_to_depth_stencil_typed`, `check_aspect_ratio` — the last two are now
  uncalled pure helpers, marked `#[allow(dead_code)]` per the KEEP row).
  Observation statistics (`DepthStencilFrameStats`, `ClearStats`, `DepthDesc` fields)
  are write-only records now; marked `#[allow(dead_code)]` as observation data.

### `taaproxy/src/cfg.rs`

- `B_DEPTHSEL` (bit 12, now free), the `FC3_TAA_DEPTHSEL` env seed, the
  `depthsel=1` defaults line, `depth_selector()`, `set_depth_selector()`, and the
  flag-overlap test's bit list entry.

### `tools/launch_game.ps1`

- `-Depthsel` parameter, its env plumbing and its launch banner; the `-Validate`
  help text no longer references pairing with `-Depthsel`.

### Already gone before stage 7 (verified, not re-deleted)

`DEPTH_VERDICT`, `CAPTURE_GOOD_RANK`, `CAP_WRITTEN_FRAME`, `CAPTURED` and the
never-set `DEPTH_MODE == 1` branch were deleted by stages 2–5; stage 7 found only
historical comments naming them, which were updated.

## 2. Behavioral changes (intended)

1. Depth selection and publication have one authority: `depthsys` (`DepthSelector` →
   `PublishedDepthSlot` → `read_published`). No config switch; no legacy fallback.
2. Normal-mode resolve binds `PublishedDepth.srv`, or runs the nodepth permutation
   when nothing is eligible+fresh (§1.5 rule 4) — unchanged semantics, now unconditional.
3. The capture trigger (K1 OM-unbind copy) is always armed in normal mode, feeding
   the selector; marker mode keeps its capture-pool view.
4. With no `FC3_TAA_DEPTHSEL`, a stale launcher env var is inert (the env seed is gone).

## 3. Verification

- **Tests**: `tools/run_tests.ps1 -Part rust` — SUITE PASSED (cargo test
  `--release --target i686-pc-windows-msvc`: 67 + 4 + 2 + 7 = 80 passed, 0 failed;
  tools type-check passed). Same counts as the stage-6 baseline.
- **Build**: `tools/build.ps1 -DeployGame` — BUILD OK, md5-differs chain verified at
  every deploy, single `d3d11.dll`, no stale `dxgi.dll` in the game dir or
  `smoketest_bin/`. First stage-7 deploy `md5=D531EC31680DC127C8D17C18DD2D2685`
  (previous `9EA36C17C4A8192C4CCD0A25C225320E`); after the A/B baseline cycle below
  the final deploy is `md5=DC77ED5C14BBFDD8A1E29EBE68F43A5B`.
- **Live run** (stage-7 build, `launch_game.ps1 -Showdepth 1` then `-Showdepth 4`):
  - Reached in-game; both state routes agree (`fc3_ctl.py status`: `(agree)`).
  - Retained diagnostics emit: `[dgate]` (validation line + per-publish lines
    `publish cand=1:3 … validation=trusted confidence=provenance`), `[depthstate]`,
    `[depthcand]` (36 lines), `[mdbind]`/`[mdpres]` (40 lines,
    `origin=capture_full … full_fresh=true`), `[summary] depth_src=published-none`
    at the first resolve (publish lands at frame 1), `resolve #N … depth=true`.
  - Deleted vocabulary absent from the log: no `SELECTED depth`, no `reshade-tracker`,
    no `depthsel=`, no `depth_mode=`. The `reshade-depth: track depth-stencil …`
    observation line remains (§2.2 KEEP).
  - Evidence: `evidence/stage7/showdepth_linearised.png` — SHOWDEPTH=4 (linearised
    depth): scene structure clearly visible (tree silhouettes, depth gradient through
    the veranda openings). `evidence/stage7/showdepth_marker.png` /
    `showdepth_walk1.png` — SHOWDEPTH=1 (grayscale depth) indoors: a low-contrast,
    near-white field in which faint geometry (ceiling fan, columns) is discernible —
    not a flat white frame. `evidence/stage7/proxy_excerpt.log` — retained
    diagnostic lines from the run.
- **Game closed after every measurement run** (`taskkill /IM farcry3_d3d11.exe /F`).

## 4. Live-tier A/B (attribution of pre-existing failures)

`tools/run_tests.ps1 -Part live -Areas cfg,depthgate,showdepth` fails on the
stage-7 build (`cfg`, `depthgate`, `showdepth` modes 2/5). The same three areas were
run against a stashed stage-6 baseline build (`md5=8EEB7D4C…`): **identical failures**
(`cfg` FAIL, `depthgate` FAIL, `showdepth` modes 2/5 FAIL; mode 1 differs only by
scene state between runs). The live tier is therefore pre-existing red, not a stage-7
regression. Root causes observed:

- `depthgate` polls stage-2-era vocabulary (`depth capture ready`,
  `skip capture … good=Some(false)`) that stages 2–5 deleted — the test is stale.
- `cfg` fails with `OpenFileMappingW err=2` around the game's launch window: the run
  log shows the proxy loading **twice** (~68 s apart) — `UbisoftGameLauncher.exe`
  restarts the game process — and the settings-section visibility window does not
  line up with the test's cfg area. Manual launches show the section readable
  (`cfg_set.py show` OK) outside that window.
- `showdepth` modes 2 (reprojection mask) and 5 (rejection reason map) fail on both
  builds; modes 0/1/3/4 pass.

The rust tier (the part this stage's diff touches) is green. No stage report since
stage 2 claimed the live tier green; this report does not claim it either.

## 5. Self-review vs REDESIGN_SPEC Rev 4.3

- **§7 stage-7 row**: every listed symbol deleted (four were already gone in stages
  2–5 — verified); `publish_depth_source` gone; tracker selection authority +
  `SELECTED` milestone gone (deletion explicitly authorized by §5.2); old statics
  gone; the switch deleted together with the legacy path (§7 switch mechanics).
  Acceptance "full test suite green" — rust tier green (80/80); live tier red on
  both baseline and stage-7 builds (§4). "git diff scoped to depth system" —
  `taaproxy/src/{cfg,depthsys,reshade_depth,taa}.rs` + `tools/launch_game.ps1` only.
  "All retained diagnostics still emitted" — verified live (§3).
- **§1.4**: publication boundary is `PublishedDepthSlot` alone; device-identity
  invariant untouched; no path writes the deleted statics.
- **§2.2**: every KEEP-AS-OBSERVATION entry point kept; `run` REPLACED (stat
  accumulation option not exercised — the observation counters remain in the
  per-context stats); `better_than`/binds workload proxy DELETEd; backups already
  gone since stage 4. One deviation, documented: the tracker's `dsv_to_resource` map
  stays inside `reshade_depth` because the kept observation entry points
  (`on_bind`, `on_clear`) key their statistics on it; the §4.2 replacement (bounded,
  owned-reference view map) exists and is what the new system uses
  (`depthsys::note_dsv_view`, fed by `thunk_create_dsv`). The tracker map is
  observation-only data and feeds nothing in the selection path.
- **§5.2**: `[reshade-tracker]`/`SELECTED` deletion executed; `[depthstate]`,
  `[dgate]`, `[depthcand]`, `[mdbind]`, `[mdpres]`, `[snap]`, `[capture]`
  vocabulary preserved; HUD depth source now reads `PublishedDepth` policy.
- **Boundaries honored**: `REDESIGN_SPEC.md` untouched; saves and `data_win32/`
  untouched; no NEW GAME (the run continued the existing save); `crashlog.rs`
  untouched; HUD keeps working (its depth readout re-sourced, not removed).

## 6. Open items (not stage-7 scope)

- `tests/live_depth.py` needs a refresh: `depthgate` asserts stage-2-era vocabulary;
  `cfg` needs to tolerate the Ubisoft launcher's process restart; showdepth modes 2/5
  baselines predate the rewrite.
- The Ubisoft `UbisoftGameLauncher.exe` process restart (~68 s after launch) is worth
  pinning down for any test that reads shared sections shortly after launch.

## 7. Addendum (2026-12-14, post-stage-7): mid-run depth death + `[ddiag]` census

A long in-game run on the stage-7 build died mid-flight: the user was paragliding
normally when additional terrain streamed into view (explicitly not a level transition
or loading event) and depth capture stopped. The retained log (`logs/proxy.log`, run
ended ~21:53 local) shows the full chain:

- ts 1797295916625–916633: the engine released the old depth set and created 5 new
  depth textures through the hooked creation path (`cand=1:8713`–`8717`, 3× 2560x1440
  + 2× 512x512, fmt=44, bind=0x48, `src=create`).
- After that, no registry-known DSV is ever bound again: last `[capture]` frame 21236
  (`src=0x4318fea4`, the old `cand=1:20` texture, `engine_released` in `[rawdepth]`),
  last `[omic]` census frame 17572, `[mdctx]` reads `draws seen=2 with_dsv=0` for the
  rest of the run while the hooked context's OM calls keep climbing (~1.3k/tick,
  census `site=omset_rt calls=` still growing after death).
- ts 1797295918677: `[dgate] publish none: 1 entry … nothing eligible+fresh` (the
  single capture record aged past `CAP_FRESH_FRAMES=240`) → `[depthstate] normal mode
  -> no-depth`. The trailing `resolve … depth=true` lines are the SHOWDEPTH marker
  view, not normal-mode depth.

**Why the log cannot explain it:** the two signals that would distinguish the
hypotheses were both unavailable. (a) *Discovery/mapping hole* — OM calls carrying
non-null DSV pointers the registry does not know: the per-bind DSV census
(`omset_rt#k … dsv=`) is `cfg::diag`-gated and was off in that run. (b) *Scene
rendering without a hooked depth bind* — null DSVs: the null-bind census is also
`cfg::diag`-gated. The discovery-failure logs (`GetResource null`, not-a-texture,
failed-eligibility) are once/bounded (cap 8) and were spent before the death.

**Added: `[ddiag]` unknown-DSV census** (`taaproxy/src/depthsys.rs`,
`note_unknown_dsv`/`note_null_dsv`, called from `thunk_omset_rt`/`thunk_omset_rt_uav`
*after* `note_bound_dsv` so a successful discovery is never counted): the first 8
distinct unknown DSV addresses are logged with site and frame, one line marks the
16-address distinct cap, and a 30 s aggregate report (unknown/null/distinct/last
address) runs while binds flow. Unconditional but bounded, observation-only: no
selection input, no capture side effects, no GPU work. Two unit tests cover the pure
bounded-insert step; Rust suite SUITE PASSED (82 tests); `build.ps1 -DeployGame`
md5 chain OK (`EF1C7F7CA72D4EF476A151994917B18F` deployed).

**Next:** live paragliding repro with the census build. If the census does not
explain the death, rebuild the stage-6 baseline (stash the working tree) for an A/B
repro.

### Follow-up runs (22:10–22:33 local, census build)

Three runs after the census deploy, each ending differently:

1. **Healthy baseline (22:10–22:20, ended in crash):** capture alive every frame
   (`cand=1:15872`, single stable source, exactly 1 "source change" in ~4.5 min);
   census steady-state ~1,800 unknown + ~170,000 null binds/30 s; one persistent
   unknown DSV `0x23d61980` (~60 binds/s, never registered — candidate resolve/post
   DSV). Crash facts in the CURRENT-ISSUES entry above.
2. **Settings crash (22:27):** faulting module `NvMemMapStorage.dll` (NVIDIA driver,
   not the proxy, not the game exe) — matches neither documented crash mode. Pre-crash
   window showed three-candidate capture thrash (`1:8`/`1:11`/`1:13`, "source change"
   per frame) plus a HUD `cfg: jpat` change.
3. **"Depth stuck" run (22:28–22:32, user-closed):** **the `no-depth` transition was a
   marker-toggle artifact, not a depth death.** `log_depth_state(use_depth &&
   !marker_depth_mode())` (taa.rs:3194) logs the no-depth edge whenever SHOWDEPTH goes
   up regardless of publication state — confirmed on all three runs (healthy run:
   `showdepth=1` → no-depth edge 12 ms later; `showdepth=0` → capture-bound 7 ms later
   with fresh depth). The run had **no** `publish none` line, and publish/`ndbind`
   stayed healthy (`stamp_age=Some(0)`, cand `1:13`) until the toggle.
   The real anomaly: **two-source capture thrash for the whole in-world session** —
   the engine bound two 2560x1440 depth textures alternately every frame (`cand=1:13`
   `0x4afb3c64` + `cand=1:10` `0x4afacda4`), each flip producing a "(source change)"
   capture into the single pool slot; `1:10` was `engine_released` 35 s before the
   thrash was observed. The marker view binds that one slot, so its content alternates
   between two buffers (one released → plausibly static) — the visible "stuck" depth.
   Run 1's death had the opposite signature: stable single source, then release+regen
   of 5 new textures, then binds stop, then the record ages past `CAP_FRESH_FRAMES`.
   **Two distinct failure states, not one bug.** Open: what the second DSV is and why
   the engine binds a released texture every frame; and whether run 2's normal-mode
   depth was alive at the end (unknowable from that log — marker mode bypasses
   `read_published`, so `ndbind` stops by design).

### Thrash diagnostics + marker artifact fix (22:40 local, uncommitted)

Two changes on top of the census build (deployed md5 `4389E1D0311C26CD002C345F6A3DEB35`,
Rust suite SUITE PASSED, 83 tests):

1. **Marker artifact fixed** (`taa.rs`): `log_depth_state` is now called only in normal
   mode (`if !marker_depth_mode()`), so a SHOWDEPTH toggle can no longer print a
   spurious `no-depth` edge; the state log describes normal-mode publication only.
2. **Bind-sequence ring + thrash detector** (`depthsys.rs`): a bounded ring of the last
   24 non-null DSV binds (pointer, frame, site — pushed from both OM thunks) is dumped
   (max 3 dumps/run) when the capture source changes 6 consecutive times with each
   change within 30 frames of the previous — the run-2/run-crash thrash signature. Each
   dump resolves the ring's DSVs to texture + candidate, so the bind order and the
   identity of the thrashing attachments land in one log line. Observation only.

### Run 3 (22:37–22:40 local, thrash-build): flapping death, census answers, game-code crash

First run on the thrash build. Three findings:

1. **The thrash detector misfired during loading** — dumps #1–#3 all fired at frames
   0–9 (menu buffers `cand=1:3`/`1:4`, two DSVs `0x42adc400`/`0x42adc200` alternating),
   exhausting the 3-dump budget before the world existed; the in-world thrash
   (frames 1065–1066, `1:12`↔`1:8`) went undumped. Fixed: `THRASH_ARM_FRAME=240` —
   source changes only feed the streak detector from frame 240 on.
2. **The census answered the run-1 question for this death — and killed the
   discovery-hole hypothesis:** during the 65 s dead window (publish-none at
   8689920 → recovery at 8754862 → publish-none again at 8757949; exactly **one**
   capture in the whole window) the 30 s reports read **`unknown=0`** throughout —
   every non-null DSV bind was registry-known — while OM calls ran at full rate
   (~7.1k/s, census still climbing) and null binds *rose* (2.2k→5.3k/s). So the death
   is **not** unknown pointers and not missing OM calls: the engine binds *known*
   DSVs repeatedly without producing bind-change captures (bind changes are the only
   capture trigger). Which DSVs, and why no unbinds, is exactly what the ring now
   dumps.
3. **Crash at 22:39:41 faulted in `FC3_d3d11.dll` (the game binary), offset
   `0x201560`, `c0000005`** — the same module class as the documented device-removed
   crash mode (dump 10380), ~24 s after the second publish-none. No `hr=0x887` lines
   (crashlog not armed), so device removal is unconfirmed; the proxy log ends
   mid-stream at the crash instant.

Added with the fix: **death dump** — the bind ring at the `publish none` transition
(transition-gated via `log_selection_transition`'s new bool return, skipped for the
empty startup case, budget 2/run). Ring entries render `cand=-` for view-map-known
but registry-non-candidate DSVs — the "known binds that never capture" signal.
Deployed md5 `2D5B786B9126DE79E2B53CFD136892C1`, Rust suite SUITE PASSED (83 tests).
