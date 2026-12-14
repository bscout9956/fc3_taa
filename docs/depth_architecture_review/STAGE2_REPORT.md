# Stage 2 report — remove synchronous production readbacks (REDESIGN_SPEC Rev. 4.3, §7)

Date: 2026-12-14. Pre-stage checkpoint: `14a2c10` (stage 1). Stage 2 is committed as an
**isolated checkpoint on top of `14a2c10`** (revertible with `git revert`) and closed with a
**documented acceptance deviation** (user decision 2026-12-14): the capture-cadence
criterion is recorded as unreachable within stage-2 scope per the stop rule (§5) — that is
a deviation, not a pass, and SHOWDEPTH acceptance is explicitly **not** claimed. Registry
integration (`DEPTH_ALL` population) is left for stage 3.

Build: clean `tools/build.ps1 -DeployGame` → BUILD OK. Deployed `d3d11.dll` md5
`382E3924B6CE5420CC64770898075D17`; previous build `44B201AF79114C4374BBF74B143FCA58`
(md5-differs: OK). Deployed to `smoketest_bin/` and the game bin (single DLL, no stale
`dxgi.dll`).

## 1. Removal inventory (what was deleted)

All in `taaproxy/src/taa.rs` unless noted (net −868 changed / −794 deleted; `lib.rs` +3):

| Removed | Spec ref | Notes |
|---|---|---|
| `depth_verdict` (periodic re-probe + content readback) | §7 s2, §3.1 | The verdict-gated capture tail of `snapshot_tex` went with it |
| `readback_stats` (~314 lines) | §3.1 | Render-thread readback accounting |
| `STAGING_TEX` **depth consumers** | §3.2 | Statics KEPT solely for `readback_reason_hist` — deviation D1 |
| `PROBE_ATTEMPT`, `DEPTH_PROBE_SPACING/LOGGED/ATTEMPTS`, `MDPROBE_CAP/USED/BUSY/FRAME_SPACING/LAST`, `MDPRES_CAP/USED/SPACING` | §3.1/§3.2 | Probe serialization removed everywhere; `.store(0)` resets removed from `note_depth_texture`/`publish_depth_source` |
| `present_depth_probe` + its `on_present` call | §3.1 | Replaced by `note_validation_disabled()` one-shot (~line 3415) |
| `MDVERDICT_TICK`, `DGATE_SKIP_LOGGED`, `UNREADABLE_LOGGED`, `PROBE_HIST_CAP`, `MAP_READ_WRITE` | §3.1/§3.2 | Dead once probes/verdict gone |
| `[capstats]` / `[livedepth]` readback block in `on_present` | §5.2 | Vocabulary absent — see §4 |
| `omic_probe` readback/capture/stamp body | §3.1 | Demoted to marker-gated census (still logs `[omic] ... bound (content probe removed: validation disabled)`); budget/spacing statics kept |
| verdict-gated tail of `snapshot_tex` (`depth_verdict` call, mdprobe block, rank/take, `[mdsnap]`, `[dgate]`-skip, `[snap]`) | §7 s2 | See §5 for the consequence |

Kept with `#[allow(dead_code)]` ("stage 2: verdict input removed; mechanism retained until stage 5/6"): `capture_rank`, `CAPTURE_GOOD_RANK` (§7 s2: "selection keeps using existing rank/freshness mechanisms minus probes"), `ProbeVerdict` + `writes_depth` + `DEPTH_MIN_DISTINCT` (§2.1: KEEP for stage-6 ValidationManager), `SNAP_LOGGED`, `describe_unreadable`. `CAP_WRITTEN_FRAME` kept — consumed by the F5 marker branch (writes) and `fresh_capture_srv`/`[mdbind] full_fresh` (reads). `region_readable` still used by `readback_reason_hist`.

One-shot validation note (taa.rs `note_validation_disabled`, ~952): logs once per run
`taa: [dgate] validation: disabled by migration stage (stage 2 removed the synchronous readbacks; async validation lands in stage 6)`.

## 2. Conformance per spec section

**§7 stage-2 row.** "Delete `depth_verdict` periodic re-probe, render-thread `readback_stats`, `STAGING_TEX`, `PROBE_ATTEMPT`/`MDPROBE_*`" — done, except `STAGING_TEX` partially kept (deviation D1). "Selection keeps existing rank/freshness mechanisms minus probes" — done. "Validation absent (logged once per run as disabled)" — done.

**§2.1** (`ProbeVerdict`/`writes_depth` KEEP for stage 6) — honored: kept as dead code with annotation.

**§3.1/§3.2** (probe serialization, staging depth consumers, verdict re-probe) — removed as inventoried above.

**§5.2** (diagnostic vocabulary). Kept and still emitted: `[depthstate]`, `[mdbind]`, `[capture]`, `[mdcap]`, `[mdcapall]`, `[depthcand]`, `[omic]` (census form), `[mdctx]`, `[hist]`, `[dgate]` (one-shot validation note). Absent by necessity (mechanism deleted): `[capstats]`, `[livedepth]`, `[mdsnap]`, `[mdprobe]`, `[mdpres]`, `[mdverdict]`, `[snap]` (producer side), verdict `[dgate]` skip lines, `[rb]` readback lines. Per §7 stage 7 the retained-diagnostics requirement applies to surviving mechanisms; these tags' mechanisms do not survive stage 2, and their future forms return at stages 4/6.

## 3. Verification (green on this code)

- `cargo test --target i686-pc-windows-msvc`: 57 tests pass.
- `tools/run_tests.ps1 -Part rust` and `-Part smoke`: SUITE PASSED (both).
- `cargo clippy -p taaproxy --release --target i686-pc-windows-msvc`: 572 warnings vs 573 at `14a2c10` (−1; the remaining `reshade_depth.rs:235` dead-field warning is pre-existing, untouched file).

## 4. In-game A/B vs frozen stage-0 reference

Protocol per `evidence/stage0_reference/README.md`; artifacts under `evidence/stage2_reference/`.

**Run A (default config) — PASS on frame-time.** Per-300-present heartbeat windows (42 windows, same metric as stages 0/1): **median 8.57 ms, p90 10.25, max-window 29.31** (stage-0: 9.42/12.15/23.99; stage-1: 9.34/10.00–10.50/20.87–30.69). HUD ring: avg 9.05 ms, max 16.05 ms, ~111 fps. **No ~200 ms spike signature.** One-shot validation line present; `[depthstate] normal mode -> no-depth` — the accepted consequence for stages 2–5 (§5 below). No new crash classes; game closed after run.

**Run C (`-Showdepth 2`) — ACCEPTANCE NOT MET (stop rule fired).** All 101 `[mdbind]` lines read `origin=depthsrv ... full_fresh=false cap=0x0` through frame 12,120; **zero `[capture]` lines**; screenshot solid magenta (`runC_showdepth.png`) vs the reference's green field (`evidence/stage0_reference/runC_showdepth.png`).

## 5. Run-C diagnosis: the acceptance premise is false in the frozen reference

The acceptance "capture behavior unchanged (F5 preserved: `origin=capture_full full_fresh=true` cadence matches reference)" assumes the F5/OM-unbind async capture is the live capture source in the reference. It is not:

1. **`[depthcand]` count is 0 in every reference log** (`stage0_reference/proxy_runA_default.log`, `stage0_reference/proxy_runC_showdepth.log`, `stage1_reference/proxy_runA_census.log`), as are `depth-bound texture` and `keeping` lines. `note_depth_texture` logs `[depthcand]` unconditionally when it registers a new key; its silent early-returns (null tex, `DEPTH_TEX == tex`, refusal — the last of which logs) cannot explain zero across full runs. **DEPTH_ALL was never populated in any build**, so `is_depth_candidate` is always false and the F5/marker capture branch (`snapshot_tex`, taa.rs:1213–1229) **never fired in stage 0, stage 1, or stage 2**.
2. **Every reference capture is verdict-driven.** Reference run C's first `[capture]` (frame 6173) is immediately preceded by `[rb] dgate_*` readback verdict lines and followed by `[snap]` producer lines — the verdict-gated `snapshot_tex` tail. All 399 reference `[capture]` lines and the 44 `origin=capture_full` `[mdbind]` lines trace to that path (plus `[depthstate] normal mode -> capture-bound` after verdict success).
3. Stage 2 mandates deleting exactly that path (§7 stage-2 row; §12: "removes command issuance ... acceptance measurable against the frozen reference"). With it gone and the marker branch unable to fire, **no capture source remains in production** — hence zero captures and the magenta marker view.

Conclusion: "capture cadence matches reference" is **unreachable within stage-2 scope**. Repairing it requires either (a) violating the stage-2 mandate (restore verdict readbacks), (b) stage-3 work (registry/`DEPTH_ALL` population — the spec assigns candidate registry to stage 3), or (c) stage-4 work (acquisition unification / marker divergence deletion — explicitly stage 4). This is the goal's stop-rule case ("removing depth_verdict breaks SHOWDEPTH marker behavior in a way that would require stage-4 mechanisms to repair") → **stop and report; no forced pass.** Resolution (user decision 2026-12-14): commit the stage as a checkpoint with this deviation documented — the criterion is closed as *unreachable in scope*, not as satisfied.

Why DEPTH_ALL is empty (game never creates depth-stencil textures through the hooked `CreateTexture2D` thunk, or the engine's submission path bypasses hooks — spec §8 item 5 observability gap, F7) is outside stage-2 scope and unresolved.

## 6. Consequences accepted / deviations from spec wording

- **Normal mode is now no-depth** (`[depthstate] normal mode -> no-depth`): without verdicts there is no decide-before-copy input, and capturing every unbind would restore the cleared-overwrites defect the gate prevented. Accepted for stages 2–5; the TrustedProvenance selector arrives at stage 5 (§1.5).
- **D1:** `STAGING_TEX/W/H/FMT` + `ensure_staging` KEPT solely for `readback_reason_hist` (`[hist]` — a SHOWDEPTH=5 resolve diagnostic outside depth scope). Spec §2.1 table says "Deleted with the synchronous path in stage 2". All depth consumers removed.
- **D2:** `capture_rank`/`CAPTURE_GOOD_RANK` kept dead-annotated (spec §7 stage-2 keeps the rank mechanism; stage 7 deletes `CAPTURE_GOOD_RANK`).
- **D3:** `omic_probe` demoted to census rather than deleted (spec §5.2 lists it among diagnostics to retain; content-probe body removed).

## 7. Status of the four proof items

1. Build/tests/clippy/md5-differs — **PASS**.
2. In-game A/B — frame-time **PASS**; capture-cadence acceptance **UNREACHABLE** (stop rule fired, §5); no new crash classes — PASS; evidence saved.
3. This conformance review — **done** (this document).
4. Git checkpoint — **committed** as an isolated checkpoint on `14a2c10` with the acceptance deviation documented (user decision 2026-12-14, Option 1). The commit message and this report record the deviation explicitly; stage 2 closes with the stop-rule exception documented, not with all criteria satisfied.

## 8. Evidence

`evidence/stage2_reference/`: `proxy_runA_frametime.log`, `tags_runA_frametime.log`, `runA_hud_frametime.png`, `proxy_runC_showdepth.log`, `tags_runC_showdepth.log`, `runC_showdepth.png`.