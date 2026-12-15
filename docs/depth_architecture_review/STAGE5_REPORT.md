# Stage 5 report — deterministic selection + publication boundary (REDESIGN_SPEC Rev. 4.3, §7)

Date: 2026-12-14. Checkpoint base: `286f6c8` (stage 4). Build: `tools/build.ps1 -DeployGame`
(clean, i686 release) — BUILD OK; deployed `d3d11.dll` md5
`A5410C18EE99E979EE68C49391905FBE`, differs from the previously deployed binary
(`9B6605F7…`, the stage-4-era build); single DLL in the game bin, no stale `dxgi.dll`.
Code touched: `taaproxy/src/{cfg,depthsys,taa}.rs` and `tools/launch_game.ps1` (launcher
switch for the config flag — tooling only, no proxy behavior).

## 1. Change inventory

### Added (`depthsys.rs` — new stage-5 section)

| Item | Spec basis |
|---|---|
| `ValidationState` (Pending/Unknown/Valid/Trusted/Cleared) | §1.5 vocabulary; stages 2–5 construct only `Trusted` (validation disabled per §7 stage-2) |
| `SourceConfidence` (Observed/ProvenanceTrusted/StaleRisk) | §1.5 "Behavior while validation is disabled" — trust attaches to the K1 issuance mechanism, never to content |
| `PublishedDepth` (`Clone+Copy`; candidate, owned `srv` SyncPtr via AddRef, frame, w/h, validation, confidence, device_id) | §1.4 publication unit |
| `DepthPolicy` enum {None, Published} + `policy()` | §7 stage-5 row: `DEPTH_MODE` → policy enum (see deviation (b)) |
| `PUBLISHED: Mutex<Option<PublishedDepth>>` slot + `publish()` / `published_snapshot()` | §1.4 `PublishedDepthSlot` — its own boundary; never touches `publish_depth_source` or the `DEPTH_TEX`/`DEPTH_SRV` statics |
| `read_published(ctx, now, window)` | §1.9 single-snapshot read; §1.4 device re-check via `device_id_for_ctx` + freshness window; mismatch/unregistered → `[dgate]` reject log + `None` |
| `SelectionEntry`, `better_than`, `select_best`, `all_records`, `select_and_publish(ctx, back, now, window)` | §1.5 `DepthSelector`: deterministic ordering, K2-aware, driver called from `on_present` after `reshade_depth::run` when the switch is on |
| `shaped_like_back` (moved verbatim from taa.rs), `stale_risk_class` | screen-shape semantics carried over; stale-risk = half-or-smaller than the back buffer, not back-sized |
| `OBJ_ADDREF`/`AddRefFn`/`addref()` in taa.rs (next to `release`) | §1.4 owned refs on publication (AddRef on publish, release on replace) |

### Removed / replaced

| Removed | Was | Replaced by |
|---|---|---|
| `CAPTURE_GOOD_RANK`, `capture_rank` (taa.rs) | capture-quality rank static + scoring fn | selector predicates: `stale_risk_class` + `better_than` ordering (§1.5) |
| local `shaped_like_back` / `screen_shaped` (taa.rs) + their tests | taa-side shape helpers | `depthsys::shaped_like_back` (verbatim move) + selector ordering; tests moved into depthsys |
| `BACK_LOCK` (taa.rs) | lock guarding the legacy capture alias group | no alias group left; the publication slot owns its own mutex |
| dead `DEPTH_MODE == 1` arm in `depth_mode_name()` (`1 => "none"`) | dead branch (review item A11) | deleted |
| `AtomicU64` import in taa.rs | stale after the removals | removed |

### Adapted (resolve consumer, behind the switch — §7 switch mechanics)

- `snapshot_tex` capture gate is now `(marker_depth_mode() || cfg::depth_selector()) && src == "om"` — the
  selector decides issuance policy in normal mode (§2.1 disposition), marker behavior unchanged.
- `on_present` calls `depthsys::select_and_publish(...)` each frame (switch on).
- Normal-mode depth input: `depthsys::read_published(...)` when the switch is on, legacy
  `fresh_capture_srv()` otherwise; `use_depth` derived per path.
- `bind_resolve_srvs` gained a `published: Option<depthsys::PublishedDepth>` parameter; the
  normal branch binds `p.srv` with `[ndbind] … origin=published` and provenance fields
  `cand= val= conf= capframe=` (§5.2).
- `[summary] depth_src` reports `published`/`published-none` from `depthsys::policy()` when the
  switch is on, `reshade` otherwise.
- `cfg.rs`: `FC3_TAA_DEPTHSEL` (bit `B_DEPTHSEL`, default OFF) + `depth_selector()` getter/setter;
  `tools/launch_game.ps1 -Depthsel` sets it (with `FC3_TAA=1`, resolve must be on).

## 2. Conformance per spec section

| Spec item | Status |
|---|---|
| §7 stage-5 row 1: `DepthSelector` (§1.5, K2-aware) | Implemented: deterministic total order in `better_than` — stale-risk tier → fresher age → screen-shape → more pixels → lower generation; `select_best` filters !fresh. K2 behavior: a stale half-or-smaller candidate is tiered below any fresh full-res one and can never outrank it (unit tests) |
| §7 stage-5 row 1: `capture_rank`/`CAPTURE_GOOD_RANK` replaced by selector predicates | Implemented (§1 removals); screen-shape semantics + unit tests carried over |
| §7 stage-5 row 1: TrustedProvenance mode (§1.5) | Implemented: confidence `ProvenanceTrusted` for selector-issued captures (the K1 mechanism), never content trust; `[dgate] publish … validation=trusted confidence=provenance` observed live |
| §7 stage-5 row 2: `PublishedDepthSlot`/`PublishedDepth` as new boundary | Implemented: `PUBLISHED` slot with owned SRV ref; publication goes through `depthsys::publish` only — `publish_depth_source` and `DEPTH_TEX`/`DEPTH_SRV` are untouched by the new path (tracker keeps publishing for the legacy/resolve-legacy path until stage 7) |
| §7 stage-5 row 2: device-identity invariant (§1.4) | Implemented: `device_id` stamped at publish; `read_published` re-derives it via `device_id_for_ctx` every Present and rejects on mismatch (log `[dgate]` + resolve no-depth). Device test pushes a synthetic `DeviceEntry` directly (the registry QIs fake pointers) and asserts rejection |
| §7 stage-5 row 3: resolve consumer adapted | Implemented: `bind_resolve_srvs` binds `PublishedDepth.srv`; `fresh_capture_srv` superseded by the single-snapshot `read_published` in the switch-on path (§1.9); the dead `DEPTH_MODE==1` branch deleted |
| §7 stage-5 row 4: `DEPTH_MODE` → policy enum | Partial: `depthsys::DepthPolicy {None, Published}` + `policy()` is the policy authority and drives `[summary] depth_src`; the legacy `DEPTH_MODE` static stays as a frozen diagnostic until stage 7 (deviation (b)) |
| §7 stage-5 row: A/B acceptance | Implemented and measured (§5 below): published candidate matches reference behavior on the standard scene; K2 per §1.5 (unit tests, deviation (e)); frame-time no worse |
| §1.5 rule 4 (nothing eligible+fresh → publish nothing) | Implemented: `select_and_publish` publishes nothing when no eligible fresh candidate — observed live at startup: `[dgate] publish none: … nothing eligible+fresh, publishing nothing (§1.5 rule 4: nodepth permutation, never a cleared buffer)` then `capture-bound` ~30 ms later |
| §1.9 single read | Implemented: one `published_snapshot()` per Present under the slot lock; no per-frame re-scan of the registry on the read side |
| §1.10 (vocabulary/provenance logging) | Implemented: edge-triggered `[dgate]` transition log keyed `cand:<device_id>:<generation>` (deviation (f)), `[ndbind]` provenance fields, `[summary] depth_src` policy readout |
| §2.1 rows (`capture_rank`, `CAPTURE_GOOD_RANK`, `DEPTH_MODE`, `fresh_capture_srv`, `bind_resolve_srvs`) | Implemented as dispositioned above; `fresh_capture_srv` retained for the legacy dual-run path (deviation (a)) |
| §5.2 vocabulary | `[dgate]`, `[ndbind]`, `[summary]`, `[capstats]`, `[mdbind]`, `[depthstate]`, `[reshade-depth]` all keep their formats; additions are additive fields (`origin=published`, `cand=/val=/conf=/capframe=`) |
| §7 switch mechanics | Implemented: legacy path fully functional and default (`FC3_TAA_DEPTHSEL` OFF — run L proves it unchanged: `depth_src=reshade`, `normal mode -> no-depth`, identical to stage-4 behavior); new path runs beside it under the switch |

## 3. Deviations (explicit)

- **(a) `fresh_capture_srv` retained, not deleted.** §7's switch mechanics require the legacy
  path to stay fully functional through stages 1–6; the §7 stage-7 row is where the legacy
  resolve source is retired. Stage 5 replaces its *use* in the switch-on path with the
  §1.9 single-snapshot read; the legacy function stays for the dual-run.
- **(b) `DEPTH_MODE` static frozen.** The policy enum (`DepthPolicy`) lives in depthsys and is
  the authority for `depth_src` reporting; the legacy `DEPTH_MODE` static remains as a
  diagnostic until stage 7 deletes it with the rest of the legacy infrastructure.
- **(c) "Known-good fallback class" reduced to screen-shape.** The spec's fallback class for
  unknown-provenance candidates is screen-shape only in this stage: FC3's half-res candidate
  is screen-shaped relative to the back buffer, so shape cannot discriminate it — the
  stale-risk tier (§1.5 K2 rule) does. Unknown-provenance candidates are ineligible for
  publication (`[dgate] publish … unknown-provenance` counter).
- **(d) Issuance extended to normal mode under the switch.** §2.1 leaves issuance policy to
  the stage-5 selector; with `FC3_TAA_DEPTHSEL=1` the unified capture fires in normal mode
  too (gate `marker || depthsel`). Marker-gated-only behavior is preserved at default.
- **(e) K2 corner case not reproduced in-game.** FC3 captures exactly one size (2560x1440);
  no live cleared-full-res vs stale-half-res permutation exists to observe. §1.5 rule 4 is
  demonstrated live (startup `publish none` line above); the K2 ordering is demonstrated by
  unit tests (`k2_half_res_never_outranks_full_res`, `nothing_fresh_selects_nothing`,
  generation tiebreak, order independence). **Gap stated.**
- **(f) `[dgate] publish` log is edge-triggered per candidate**, not per frame. The first
  live pass (run N pass1) logged one line per present; the final build logs on
  candidate/transition change only (6 lines in run N2). Behavior unchanged; log volume fixed.
- **(g) `tools/launch_game.ps1 -Depthsel`** added as the supported way to set the flag
  (header inventory updated). Tooling only.

## 4. Verification (green on this code)

- `cargo test --release --target i686-pc-windows-msvc` (taaproxy/): **all green**
  (59 lib + 4 contracts + 2 depth_logic + 7 state_logic), including the new depthsys
  stage-5 tests (selector ordering, K2 half-res never outranks full-res, generation
  tiebreak, order independence, nothing-fresh → None, publication unit swap,
  `read_published` device/freshness enforcement).
- `tools/run_tests.ps1 -Part rust`: **SUITE PASSED** (re-run on the final deployed build).
- Clippy: only vendor/baseline warnings; the one new doc-markdown lint introduced during
  development was fixed. Remaining `ClearStats` dead-field warning is the documented
  stage-4 baseline.
- Stale-artifact rules: single `d3d11.dll` in the game bin, md5-differs verified by the
  build script, no `dxgi.dll`.

## 5. In-game A/B runs (`tools/launch_game.ps1` + `tools/fc3_ctl.py`)

Protocol per `evidence/stage0_reference/README.md`; artifacts under `evidence/stage5_ab/`.
Game closed after every run (`taskkill /IM farcry3_d3d11.exe /F`); no `logs/crash.log`.
Frame-time metric: per-300-present window medians from the `taa: present #n` heartbeats —
the acceptance metric defined in `evidence/stage1_reference/README.md` (stage 0: 9.42 ms,
stage 1: 9.34 ms).

| Run | Config | median | p90 | max | Notes |
|---|---|---|---|---|---|
| L (legacy baseline) | default (`-Measure 1`) | **9.32 ms** | 15.01 | 31.0 | `depth_src=reshade`, `normal mode -> no-depth` — stage-4 behavior unchanged |
| N2 (selector) | `-Measure 1 -Depthsel 1` | **8.88 ms** | 16.65 | 37.0 | published path live; median below both references |
| M (selector + marker) | `-Measure 1 -Depthsel 1 -Showdepth 4` | **8.68 ms** | 16.12 | 37.0 | marker path legacy-bound, see below |

max values are the startup 2-frame windows (#1–#3, 27–37 ms), same class as the stage-4
world-load spikes; medians (the acceptance metric) are at or below reference everywhere.

**Run L (legacy, switch off).** In-world dwell ~11,400 presents. Summary
`depth_src=reshade depth_mode=0`; `[depthstate] normal mode -> no-depth`. Zero
`[dgate] publish` / `[ndbind]` lines — the new path is fully dark at default. Matches the
stage-4 reference behavior exactly. Screenshot `runL_scene.png`.

**Run N2 (selector, switch on).** ~11,700 presents. Startup sequence:
`[summary] depth_src=published-none` → `[dgate] publish none: … nothing eligible+fresh,
publishing nothing (§1.5 rule 4 …)` → `[depthstate] normal mode -> capture-bound (fresh
validated capture at t2)` ~30 ms later. `[dgate] publish` 6 lines (edge-triggered,
deviation (f)), first eligible `cand=1:3 frame=1 2560x1440 validation=trusted
confidence=provenance age=0 back=2560x1440`. `[ndbind]` 99 lines, all
`origin=published … val=trusted conf=provenance capframe=…` with the bound SRV's
provenance matching the published candidate. `[capstats]` 602 lines:
`slots=1 bytes=14745600/83886080 budget … skipped=0` — one 1440p slot, within budget,
zero skips. `runN2_scene.png`: normal scene renders cleanly, no artifacts.

**Run M (selector + SHOWDEPTH 4).** ~11,700 presents. Summary `showdepth=4
depth_src=published-none` at startup, then capture-bound as in N2. Marker path stays
legacy-bound: 98 `[mdbind]` lines, all `origin=capture_full … (2560x1440) full_fresh=true`
(stage-3/stage-4 run-C behavior preserved). `runM_showdepth.png` shows the live depth
field (geometry detail through the windows, silhouetted interior) — marker view live,
visually validated per the AGENTS.md rule.

Screenshot resolution 2048x1152; measured back buffer 2560x1440.

## 6. Status of the proof items

1. Clean build + deploy, md5 differs, test suite green: **PASS** (§4).
2. Live A/B vs `evidence/stage0_reference/`: logs, scene screenshots, SHOWDEPTH view saved
   under `evidence/stage5_ab/`; frame-time no worse (medians 9.32/8.88/8.68 vs 9.42
   reference): **PASS** (§5).
3. K2 corner case (§1.5 rule 4): rule-4 no-depth observed live at startup; K2 ordering by
   unit tests with the in-game gap stated: **PASS with stated gap** (deviation (e)).
4. Conformance review with deviations explicit: **this document** (§2–§3).
5. Git checkpoint commit, no secrets: this commit.

## 7. Evidence

`evidence/stage5_ab/`: `proxy_runL_legacy.log`, `tags_runL_legacy.log`, `runL_scene.png`,
`proxy_runN_depthsel.log` (run N2, final build), `tags_runN_depthsel.log`,
`runN2_scene.png`, `proxy_runN_depthsel_pass1_full.log` + `..._pass1_tail.log` (first
selector pass — proved the path live and surfaced the `[dgate]` spam fixed in (f)),
`runN_scene.png`, `proxy_runM_showdepth.log`, `tags_runM_showdepth.log`,
`runM_showdepth.png`. Reference comparisons: `evidence/stage0_reference/` (protocol,
frozen views), `evidence/stage1_reference/README.md` (frame-time metric),
`evidence/stage4_reference/` (stage-4 run behavior baseline).