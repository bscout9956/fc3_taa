# STAGE 7 REPORT — retire legacy (`REDESIGN_SPEC.md` Rev 4.3 §7 stage-7 row)

Date: 2026-12-14. Branch: `depth-rewrite`. Working tree (uncommitted at time of writing).

## 1. What was deleted

All deletions are per the §7 stage-7 row, the §1.4 publication-boundary rule, the §2.2
`run` REPLACED row and the §7 switch mechanics ("the switch and the legacy path are
deleted together").

### `src/resolve/taa.rs`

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

### `src/depth/reshade_depth.rs`

- `run` (frame commit + selection loop + SRV creation + publish) and `SelectionPlan`.
- `better_than` / `workload()` (archived REVIEW.md A7 — git history: a degraded input is never a selection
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

### `src/cfg.rs`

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
  `tools/smoketest/`. First stage-7 deploy `md5=D531EC31680DC127C8D17C18DD2D2685`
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
  `src/{cfg,depthsys,reshade_depth,taa}.rs` + `tools/launch_game.ps1` only.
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

## 7. Addendum (2026-12-14 → 12-15, post-stage-7): depth-death diagnosis and the index-buffer crash

A long paragliding run on the stage-7 build lost depth capture mid-flight — no level
transition, terrain streamed in, then `[dgate] publish none` (the single capture record
aged past `CAP_FRESH_FRAMES=240`) → `normal mode -> no-depth`. The trailing
`resolve … depth=true` lines in that log are the SHOWDEPTH marker view, not
normal-mode depth.

Ten runs (`logs/proxy.log*`, `logs/crash_matrix.txt`, `logs/run8_cdb*.txt`) closed two
unrelated problems: a registration gap in the depth capture path, and a game-code crash
the depth death never caused.

### Two distinct depth failure states, not one bug

1. **Release + regeneration, then binds stop.** The engine releases the old depth set,
   creates 5 new depth textures through the hooked creation path (`cand=1:8713`–`8717`,
   3× 2560x1440 + 2× 512x512, `fmt=44`, `bind=0x48`, `src=create`), and afterwards no
   registry-known DSV is bound again: OM calls keep climbing (~1.3k/tick) while
   `[mdctx]` reads `draws seen=2 with_dsv=0` for the rest of the run. The last capture
   ages past freshness and publication dies.
2. **Two-source capture thrash.** The engine binds two 2560x1440 depth textures
   alternately every frame (`cand=1:13` `0x4afb3c64` + `cand=1:10` `0x4afacda4`); each
   flip captures into the *single* pool slot, and `1:10` was `engine_released` 35 s
   before the thrash was observed. The marker view binds that one slot, so its content
   alternates between two buffers (one released → plausibly static) — the visible
   "stuck" depth.

Run 1 had signature (1); the "depth stuck" run had signature (2).

**The `no-depth` transition in the thrash run was a marker-toggle artifact, not a depth
death.** `log_depth_state(use_depth && !marker_depth_mode())` logged the no-depth edge
whenever SHOWDEPTH went up regardless of publication state — confirmed on all three
runs (`showdepth=1` → no-depth edge 12 ms later; `showdepth=0` → capture-bound 7 ms
later with fresh depth, `stamp_age=Some(0)`). That run had **no** `publish none` line.
Fixed: call it only in normal mode, so the state log describes publication only.

### The registration gap (diagnosed, then repaired)

`DSV_VIEWS` (`depthsys.rs`, cap 64, FIFO eviction in `insert_view`) is the **only**
DSV→texture resolver the capture path has — `thunks.rs::dsv_texture` →
`depthsys.rs::dsv_view_texture`, with no `GetResource` fallback. Eviction is silent, and
the `note_bound_dsv` dedup arm (texture already a candidate) releases the ref and returns
**without re-recording the view**. Once a view is evicted — or created through a path the
create hook does not see — every later bind stays census-`unknown`, ring-`tex=0x0`, and
uncapturable (`snapshot_dsv`/`bind_snapshot` resolve null and `snapshot_tex` returns at
its null check). Captures stop, freshness expires, `publish none` → `no-depth`.

Proof, run 5: `[dsvviews] evict` fired during streaming churn (`store=65/64`, 51 evicts
in one 30 s window) including `addr=0x20685900 … released=false` — a view the engine was
**still using** when the cap evicted it. Every later bind of that DSV hit the dedup arm,
and the 30 s report closed the loop: `unknown=9623` and `dedup_view_miss=9623` — **every**
unknown bind was a registered texture behind a blind view. Run 3's census had already
killed the "discovery hole" hypothesis: across the whole 65 s dead window the reports read
`unknown=0`, so the engine binds *known* DSVs repeatedly without producing bind-change
captures (bind changes are the only capture trigger). Log proof of the eviction path:
**zero** `src=bind` lines and zero discovery-failure lines across runs 3–4;
`0x4288a800` has a first-patch `hook release dsv` install line (created through the hook,
view lost later). The census wording "discovery did not register it" was therefore a
misattribution in the eviction case — it registered, then lost the entry.

Two related non-findings worth keeping:

- **`cand=1:17` was never a stall.** It is 512x512, and the single capture mechanism is
  backbuffer-shape gated (`taa.rs::snapshot_tex`, `src == "om"` + `d.width == BACK_W`);
  publication requires `shaped_like_back`. Zero `[capture]` lines mention 1:17.
- **The run-4 freeze stayed unexplained — correlation only.** Depth died 22:45:47; by
  22:47:02 the game-published camera and decode/reject counters were frozen while Present
  spun (~10k/s) and the GPU idled (8%). Proxy audit found no blocking path: all
  registry/pool locks are render-thread-only, nothing held across an awaited GPU call,
  validation off, `thunk_present` passes the original `HRESULT` through, owned references
  pin ≤64 textures. Hypotheses, in weight order: game-internal hang (FC3's known old hang
  class); engine fallback after tearing down its own depth pool (all 20 candidates
  `engine_released=true` in that window); proxy-induced Present retry — unsupported but
  not excludable from logs, because Present hr was never logged then.

### Diagnostics added for this investigation

All observation-only, no selection input, no capture side effects, no GPU work; Rust
suite green at each step (82 → 83 tests).

- `[ddiag]` unknown/null-DSV census (`note_unknown_dsv`/`note_null_dsv`, called from
  `thunk_omset_rt`/`thunk_omset_rt_uav` *after* `note_bound_dsv` so a successful discovery
  is never counted): first 8 distinct unknown addresses with site and frame, a line at the
  16-address distinct cap, and a 30 s aggregate report (unknown/null/distinct/last
  address). Steady state ~1,800 unknown + ~170,000 null binds/30 s; one persistent
  unknown `0x23d61980` at ~60 binds/s, never registered (candidate resolve/post DSV).
- 24-entry bind-sequence ring + thrash detector: dumps (max 3/run) when the capture source
  changes 6 consecutive times with each change within 30 frames. It **misfired on menu
  buffers at frames 0–9** and burned the whole budget before the world existed — fixed by
  `THRASH_ARM_FRAME=240`.
- Death dump: the ring at the `publish none` transition (transition-gated via
  `log_selection_transition`'s new bool return, skipped for the empty startup case,
  budget 2/run). Ring entries render `cand=-` for view-map-known but registry-non-candidate
  DSVs — the "known binds that never capture" signal.
- `[dsvviews] evict` log + `VIEW_EVICT_TOTAL/INTERVAL`; `dedup view-miss` counter + capped
  log in the dedup arm (the repair-needed signal); capped zero-desc log; capped
  `[present] non-zero hr` log. The 30 s report now carries `evicts`/`dedup_view_miss`.
- **Repair:** re-record the view in the dedup arm. Run 7 proved the path live — 15 benign
  evicts (all `released=true`), **1 dedup miss, 1 repair**
  (`[dsvviews] repair re-recorded …`), depth held and captures flowing.

### Crash inventory: four events, three modules, varying depth state

| fault | module + offset | time | depth state |
| --- | --- | --- | --- |
| 1 | `d3d11.dll` (proxy, stripped) `0x48ba0` | 22:20:57 | n/a |
| 2 | `FC3_d3d11.dll` `0x201560` | 22:39:41 | post-death |
| 3 | `FC3_d3d11.dll` RVA `0x18a14ae` | 23:14:16 | post-death |
| 4 | `FC3_d3d11.dll` RVA `0x18a14ae` | 23:20:13 | **depth alive** |
| 5 | `MSVCR100.dll` `0x0` (`unlock+0x116`, bad write) | 23:23:45 | **depth alive** |

Run 8 crashed again at the dominant game offset with depth fully alive (`origin=published`,
`stamp_age=Some(0)`, `val=trusted`, frame counter advancing to 18961 one second before the
crash; zero `publish none`/`no-depth` lines; `unknown=0`, `repairs_total=2`). **The same
offset from two different depth states shows loss of depth publication is not required for
the crash.**

Full WER dump table (nine on disk, seven from the 22:20–23:37 session; trust the exception
record over WER's `!analyze` bucket, which is wrong here):

| dump | time | fault site | note |
| --- | --- | --- | --- |
| .21900 | 22:20 | proxy-era `d3d11+0x48ba0` | older proxy build; superseded |
| .21460 | 22:27 | `nvwgf2um`/`NvMemMapStorage` internal | NVIDIA driver crash, matches neither documented mode |
| .4524 | 22:39 | `FC3_d3d11+0x201560` (`mov ecx,[eax]`, eax=0) | different game site |
| .14964 | 23:14 | `FC3_d3d11` RVA `0x18a14ae` | post-death |
| .20464 | 23:20 | `FC3_d3d11` RVA `0x18a14ae` | depth alive |
| .21240 | 23:23 | `msvcr100!unlock+0x116` (bad write, game frames on stack) | depth alive |
| .11872 | 23:37 | `FC3_d3d11` RVA `0x18a14ae` | depth alive |

Two older dumps (05:12/05:15, `.31144`/`.28708`) fault inside the **system** d3d11 at
~`0x1b1795` via proxy `d3d11+0x44934` — an earlier proxy era, not this signature.

### Mechanism: a null staging index buffer

`c0000005` read from 0 at `FC3_d3d11!RunGame+0xe968e` (module RVA `0x18a14ae`),
instruction `mov ecx,[edi]` with `edi=0`. **All frames in `FC3_d3d11.dll`; no proxy
frames.** Disassembly and Ghidra resolve it to an index-buffer readback:

- The helper at RVA `0x18a1410` loads the primary `ID3D11Buffer*` from `[esi+0x08]`, calls
  `GetDesc` (x86 vtable offset `0x28`), and for a source whose usage differs from
  `D3D11_USAGE_IMMUTABLE` gets a device context from the renderer's D3D11 wrapper (global
  RVA `0x2829f68`, wrapper slot `+0x08`) and calls `CopyResource(staging, source)`
  (context slot `0xBC`). `CopyResource` returns void.
- At RVA `0x18a14ab` both branches load the staging pointer from `[esi+0x20]`; the next
  instruction faults loading its vtable for `GetDesc`. The helper would then get a context
  through wrapper slot `+0x0C` and call `Map(staging, 0, D3D11_MAP_READ, 0, &mapped)`
  (context slot `0x38`); the companion helper at RVA `0x18a1380` pairs it with `Unmap`
  (slot `0x3C`). Offsets checked against the Windows SDK `d3d11.h`.
- In x86 cdb, `.ecxr; dd esp+18 L6; dd ebp+8 L4` exposes the source `D3D11_BUFFER_DESC`.
  All three dumps: `ByteWidth` `0x1c60e` / `0x734a` / `0xd94a`, `Usage=1`
  (`D3D11_USAGE_IMMUTABLE`), `BindFlags=2` (`D3D11_BIND_INDEX_BUFFER`),
  CPUAccess/Misc/Stride all 0, last argument 1 (readback mode), `edi=0`. Usage 1 means the
  branch at RVA `0x18a1489` **skipped** `CopyResource`. First caller: return RVA
  `0x15966e0`, dispatching through wrapper vtable slot `+0x10`.
- The wrapper factory at RVA `0x1895b0` installs the vtable at RVA `0x1f668a4` and zeroes
  `+0x20`. The setup helper at RVA `0x18a1260` uses the wrapper's `+0x04` device getter and
  `ID3D11Device::CreateBuffer` (device slot `0x0C`) to fill `+0x08` with the primary index
  buffer. **Only setup flag `0x8` enables the second `CreateBuffer`** for `+0x20`, with
  `D3D11_USAGE_STAGING`, zero bind flags, `D3D11_CPU_ACCESS_READ`. Its failure path clears
  `+0x20` and returns **without propagating the HRESULT**; the readback then dereferences
  the field unchecked.

The proxy-free live trace confirms the chain end to end
(`logs/fc3-index-buffer-20261215-000419.log`):

| observation | wrapper | ByteWidth | flags / usage | result |
| --- | --- | --- | --- | --- |
| primary `CreateBuffer` returns | `0x109074d0` | `0x4e0c` (19,980 B) | setup flags `0x18` | `S_OK`, pointer `0x6cd6d524` |
| staging `CreateBuffer` returns | `0x109074d0` | `0x4e0c` | setup flags `0x18` | `E_OUTOFMEMORY` (`0x8007000e`), pointer zero |
| readback reaches RVA `0x18a14ab` | `0x109074d0` | `0x4e0c` | immutable, index bind | same primary pointer, null staging |
| second-chance AV | `0x109074d0` | | | read from 0 at RVA `0x18a14ae` |

6,335 staging creations were traced for immutable index buffers; **five returned
`E_OUTOFMEMORY`**, including the wrapper that later faulted (flag `0x8` set).

Not established: whether staging creation was skipped, failed, or the field changed later
in the un-traced dumps; the builder's flag/HRESULT for the faulting wrappers; which asset
owns the three differing buffer sizes. The reported association with the glider-exit prompt
remains unverified.

### Attribution: the proxy is not required to reproduce the fault

The three index-buffer dumps all list the game-directory `d3d11.dll` proxy, and their
stacks establish the fault site — but not whether mod activity contributed. The proxy
installs device hooks for textures and depth-stencil views and release hooks for textures
and DSVs; it **does not detour `ID3D11Device::CreateBuffer`**, and the fault precedes the
game's call to the hooked `Map`. No path from those hooks to the missing staging field was
found.

Two proxy-free controls settle it:

- **RTSS-off rerun (12-15)** reproduced the same access violation ~52 s after process
  start: Windows Application Error event 1000, record `10396`, PID `11972` (`0x2ec4`),
  exception `0xc0000005`, `FC3_d3d11.dll` fault RVA `0x18a14ae`. RTSS was closed and absent
  in checks before, during and after. `logs/fc3-proxy-free-rtss-off-event1000.xml`.
- An earlier proxy-free control (proxy DLL moved aside, no local DXGI DLL, RTSS loaded)
  **hung** instead: main thread in `WaitForSingleObject` from `FC3_d3d11+0x6ce49c`, thread
  in `RTSSHooks` present. `logs/fc3-proxy-free-hang-cdb.txt`,
  `evidence/depth_hunt/proxy_free_hang_scene.png`. Run 8's main thread was also waiting at
  that location while a different thread faulted, so the main-thread wait alone does not
  identify the hang, and the capture does not establish RTSS caused it.

**The hang and the access violation are real but distinct.** The hang's relationship to the
run-4 freeze, and RTSS's role in it, remain open.

### Root cause and the LAA fix

The installed 32-bit executable has PE Characteristics `0x0102` and lacks
`IMAGE_FILE_LARGE_ADDRESS_AWARE`, so Windows gives it a 2 GiB user address space. A stock
proxy-free trace sampled 1,981 MiB VA / 702 MiB private / 695 MiB resident 10 s before
exit — near the limit, though the free region sizes at the failure were not measured (the
address-space extension at the null readback could not map without `ntdll` symbols;
`logs/fc3-index-memory-20261215-000931.log`). The HRESULT alone does not say which resource
limit caused the allocation failure.

PCGamingWiki lists LAA as a workaround for Far Cry 3 crashes. Changing only that PE bit
(`0x0102` → `0x0122`) on a temporary copy of the launcher executable — proxy-free, system
D3D11, RTSS loaded, same save, no scripted movement — kept the window responsive through
**241 in-world seconds**, then the harness closed it deliberately. Peak VA 1,522 MiB; one
sample 715.3 MiB private / 697.2 MiB resident; `VirtualQueryEx` across the 4 GiB range found
~2,579 MiB free and a largest free range of ~2,015 MiB. `logs/fc3-laa-control.log`.

That control **passed with headroom but is not a permanent fix**: it did not exercise the
TAA proxy or a matched glider action. The test copy was removed, the stock executable's
SHA-256 was unchanged, and the original proxy was restored and verified by MD5. The user
applied the LAA patch to the installed exe.

The standalone LAA probe (PE flag `0x0020`; reserves without committing) shows why the
patch has to be on-disk. Its source `tools/probes/laa_probe.rs` is no longer in the tree —
only the compiled probes `tools/probes/laa_probe{,_ctrl,_ctrl_src,_laa}.exe` remain, and
they are untracked:

| probe configuration | live PE Characteristics | 16 MiB reservation at `0x90000000` |
| --- | --- | --- |
| non-LAA with `nopatch` | `0x0102` | Failed |
| non-LAA with the in-memory write | `0x0122` | Failed |
| on-disk LAA with `nopatch` | `0x0122` | Succeeded |

Marking the mapped header LAA does **not** expand the address space after launch. The
on-disk control can reserve above 2 GiB, but a single 2 GiB reservation can still fail
there if no contiguous free region is large enough.

### Runs 9–10 (2026-12-15, post-LAA): depth alive end-to-end

**Run 9** (`-Showdepth 1 -Crashlog 1`, validation off): zero `[dgate]` recovery; captures
trickling (~1 per 130–240 frames) from **rotating** sources (`cand=1:3` → `1:8` → `1:7`,
all `engine_released=true`, `first=0 last=0`); `full_fresh=false` throughout; the SHOWDEPTH
frame was **pure white** (`evidence/depth_hunt/run9_showdepth_current.png`). Census clean
(`unknown=0`, `evicts=0`, `dedup_view_miss=0`) — the registration repair held; this was
not the run-4 gap.

**Run 10** (`-Showdepth 1 -Validate 1`): captures run **every frame** from a single source
(`cand=1:18`, `0x7d0abca4`), `origin=capture_full`, `full_fresh=true`, resolve
`depth=true`, and the marker shows real content — palm silhouettes + terrain
(`evidence/depth_hunt/run10_validate_showdepth.png`). Live contract S says the captured
content is a **written depth field, not a clear value**: `[vslot]` fingerprints
`distinct:16384` (histogram cap) / `dominant:~19.8k` of ~57.6k samples ≈ 66% off-mode, far
past `DEPTH_MIN_DISTINCT=32` / `OFF_MODE_FLOOR=0.02`; contract C `mismatches=0/57600`.
Publications supersede per frame (`[vslot] baseline reset … previous publication
superseded`).

Findings:

- The stage-6 caveat "FC3's captured depth content is a uniform field" is **stale for this
  build**. Run 9's white frame was the marker binding a capture whose source DSV held no
  written depth at that moment — **source rotation, not the registration gap.**
- All 20 candidates report `first=0 last=0` (no bind ever recorded through the hook's view
  path) yet captures and validated publications flow ⇒ the capture path depends only on
  registry membership, not bind bookkeeping.
- The churn test that motivated these runs passed: no evicts, no dedup misses, stable
  publication.

### Still open

- Which engine path designates the geometry-writing DSV, and why it rotates in some runs
  (run 9) and stays stable in others (run 10).
- Why the engine binds an `engine_released` texture every frame during two-source thrash.
- The run-4 freeze, and the proxy-free hang's relationship to it.