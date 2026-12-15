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

### Run 4 (22:45–22:52 local, death-dump build): registration gap diagnosed, freeze observed

The death-dump ring fired in-world and answered the census question run 3 left open.
Death at ts 1797299147755: `publish none` (`1 entry, 0 unknown-provenance, …`) followed
by `normal mode -> no-depth`. The ring is dominated by four DSVs the view map does not
know — `0x66a87480` (majority), `0x66a877c0`, `0x4288a800`, plus `0x66ac6c00` caught by
the per-bind census (`unknown=69` in the death window, `unknown=30510` in the first
freeze window) — each with `tex=0x0 cand=-`. Three binds carry `cand=1:17` with the
texture resolved (`0x7c09aca4`), and produced **zero** captures.

Diagnosis (logs `proxy.log.2` run-4 generation + HEAD `412b7dc` code):

1. **The registration gap.** `DSV_VIEWS` (`depthsys.rs`, cap 64, FIFO eviction in
   `insert_view`) is the only DSV→texture resolver the capture path has:
   `thunks.rs::dsv_texture` → `depthsys.rs::dsv_view_texture`, no `GetResource`
   fallback. Eviction is silent, and the `note_bound_dsv` dedup arm (texture already a
   candidate) releases the ref and returns **without re-recording the view**. Once a
   DSV view is evicted — or created through a path the create hook does not see — every
   later bind stays census-`unknown`, ring-`tex=0x0`, and uncapturable: `snapshot_dsv`/
   `bind_snapshot` resolve null and `snapshot_tex` returns at its null check. Captures
   stop (last at ts …145674, frame 1778), freshness expires, death.
   Log proof: **zero** `src=bind` lines and **zero** discovery-failure lines across runs
   3–4 (dedup is the only silent path left); `0x4288a800` has a first-patch
   `hook release dsv` install line (created through the hook at ts …114319, view lost
   by ts …144303). The census wording "discovery did not register it" is therefore a
   misattribution in the eviction case — it registered, then lost the entry.
2. **cand=1:17 is not a stall.** 512x512; the single capture mechanism is
   backbuffer-shape gated (`taa.rs::snapshot_tex`, `src == "om"` + `d.width == BACK_W`),
   and publication requires `shaped_like_back`. Zero `[capture]` lines mention 1:17 in
   any log. Its three ring binds are correct no-capture binds; the death was caused by
   the backbuffer-sized candidates losing fresh captures via (1).
3. **The freeze is unexplained — correlation only.** Depth died 22:45:47; by 22:47:02
   the game-published camera (`pos`/yaw/pitch identical across 6322 cam lines) and the
   decode/reject counters were frozen while the render loop spun Present (~10k/s) and
   GPU idled (8%). Proxy audit: all registry/pool locks are render-thread-only, no lock
   held across a awaited GPU call, validation off (no waits in the frame path),
   `thunk_present` passes the original `HRESULT` through; owned references pin ≤64
   textures (VRAM not exhausted). No blocking path for the game thread exists in the
   proxy. Hypotheses, in weight order: game-internal hang (FC3's known old hang class);
   engine fallback after tearing down its own depth pool (all 20 candidates
   `engine_released=true` in the window); proxy-induced Present retry — unsupported but
   not excludable from logs because Present hr was never logged.

Added with this diagnosis (diagnostics only, **uncommitted**, deployed md5
`273E49FCAB7B2DB52E93E023C7DA21D4`, Rust tier SUITE PASSED): `[dsvviews] evict`
log + `VIEW_EVICT_TOTAL/INTERVAL` in `insert_view`; `dedup view-miss` counter + capped
log in the `note_bound_dsv` dedup arm (the repair-needed signal); capped zero-desc log;
`[present] non-zero hr` capped log in `thunk_present`; the 30 s census report now
carries `evicts`/`dedup_view_miss`. One run with those separates eviction from
off-hook creation; the re-record-on-dedup repair is justified only after that
confirmation. No selector, hysteresis, freshness, or issuance-timing change was made.

### Run 5 (23:0x–23:14 local, diagnostics build): mechanism confirmed; game-code crash

The diagnostics run confirmed the chain end to end. `[dsvviews] evict` lines fired
during streaming churn (`store=65/64`, 51 evicts in one 30 s window) — including
`addr=0x20685900 … released=false`, a view the engine was **still using** when the cap
evicted it. Every later bind of that DSV hit the dedup arm (`dedup view-miss`, texture
registered as `cand=1:1`) and the 30 s report closed the loop: `unknown=9623` and
`dedup_view_miss=9623` — **every** unknown bind was a registered texture behind a
blind view. Captures ran to ts …851975 (frame 4844, cand 1:19), then binds moved onto
view-blind DSVs, the view-map-only resolver went silent, freshness aged 288 > 240
frames, `publish none` → `no-depth`. Crash 1.0 s later: `FC3_d3d11.dll c0000005` at
`0x18a14ae`.

### Runs 6–7 (23:1x–23:24 local, repair build `F95A891D…`): repair validated; crash reproduced with live depth

Run 6 crashed at the **same offset** `0x18a14ae` but with depth alive and capturable
(`capture-bound` since startup recovery, `unknown=0`, no death) — so that fault site is
not reached via depth death. Run 7 (different area, "less intense") produced the first
live churn: 15 evicts (all `released=true`, harmless), **1 dedup miss, 1 repair**
(`[dsvviews] repair re-recorded …`), depth held, captures flowing — the repair path is
proven live. Run 7 then crashed in a third module: `MSVCR100.dll c0000005` at `0x0`,
at a third position, with depth healthy and the pre-crash frame showing black-silhouette
terrain (evidence: `evidence/depth_hunt/run7_black_terrain_precrash.png`).

Crash inventory (four events, three modules, varying depth state): `d3d11.dll` (proxy,
stripped) `0x48ba0` 22:20:57; `FC3_d3d11.dll` `0x201560` 22:39:41 (post-death);
`FC3_d3d11.dll` `0x18a14ae` 23:14:16 (post-death, run 5) and 23:20:13 (depth alive,
run 6); `MSVCR100.dll` `0x0` 23:23:45 (depth alive, run 7). The same offset from two
different depth states shows that loss of depth publication is not required for the
crash. These runs all used the proxy, so they do not establish whether it contributed. The registration gap and its repair are settled; what
remains open for the depth feature is a run that survives long enough to churn in-use
views (run 7's churn was benign) without the game dying first.

### Run 8 (23:3x local, `-Dump 1 -Crashlog 1`, writer-fix build `87CB4E40…`) and full-dump forensics

Run 8 crashed again at the dominant game offset. Depth state at crash is now settled
from the proxy log (generation `proxy.log`, ts …219033): continuous `origin=published`,
`stamp_age=Some(0)`, `val=trusted`, frame counter advancing to frame 18961 one second
before the crash; zero `publish none`/`no-depth` lines; census `unknown=0`,
`repairs_total=2`. The crashdump writer in that build was still the v1 (0-byte garbled
file — WER's own dump is what survived); the fixed writer (wide-name NUL, BOOL-style hr
check, `WRITE_THROUGH`, `GetLastError` warn) was deployed after the run, md5
`266acf51089f48cbe598b19c27764cd3`, Rust suite green.

WER dumps analyzed with the x86 cdb (`logs/run8_cdb*.txt`, `logs/crash_matrix.txt`).
Nine dumps on disk; seven from the 22:20–23:37 session:

| dump | time | fault site | note |
| --- | --- | --- | --- |
| .21900 | 22:20 | proxy-era `d3d11+0x48ba0` | older proxy build; superseded |
| .21460 | 22:27 | `nvwgf2um`/`NvMemMapStorage` internal | NVIDIA driver crash, not previously inventoried |
| .4524 | 22:39 | `FC3_d3d11+0x201560` (`mov ecx,[eax]`, eax=0) | run 3, different game site |
| .14964 | 23:14 | `FC3_d3d11` RVA `0x18a14ae` | run 5, post-death |
| .20464 | 23:20 | `FC3_d3d11` RVA `0x18a14ae` | run 6, depth alive |
| .21240 | 23:23 | `msvcr100!unlock+0x116` (bad write, game frames on stack) | run 7 |
| .11872 | 23:37 | `FC3_d3d11` RVA `0x18a14ae` | run 8, depth alive |

Two older dumps (05:12/05:15, `.31144`/`.28708`) fault inside the **system** d3d11 at
~`0x1b1795` via proxy `d3d11+0x44934` — an earlier era of the proxy; not part of this
signature.

Run-8 fault detail (`.ecxr`; the WER `!analyze` bucket is wrong — trust the exception
record): `c0000005` read from 0 at `FC3_d3d11!RunGame+0xe968e` (module RVA `0x18a14ae`),
instruction `mov ecx,[edi]` with `edi=0`. All frames in `FC3_d3d11.dll`; no proxy frames.
Disassembly and Ghidra resolve the fault to an index-buffer readback. The helper
at RVA `0x18a1410` loads the primary `ID3D11Buffer*` from `[esi+0x08]` and
calls `GetDesc` (x86 vtable offset `0x28`). For a source whose usage differs
from `D3D11_USAGE_IMMUTABLE`, it gets a device context from the renderer's
D3D11 wrapper (global RVA `0x2829f68`, wrapper slot `+0x08`) and calls
`ID3D11DeviceContext::CopyResource(staging, source)` (context slot `0xBC`).
`CopyResource` returns void. At RVA `0x18a14ab` both branches load the staging
pointer from `[esi+0x20]`, and the next instruction faults trying to load its
vtable for `GetDesc`. The helper would then get a context through wrapper slot
`+0x0C` and call `Map(staging, 0, D3D11_MAP_READ, 0, &mapped)` (context slot
`0x38`). The companion helper at RVA `0x18a1380` pairs this with `Unmap`
(context slot `0x3C`). The offsets were checked against the Windows SDK
`d3d11.h`. [GetDesc](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11buffer-getdesc) · [CopyResource](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-copyresource) · [Map](https://learn.microsoft.com/en-us/windows/desktop/api/d3d11/nf-d3d11-id3d11devicecontext-map)

### Ghidra follow-up

In x86 cdb, `.ecxr; dd esp+18 L6; dd ebp+8 L4` exposes the six DWORDs of the
source `D3D11_BUFFER_DESC` and the caller arguments. The last argument is 1
(readback mode) and `edi=0` in all three dumps.

| WER dump suffix | ByteWidth | Usage | BindFlags | CPUAccessFlags / MiscFlags / StructureByteStride |
| --- | --- | --- | --- | --- |
| .14964 | `0x1c60e` | `1` | `2` | `0 / 0 / 0` |
| .20464 | `0x734a` | `1` | `2` | `0 / 0 / 0` |
| .11872 | `0xd94a` | `1` | `2` | `0 / 0 / 0` |

Usage 1 is `D3D11_USAGE_IMMUTABLE` and bind flag 2 is
`D3D11_BIND_INDEX_BUFFER`. In all three crashes the branch at RVA `0x18a1489`
skipped `CopyResource`. The first caller (return RVA `0x15966e0`) dispatches
through wrapper vtable slot `+0x10` and passes readback mode 1.

The wrapper factory at RVA `0x1895b0` installs the vtable at RVA `0x1f668a4`
and initializes `+0x20` to zero. The setup helper at RVA `0x18a1260`
uses the D3D11 wrapper's `+0x04` device getter and `ID3D11Device::CreateBuffer`
(device slot `0x0C`) to fill `+0x08` with the primary index buffer. Only setup
flag `0x8` enables the second `CreateBuffer` for `+0x20`. That call uses
`D3D11_USAGE_STAGING`, zero bind flags, and `D3D11_CPU_ACCESS_READ`. Its failure
path clears `+0x20` and returns without propagating the HRESULT. The access
violation proves the field was null at readback. The available dumps do not
show whether staging creation was skipped, failed, or the field changed later.

References and decompilation came from the existing analyzed Ghidra project
(`fc3.gpr`, image base `0x10000000`), opened read-only. The builder's flag and
HRESULT for the faulting wrappers were not captured. The reported association
with the glider-exit prompt remains unverified and the three differing buffer
sizes do not identify the owning asset. The fault occurred with both live and
dead depth publication and the captured stacks contain game frames at the
fault site.

### Proxy-free control and attribution

The three WER dumps with the index-buffer access violation all list the
game-directory `d3d11.dll` proxy. Their stacks establish the fault site. They
leave open whether mod activity contributed before the fault. The proxy
installs device hooks for textures and views, but does not detour
`ID3D11Device::CreateBuffer`. Its release hooks are installed for textures and
depth-stencil views. The failing readback faults before the game's call to
the hooked `Map` method. No direct path from those hooks to the missing
index-buffer staging field was found.

A control launched via `tools/launch_game.ps1` from the existing installation
with the proxy DLL temporarily moved aside and no local DXGI DLL. Process
modules and x86 cdb both showed only `C:\WINDOWS\SYSTEM32\d3d11.dll`.
`fc3_ctl.py status` reported an in-game state and the window showed an aerial
scene. Windows then marked the window Not Responding. The user reported the
freeze, and the game was deliberately closed. No glider-exit input was sent,
and no new FC3 WER dump appeared. The original proxy was restored and
verified against its pre-test MD5 `266acf51089f48cbe598b19c27764cd3`.

The control's main thread was in `WaitForSingleObject` from
`FC3_d3d11+0x6ce49c`. Run 8's main thread was also waiting at that location
while a different thread faulted, so the main-thread wait alone does not
identify the hang. The control had a thread in `RTSSHooks`, which was also
loaded in run 8. The capture does not establish that RTSS caused the hang.
Evidence: `logs/fc3-proxy-free-hang-cdb.txt` and
`evidence/depth_hunt/proxy_free_hang_scene.png`.

The game can freeze without this proxy in the otherwise unchanged
environment. This test did not reproduce the access violation at
`0x18a14ae`. Crash attribution and the relationship between this hang and
the run-4 freeze remain open.

### RTSS-off proxy-free rerun

The December 15 rerun reproduced the same access violation about 52 seconds
after the game process started. Windows Application Error event 1000,
record `10396`, identifies PID `11972` (`0x2ec4`), exception `0xc0000005`,
and `FC3_d3d11.dll` fault RVA `0x18a14ae`. The PID matches the game observed
while the proxy DLL was moved aside and no local DXGI DLL was present.
RTSS was closed and its process was absent in checks before, during, and
after the run. The game exited before the 55-second module and world-state
checks, and no new WER dump or loaded-module list was available. The launcher
restored the original proxy and verified MD5 `266acf51089f48cbe598b19c27764cd3`.
Evidence: `logs/fc3-proxy-free-rtss-off-event1000.xml`.

This establishes that the TAA proxy is not required to reproduce the
index-buffer crash signature. The prior RTSS-on control hung, whereas this
run ended in the access violation before the in-world observation window.
This comparison leaves RTSS's role in the earlier hang and the user's
glider-prompt correlation unresolved.

### Live trace matched the failed allocation to the fault

A proxy-free x86 cdb run on December 15 traced FC3's primary and staging
`CreateBuffer` calls and the pre-fault readback. The matching record is in
`logs/fc3-index-buffer-20261215-000419.log`.

| Observation | Wrapper | ByteWidth | Flags or usage | Result |
| --- | --- | --- | --- | --- |
| Primary `CreateBuffer` returned | `0x109074d0` | `0x4e0c` (19,980 bytes) | Setup flags `0x18` | `S_OK`, pointer `0x6cd6d524` |
| Staging `CreateBuffer` returned | `0x109074d0` | `0x4e0c` | Setup flags `0x18` | `E_OUTOFMEMORY` (`0x8007000e`), pointer zero |
| Readback reached RVA `0x18a14ab` | `0x109074d0` | `0x4e0c` | Immutable, index bind | Same primary pointer and null staging pointer |
| Second-chance access violation | `0x109074d0` | | | Read from address zero at RVA `0x18a14ae` |

The trace logged 6,335 staging creation results for immutable index buffers.
Five returned `E_OUTOFMEMORY`, including the wrapper that later faulted.
Flag `0x8` was set for that wrapper. The game's setup tried allocation and
returned with a null staging field after the failure. Its readback then
dereferenced the field without checking it. The game loaded only system
D3D11 for this run. RTSS had restarted and was loaded in this trace, while
the preceding RTSS-off run independently reproduced the same fault site.
An `E` key was sent once after the save loaded. The trace does not establish
a glider-specific trigger.

The installed 32-bit executable has PE Characteristics `0x0102` and lacks
`IMAGE_FILE_LARGE_ADDRESS_AWARE`. Windows therefore gives it a 2 GiB user
virtual address space. The HRESULT alone does not identify which resource
limit caused the allocation failure. The first attempt to acquire an
address-space summary separately missed the process exit.
[Windows address-space limits](https://learn.microsoft.com/en-us/windows/win32/memory/memory-limits-for-Windows-releases) · [CreateBuffer return values](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11device-createbuffer)

### Address-space follow-up and Large Address Aware control

A second stock, proxy-free trace reproduced the same access violation at
RVA `0x18a14ae` after 153 seconds. The last process sample, 10 seconds
before exit, recorded 1,981 MiB of virtual address space, 702 MiB of private
memory and 695 MiB resident. The address-space extension at the null
readback could not produce a map because the debugger lacked the required
`ntdll` symbols. These samples put the stock process near its 2 GiB limit
but do not measure free region sizes at the failure. The debugger log is
`logs/fc3-index-memory-20261215-000931.log`.

PCGamingWiki lists Large Address Aware as a workaround for Far Cry 3
crashes. The proxy-free test changed only that PE bit on a temporary copy
of the launcher executable (`0x0102` → `0x0122`). The process was verified
to be running from the copy with system D3D11 and RTSS loaded. The same
existing save was loaded, with no scripted movement or glider exit in
this control. The window remained responsive through 241 in-world seconds,
then the harness closed it deliberately. Sampled peak virtual size was
1,522 MiB. One sample showed 715.3 MiB private and 697.2 MiB resident.
`VirtualQueryEx` across the 4 GiB range found roughly 2,579 MiB free and
a largest free range of about 2,015 MiB. [Far Cry 3 on PCGamingWiki](https://www.pcgamingwiki.com/wiki/Far_Cry_3)

The control passed this observation window with headroom. It did not
exercise the TAA proxy or a matched glider action and does not establish a
permanent fix. The test copy was removed, the stock executable's SHA-256
was unchanged, and the original proxy was restored and verified by MD5.
The test log is `logs/fc3-laa-control.log`.

### Standalone LAA probe

`tools/probes/laa_probe.rs` tests whether setting the LAA flag after process
startup changes the address-space limit. The corrected probe uses PE flag
`0x0020`, skips the header write in `nopatch` mode, and reserves virtual
addresses without committing them. Its build commands produce an x86
non-LAA executable and an on-disk LAA control.

| Probe configuration | Live PE Characteristics | 16 MiB reservation at `0x90000000` |
| --- | --- | --- |
| Non-LAA with `nopatch` | `0x0102` | Failed |
| Non-LAA with the in-memory write | `0x0122` | Failed |
| On-disk LAA with `nopatch` | `0x0122` | Succeeded |

The probe confirms that marking the mapped header LAA does not expand the
address space after launch. The on-disk LAA control can reserve addresses
above 2 GiB. A single 2 GiB reservation can still fail in that control if
there is no contiguous free region large enough.

### Runs 9–10 (2026-12-15, post-LAA EXE fix): depth alive end-to-end; the white screen was a stale/uniform capture source, not dead depth

Context: the user fixed the crash family with an LAA (large-address-aware) EXE patch —
consistent with the dump forensics above (a failed allocation returning NULL into a
virtual call). Two runs followed.

Run 9 (`-Showdepth 1 -Crashlog 1`, validation off): zero `[dgate]` recovery, captures
trickling (~1 per 130–240 frames) from rotating sources (`cand=1:3` → `1:8` → `1:7`,
all `engine_released=true`, `first=0 last=0`), `full_fresh=false` throughout, and the
SHOWDEPTH frame captured to the game window was **pure white**
(`evidence/depth_hunt/run9_showdepth_current.png`). Census clean (`unknown=0`,
`evicts=0`, `dedup_view_miss=0`) — the registration repair held; this was not the
run-4 gap.

Run 10 (`-Showdepth 1 -Validate 1`): captures run **every frame** from a single source
(`cand=1:18`, `0x7d0abca4`), `origin=capture_full`, `full_fresh=true`, resolve
`depth=true`, and the marker shows real content (palm silhouettes + terrain;
`evidence/depth_hunt/run10_validate_showdepth.png`). The live contract-S verdict on the
captured content is **written depth field, not clear value**: `[vslot]` fingerprints
`distinct:16384` (histogram cap) / `dominant:~19.8k` of ~57.6k samples ≈ 66% off-mode,
far past `DEPTH_MIN_DISTINCT=32` / `OFF_MODE_FLOOR=0.02`; contract C
`mismatches=0/57600`. Publications supersede per frame (`[vslot] baseline reset …
previous publication superseded`).

Findings:
- The stage-6 "captured depth content is a uniform field" caveat is **stale for this
  build**: live validation on the current candidate says the content is written depth.
  The white frame in run 9 was the marker binding a capture whose source DSV held no
  written depth at that moment (rotating, engine-released, never-bound sources) —
  source rotation, not the registration gap.
- All 20 candidates report `first=0 last=0` (no bind ever recorded through the hook's
  view path) yet captures and validated publications flow — the capture path does not
  depend on bind bookkeeping, only registry membership. Open question for a later
  session: which engine path actually designates the geometry-writing DSV, and why it
  rotates in some runs (run 9) and stays stable in others (run 10).
- Churn test (the original goal of these runs): no evicts, no dedup misses, stable
  publication through the session so far.
