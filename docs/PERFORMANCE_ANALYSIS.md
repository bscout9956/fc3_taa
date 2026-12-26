# PERFORMANCE_ANALYSIS.md — static analysis of mod performance cost

> **Staleness notice (added 2026-12-19).** Every `file:line` citation predates the
> stage-7 depth rewrite and no longer resolves. Findings **9** and **10** describe code
> that no longer exists: `reshade_depth::run` and its selection tracker were deleted in
> stage 7 (`reshade_depth.rs` is now 576 lines, observation only), and
> `readback_stats` is gone with it. Findings 1–8 and 11–12 are still the live picture of
> the resolve and Unmap paths; re-derive their coordinates before acting on them.

Date: 2026-12-13. Method: pure static code analysis of `taaproxy/src/` (no game runs, no
profiling). Every finding cites `file:line`. Impact estimates are reasoning from call
frequency and per-call work, **not measurements** — items that need runtime numbers to be
ranked honestly are marked *unverified — needs profiling*.

Call-frequency facts used for ranking (from code comments and prior evidence in-repo):

- `OMSetRenderTargets` fires "thousands of times a second" in-world (`thunks.rs:56-60`),
  on every observation-hooked context (`hooks.rs:192-230`).
- FC3's geometry never traverses a hooked context, so the draw hooks see ~zero calls
  in-world (`AGENTS.md`, `reshade_depth.rs` header) — per-draw costs are near-nil here.
- `PSSetConstantBuffers`/`VSSetConstantBuffers` do fire meaningfully: the camera decode
  depends on their bind tracking (`lib.rs:334-338`). Exact in-world rate *unverified*.
- The resolve runs once per `Present` (`thunks.rs:747-777` → `taa.rs:4023`).

## Ranked findings

### 1. Resolve pass: three full-screen GPU passes per frame (inherent, by design)

Per `Present`, `taa.rs:4023` (`on_present`) queues:

1. `CopyResource` back buffer → private mirror `src_tex` (`taa.rs:4175-4176`),
2. a full-screen resolve draw into `render_tex` (`taa.rs:4220`),
3. `CopyResource` `render_tex` → back buffer (`taa.rs:4222`).

Plus `save_state`/`restore_state`: ~20 COM state calls each way per frame
(`taa.rs:3029-3154`, `taa.rs:3157-3235`) — driver-side CPU, no GPU work.

The mirror copy is structurally required (the resolve samples while writing; a resource
cannot be both SRV and RTV of itself here — `taa.rs:2261-2268`). This is the mod's
baseline GPU tax and the first thing a profiling run should measure against the
`FC3_TAA_NOHOOKS=1` bisect switch (`cfg.rs:439-446`). *unverified — needs profiling*
for its share of the frame budget.

### 2. `bind_snapshot` runs on EVERY `OMSetRenderTargets` — depth machinery, hottest CPU hook path

`thunks.rs:495` calls `taa::bind_snapshot(this, p_dsv)` unconditionally (only null-checked,
`taa.rs:1257-1262`). Per call, `snapshot_tex` (`taa.rs:1381`) does:

- `dsv_texture(dsv)` — `DSV_TEX` mutex lock + hashmap get (`thunks.rs:1283-1291`),
- `TEX_GET_DESC` — a COM call per OM call (`taa.rs:1385-1387`),
- `depth_verdict` — two mutex locks (`DEPTH_VERDICT`, `PROBE_ATTEMPT`) + hashmap lookups
  (`taa.rs:1088-1121`),
- on a "take", `capture_depth` — another `CopyResource` (`taa.rs:838-883`).

The synchronous readbacks inside are rate-limited by verdict caching
(`DEPTH_PROBE_SPACING`), but the locks, the hashmap work and the `GetDesc` COM call are
paid thousands of times per second. The bind-moment observation exists because it was the
only phase that ever read written depth in the merged build (`taa.rs:1243-1252`) — it is
observation-only in normal mode ("the reprojection binding still ignores the capture in
normal mode", `taa.rs:1249-1252`).

**Suggestion (depth code — NOT edited):** skip `bind_snapshot` when the bound DSV is
unchanged since the previous OM call (cache the last observed `p_dsv` and its desc);
cache `Tex2DDesc` per DSV instead of `GetDesc` per call; move `DSV_TEX` to a
lock-free/`RwLock` structure. These change observation cadence and need in-game depth
validation before applying.

### 3. `psr_snapshot` per SRV bind: linear scan under mutex per SRV — depth machinery

`thunk_psr` (`thunks.rs:1173-1189`) calls `taa::psr_snapshot` for every SRV bound by
`PSSetShaderResources` (up to 32 per call, and PS SRV binds are per-draw-batch). Each
call does:

- `srv_texture(srv)` — `SRV_TEX` mutex lock + hashmap get (`thunks.rs:1273-1281`),
- `is_depth_candidate(tex)` — `DEPTH_ALL` mutex lock + **linear scan** over all tracked
  depth candidates (`taa.rs:1373-1378`).

`PSSetShaderResources` is hooked on every observation context (`hooks.rs:225`), i.e. on
the scene-rendering context. *Rate unverified — needs profiling*, but if PS SRV binds
churn like OM state changes, this is a top CPU cost.

**Suggestion (depth code — NOT edited):** replace the `DEPTH_ALL` linear scan with a
`HashSet<usize>` membership check (same lock, O(1)); better, gate `psr_snapshot` on a
cheap "any depth candidates exist" atomic before taking the lock at all.

### 4. Per-clear depth backup copy: one extra full-screen GPU copy per frame

`reshade_depth::on_clear` (`reshade_depth.rs:597-645`) queues a `CopyResource` of the
tracked depth-stencil into its backup before every depth clear of that attachment
(`reshade_depth.rs:624-635`). In-world this is the selected scene depth, cleared at least
once per frame — so a full-screen copy rides along every frame. This is ReShade's
`DepthCopyBeforeClears` design ported verbatim (`AGENTS.md`, depth acquisition section).

**Suggestion (depth code — NOT edited):** the backup only needs refreshing while the
selection is unsettled or the marker is up; once `selected` is stable and its SRV is
published, the per-clear copy could be throttled. Changes what the backup holds — must
be re-validated visually (SHOWDEPTH) before applying.

### 5. `MAP_INFO` / `MAPLIFE` are the only pointer-keyed maps without the `RES_MAP_CAP` cap — FIXED

`lib.rs:308-332` documents the policy: every pointer-keyed map is cap-and-cleared at
`RES_MAP_CAP = 8192` because FC3's streaming churn grows them without bound, and the
uncapped growth already caused a 32-bit OOM abort (`0xc0000409` via
`hashbrown::RawTable::reserve_rehash` on the Unmap thunk path, ~3.5 min into a session).

`CB_SEEN`, `CB_BIND_FRAME`, `RES_SIZE`, `DEPTH_ALL`, `PROBE_ATTEMPT`, `OMIC_LAST`,
`MDPROBE_LAST`, `CAP_WRITTEN_FRAME` all call `cap_clear*`. Three do not:

- `MAP_INFO` (`thunks.rs:51-54`) — inserted on **every successful Map** (`thunks.rs:157`),
  removed only on Unmap; persistently-mapped buffers (the camera CB itself: "still in
  `map_info()` on 155 of 517 scans", `thunks.rs:180-188`) accumulate.
- `MAPLIFE` (`thunks.rs:208-211`) — inserted per mapped cb_seen resource (`thunks.rs:230`),
  never cleared.
- `WIDTH_HIST` (`thunks.rs:295`) — bounded in practice by distinct buffer widths (a
  handful of CB sizes) and cleared by `ml_summary` every 100k maps; left as-is.

Unbounded growth means periodic rehash spikes on the render thread under the map lock,
plus 32-bit address-space pressure. **Fix applied:** `cap_clear` on `MAP_INFO` insert and
`MAPLIFE` insert, per the documented policy ("dropping old entries only costs a repeated
'first time' log line or a re-counted budget, never correctness" — `lib.rs:316-318`).

### 6. `thunk_unmap` per-call cost: VirtualQuery syscall + QI-on-miss + camera bookkeeping

Per Unmap of a tracked resource (`thunks.rs:370-472`), in order:

- `PROBE_SCAN.fetch_add` + `watch_enabled()` x3 — shared-memory volatile reads, cheap;
- `ml_unmap` — `CB_SEEN` lock + `MAPLIFE` lock + hashmap get (`thunks.rs:253-277`);
- `MAP_INFO` lock + remove (`thunks.rs:387`);
- `res_byte_width` — `RES_SIZE` lock; **on cache miss, a COM `QueryInterface` + `GetDesc`
  + `Release`** (`lib.rs:424-458`). The `RES_SIZE` cache is capped-and-cleared at 8192,
  so streaming churn periodically forces re-QI of every subsequent buffer;
- `region_readable` — **`VirtualQuery` syscalls** over the mapping (`lib.rs:127-152`),
  one per tracked Unmap. This is the stale-width crash guard (`lib.rs:116-125`) and must
  stay; it is a syscall per Unmap by design;
- `camera::note` — decode attempt; on success ~4 mutex locks + shared writes
  (`camera.rs:490-528`), on rejection 2 mutex locks + occasional `Vec<String>` log
  allocations (`camera.rs:530-568`).

The `VirtualQuery` and QI-on-miss costs are correctness guards (crash history on file);
the lock churn is modest. **No fix applied** — every candidate optimization here trades
against a documented crash guard or changes camera-watch behavior. *unverified — needs
profiling* to know whether this path matters at all at observed Map/Unmap rates.

### 7. Per-OM / per-viewport / per-CB lock churn (minor, mostly unverified rates)

- `note_om_event` — `OM_PER_CTX` mutex + hashmap entry per `OMSetRenderTargets`
  (`thunks.rs:1298-1304`), thousands/sec.
- `thunk_set_viewports` — 100-byte dedup key hashed + `SEEN_VP` mutex lock per viewport
  change, even after the 8192-entry set stops logging (`thunks.rs:62-71`, `582-612`);
  plus `reshade_depth::on_viewport` (depth code) lock per call (`reshade_depth.rs:576-587`).
- `thunk_pscb`/`thunk_vscb` — per bound CB: `CB_SEEN` lock+insert, `cb_note_bind`
  (`CB_BIND_FRAME` lock+insert+shared frame-index read), `ml_bind` (`MAPLIFE` lock)
  (`thunks.rs:679-745`) — three mutex locks and two hashmap inserts per CB bind.

Individually cheap; in aggregate they are the diffuse tax of the discovery-logging
architecture. The pscb/vscb rate in-world is *unverified — needs profiling* before any
consolidation is worth its regression risk.

### 8. Uncapped change-log in `thunk_omset_rt_uav` — FIXED

`thunks.rs:573-577` logs `omset_rt_uav ...` on **every** DSV change with no budget,
while its sibling `thunk_omset_rt` caps the same class of line at 4000 (`thunks.rs:512-518`)
precisely because state changes churn thousands of times per second. Each line costs a
format + mpsc send + the logger's per-record work (`logger.rs:92-142`). *OMSetRTUAV's
in-world rate unverified*, but the cap is zero-risk insurance consistent with the
sibling's documented rationale. **Fix applied:** same 4000-line budget.

### 9. `reshade_depth::run` allocates per frame under the global tracker lock — depth machinery

Per `Present` (`taa.rs:4081` → `reshade_depth.rs:682`), phase 1 under `device_data()`
lock: builds a `used` Vec (`reshade_depth.rs:711-715`), a fresh `HashMap` aggregate
(`reshade_depth.rs:742`), clones `last_frame_stats` per touched resource
(`reshade_depth.rs:754-762`), and the selection loop re-looks-up `d.resources[&b]`
inside the comparison (`reshade_depth.rs:789`). All of it is per-frame allocation churn
on the render thread while holding the lock every draw/bind path also takes.

**Suggestion (depth code):** ~~reuse the aggregate HashMap across frames
(clear instead of re-create)~~ **Fix applied 2026-12-13:** the aggregate is now a
persistent `DeviceData::agg` buffer reset in place each frame (`reshade_depth.rs`
`DepthStencilFrameStats::reset` keeps the `clears` Vec capacities; entries not used
in the current frame are evicted via `retain` before commit so a stale entry can
never refresh `last_used_in_frame`). Merge is commutative (sums/ORs/appends), so
selection semantics are unchanged; verified by `cargo check`/`clippy` parity and the
test suite. Still open: keep the best candidate's stats in a local during the
selection loop instead of re-indexing `d.resources[&b]`.

### 10. `readback_stats` logs unconditionally on every probe — depth machinery

`taa.rs:2561-2570` emits a `log::info!` ("[rb] staging desc ...") on every readback
call — probes are rate-limited by their callers, but each probe still pays a format +
mpsc send, and the log is diagnostic residue from the depth investigation.

**Suggestion (depth code — NOT edited):** budget or drop the line; it duplicates
`ensure_staging` state that never changes after first creation.

### 11. Build profile: `opt-level = 2`, no LTO — suggestion only

`Cargo.toml:16-17`: `[profile.release] opt-level = 2`. No `lto`, no `codegen-units = 1`.
For a hook-heavy DLL where most code is small hot functions called through FFI, LTO +
single CGU typically buys a few percent of CPU headroom. **Not applied:** the benefit is
unmeasurable statically, and it changes every shipped byte — it should be an explicit,
verified experiment (A/B frame timing), not a silent profile edit.

### 12. Periodic `probe_persistent` spike — noted, no action

Every 20 000th Unmap (`thunks.rs:377-379`) scans the whole `MAP_INFO` (up to 8192
entries), calling `res_byte_width` (possible QI) + `region_readable` (VirtualQuery) +
`camera::note` per candidate (`thunks.rs:340-367`). Amortized cost is small; the spike is
bounded by the 8-entry display cap. Diagnostic cadence — changing it changes evidence
collection, so it stays.

## Things checked and found clean

- `clt!`/`cl!` enter/exit traces: gated on `FC3_TAA_CRASHLOG` **before** formatting
  (`crashlog.rs:51-69`) — off by default, one comparison per call site.
- Logger: async batched writer thread, render thread never blocks on disk I/O
  (`logger.rs:178-226`); default level is `trace` but every hot-path log site is
  budgeted or edge-triggered (the one exception was finding 8).
- HUD: `render_frame` early-returns on two atomics when hidden (`hud.rs:337-343`).
- `gamestate::poll`: five volatile reads every 30th Present (`gamestate.rs:85-113`,
  `thunks.rs:768-770`).
- `device_and_context`/`ensure_obs_hooks` per Present: `OBS_SEEN` lock + Vec contains —
  one lock per frame (`hooks.rs:192-203`).
- `ResolveSpan`, `ResolveOmGuard`: crashlog-gated / two atomics (`taa.rs:1906-1925`,
  `taa.rs:1210-1220`).
- Draw hooks (`note_draw`): ~zero in-world calls per the geometry evidence, so their
  three-lock-per-draw cost is not a real load here.

## Fix log (this analysis)

| # | Fix | File | Verification |
|---|-----|------|--------------|
| 5 | `cap_clear` on `MAP_INFO` insert and `MAPLIFE` insert | `thunks.rs` | PASS — cargo tests (45, incl. 2 new cap tests) + clean `tools/build/build.ps1` (BUILD OK, deployed md5 `AD971F56…` differs from previous) |
| 8 | 4000-line budget on the `omset_rt_uav` change log | `thunks.rs` | PASS — cargo tests (45) + clean `tools/build/build.ps1` (BUILD OK, deployed md5 `F787F207…` differs from previous) |
| — | `cap_clear`/`cap_clear_set` boundary unit tests | `lib.rs` | PASS — both run green in the suites above |

Both fixes deploy to `smoketest_bin\d3d11.dll` only; the game bin was not touched
(no game launch was part of this analysis).

Depth code (`reshade_depth.rs`, the capture/gate machinery in `taa.rs`) was **not
edited**, per the goal boundary. Suggestions 2, 3, 4, 9, 10 are recorded above for a
future, separately-validated pass.

## Addendum (2026-12-13): log-derived call rates and the periodic-stutter suspects

Measured from `logs/proxy.log.1` (in-world session, 2026-12-13):

- **Map/Unmap is the hottest hook, not OMSetRenderTargets.** `ml: totals` lines show
  100k maps per ~1.2–1.4 s in-world → **~15k–80k Map/Unmap calls per second**. The
  per-call lock churn of findings 6/7 (`ml_unmap`: CB_SEEN + MAPLIFE locks; MAP_INFO
  lock+remove) therefore outweighs the OM-path costs ranked above it in aggregate.
  The report's ranking of findings 2/3 first assumed OM churn; at these rates the
  Map/Unmap path is the top CPU hook candidate. Still *unverified — needs profiling*
  for exact shares.
- **`probe_persistent` fires every ~0.3 s** (every 20k Unmaps at the observed rate):
  a full walk of `MAP_INFO` (up to 8192 entries), each entry a lock + `VirtualQuery`
  syscall + camera-decode attempt, on the render thread. Prime suspect for a periodic
  stutter with a sub-second-to-couple-of-seconds interval.
- **`ml_summary` fires every ~1.3 s** (every 100k maps): sorts the width histogram,
  wipes `WIDTH_HIST`, allocates the formatted strings, logs. Small render-thread spike.
- **`cap_clear` wipe-and-refill**: interval churn-dependent. The wipe is cheap; the
  refill re-registers every buffer (re-`QueryInterface` via `res_byte_width`, re-log
  "first time" lines). Matches the "cleaned, then filling again" stutter shape.
- **Log rotation**: 16 MB per ~5–25 min in the observed session; writer-thread only
  (unbounded mpsc, `logger.rs:135-141`), so not a render-thread hitch candidate.

Distinguishing mod-stutter from the game's own chunk streaming: `FC3_TAA_NOHOOKS=1`
A/B run (`cfg.rs:439-446`). Candidate fixes if the stutter is confirmed: relax the
`probe_persistent` cadence (finding 12) and/or gate `ml_summary` behind the crashlog
flag — both are thunks.rs diagnostic code, not depth code, and both trade away
diagnostic cadence, so they need an explicit go-ahead.

## Implemented (2026-12-13, second pass): diagnostics gating + HUD perf readout

The go-ahead was given, implemented as one switch rather than two ad-hoc cadence
changes:

- **`B_DIAG` flag (`1 << 11`, `cfg.rs`), env `FC3_TAA_DIAG`, default OFF.** Toggled at
  runtime from the HUD's Logging tab (`set_diag_enabled`). A `flag_bits_do_not_overlap`
  unit test guards the bit allocation.
- **Gated behind it (pure observability, zero functional loss):** the whole
  `ml_*` lifecycle block (`ml_map`/`ml_unmap`/`ml_bind`, `MAPLIFE`, `WIDTH_HIST`,
  `ml_summary`), the `probe_persistent` scan (finding 12 — the ~0.3 s full-map walk),
  and every budgeted discovery line in `thunks.rs` (`map res=`, `omset_rt#`,
  `omset_rt_uav#`, `dsvcreate#`, `getimmctx#`, `deferred#`, `ecl#`, `omset_dss#`,
  `set_viewports`, `probe: usr candidate` / `budget exhausted`, `probe: unmap … skipped`,
  `ml: explain`, `cam: jitter patch refused`).
- **Not gated (functional paths):** the `camera::note` decodes themselves (Unmap and
  UpdateSubresource), `patch_jitter`, the `taa: present #N` heartbeat (smoketest +
  analysis anchor), resolve/marker lines, and all depth machinery.
- **Documented caveat of default-off:** with diagnostics off, a camera buffer mapped
  once and never unmapped is never decoded by `probe_persistent`; TAA degrades
  gracefully to the jitter-only fallback. In-world evidence (`CURRENT-ISSUES.md` s82)
  says the camera arrives via `UpdateSubresource`, which stays functional, so
  default-off is acceptable.
- **HUD performance readout (`hud.rs`):** the frame-time graph (240-sample ring of
  present-to-present ms, `plot_lines`, avg/max line) lives in its own top-level
  **Frame time** window — movable, resizable, with a close button the Stats-tab
  checkbox mirrors. The readouts (resolve/depth/back, camera/patch/history/mouse, and
  the per-stage microsecond line — `taa` = the whole of `taa::on_present`: resolve +
  depth tracker + markers, `hud`, `present`) sit on their own **Stats** tab; the area
  above the tab bar carries only the title. Stage timing runs only while the HUD is
  visible (six clock reads per visible present, none when hidden), so the hidden-HUD
  invariant ("one atomic load per frame") is preserved.
- **Verification:** `cargo test --release --target i686-pc-windows-msvc -p taaproxy`
  — 46 tests green (45 prior + the new bit-overlap test); clean `tools/build/build.ps1`
  deployed to `smoketest_bin` only. The smoke test's log markers (`dxgi patch`,
  `hook CreateSwapChain`, `hook Present`, `present #`) are all outside the gated set,
  so gating cannot produce a false PASS.

## Unverified — needs profiling

Ranked costs 1, 2, 3, 4, 6, 7 are reasoning from call frequency and per-call work. The
repo already has the bisect switch for this (`FC3_TAA_NOHOOKS=1`, `cfg.rs:439-446`) and
the profiling tooling (`tools/scripts/whatsat.ps1`, `evidence/profiling/`); a measured A/B is the
only way to turn this ranking into numbers.