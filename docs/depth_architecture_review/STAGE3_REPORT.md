# Stage 3 report — candidate identities and ownership (REDESIGN_SPEC Rev. 4.3, §7)

Date: 2026-12-14. Checkpoint base: `c72ae24` (stage-2). Build: `tools/build.ps1 -DeployGame`
(clean, i686 release) — BUILD OK; deployed `d3d11.dll` md5
`752E953EB7ADE6AF7E34B3635A6EACED`, differs from the previous deployed build
(`A6DDADE3ED25DAF93023C6B674B74D2F`); single DLL in the game bin, no stale `dxgi.dll`.
Code touched: `taaproxy/src/{depthsys,taa,thunks,hooks}.rs` only.

## 1. Removal inventory (what was deleted)

| Removed | Was | Replaced by |
|---|---|---|
| `DEPTH_SEEN`, `DEPTH_SEEN_CAP`, `DepthCand`, `DEPTH_ALL`, `DEPTH_ALL_CAP`, `DEPTH_REG_DRAIN_LOGGED` (taa.rs) | pointer-keyed depth-candidate statics with wipe-by-cap drain | `depthsys::CandidateRegistry` (owned references, `CandidateId` identities, policy eviction); a comment at the old site points at the registry |
| `DSV_TEX`, `SRV_TEX` raw-pointer maps (thunks.rs) | raw DSV/SRV → texture pointer maps | owned-reference view maps `DSV_VIEWS`/`SRV_VIEWS` in depthsys (`DsvView`/`SrvView` hold AddRef'd `SyncPtr`s); `note_dsv_tex`/`note_srv_tex`/`dsv_texture`/`srv_texture` are now forwarders |
| depth-path wipe-by-cap usages | `DEPTH_ALL` drain / `DEPTH_SEEN` clear at cap | per-entry FIFO eviction inside the registry; eviction issues fresh identities (recycled addresses never inherit an old identity) |
| synchronous verdict/probe machinery | (already gone at stage 2) | unchanged; stage 3 restores none of it |

**`cap_clear`/`cap_clear_set` interpretation (deviation, explicit).** The goal's end-state
line names lib.rs:354/360 for deletion, but the spec carries both a DELETE row for
`cap_clear`/`cap_clear_set` and a KEEP row for the "pointer-map cap machinery (RES_MAP_CAP
etc.) … depth registries no longer feed it". Resolution: the generic functions stay as
infrastructure for the non-depth pointer maps they serve (camera.rs census/decode maps,
Unmap-path maps), and every depth-side feed of them is gone with the statics above. The
depth registry now bounds itself by per-entry eviction instead of wipe-by-cap, so the
failure mode `cap_clear` exists for (unbounded pointer churn) cannot reach it.

## 2. Conformance per spec section

| Spec item | Status |
|---|---|
| §7 stage-3 row: `CandidateId`, registry with owned refs + generation epochs | Implemented: `CandidateId { device_id, generation }`, monotonic per-device generation issued at registration (`next_generation_for_ctx`/`_dev`, fallback device 0 with a warned one-shot); registry stores the only long-lived COM reference per candidate |
| §1.3/§4.2: addresses are handles, never keys; recycled address gets fresh identity | Implemented: map key is the address, identity is `(device_id, generation)`; dedup on address updates stamps and returns the *existing* id; eviction frees the slot and the next registration of that address takes a new generation (unit-tested: `eviction_is_policy_not_wipe_and_frees_a_slot_for_fresh_identity`) |
| §4.2: Release-hook observations are soft state only | Implemented: `note_candidate_release` sets `engine_released` (rate-limited log, "soft state only; the registry reference is retained"); never evicts, retires, or changes identity (unit-tested: `soft_release_state_never_evicts`). Release hooks (`thunk_release_tex`/`_dsv`) hook unconditionally now, not behind the crashlog gate |
| §4.2: retirement only by policy eviction or device teardown | Implemented: eviction at `CANDIDATES` cap 64 retires the least-recently-observed entry and releases its reference (`[mdcapall]` log, rate-limited); no other retirement path exists |
| §2.3/§3.1: view maps owned | Implemented: `DSV_VIEWS`/`SRV_VIEWS` store AddRef'd texture references with per-entry FIFO eviction (caps 64/512); lookups return references the registry keeps alive; view Release is a soft flag (`note_view_release`) |
| Binding-driven registration (user decision 2026-12-14) | Implemented in `thunk_omset_rt` AND `thunk_omset_rt_uav`: non-null DSV → `GetResource` (vtable slot 7) → `TempRef` guard → QI `ID3D11Texture2D` → `GetDesc` → eligibility (`bind & BIND_DEPTH_STENCIL` or depth family 44..=50) → register with `Origin::Bind`. Temporary references released on every path (guard + explicit `release` on dedup/poison/ineligible). CreateTexture2D registration (`register_from_create`, also wired into the reshade-rewrite branch that FC3's depth descriptors actually traverse) stays the auxiliary path |
| §2.1 observation rows (`snapshot_dsv`/`bind_snapshot` entry moments) | Unchanged this stage — they remain the stage-4 observation layer; stage 3 adds no acquisition machinery |
| Protected regions | `RESOLVE_OM_ACTIVE` guard and the thunks.rs:539-591 issuance ordering untouched: the omset additions are observation-only lines before the original call; `git diff` contains zero hunks touching `RESOLVE_OM_ACTIVE` |
| CaptureRecord source pinning (§4.2) | Not applicable in stages 2–5 (no `CaptureRecord` yet — carried from STAGE2_REPORT); the registry's owned reference plays the pinning role for candidates |

## 3. Verification (green on this code)

- `cargo test -p taaproxy --target i686-pc-windows-msvc`: **62 passed, 0 failed**
  (49 lib incl. 5 new `depthsys::tests`: dedup-keeps-identity, eviction-is-policy +
  fresh-identity-on-recycle, generations-monotonic-per-device + fallback, soft-release-
  never-evicts, view-store per-entry cap; plus contracts 4, depth_logic 2, state_logic 7).
- Clippy parity vs `c72ae24` (stash-based diff, same counting method): **573 baseline /
  573 current** — no new warnings. Three warnings introduced during development were
  fixed before measurement (`trivially_copy_pass_by_ref` on `Origin::name`,
  `uninlined_format_args` in `fallback_generation`, one `doc_missing_backticks`). The
  stage-2 report's "572" used a different counting method; the stash diff is authoritative.
- `tools/run_tests.ps1 -Part rust`: SUITE PASSED (cargo test 62 + tools type-check).
- `tools/run_tests.ps1 -Part smoke`: SMOKE TEST PASS (proxy load/forward/hook chain).
- Stale-artifact rules: single `d3d11.dll` deployed, md5-differs verified, no `dxgi.dll`
  in the game bin before or after the run.

## 4. In-game smoke runs (`tools/launch_game.ps1` + `tools/fc3_ctl.py`)

Protocol per `evidence/stage0_reference/README.md`; artifacts under
`evidence/stage3_reference/`. Launches were delayed ~10 min by a stuck Ubisoft Connect
password prompt (user resolved it); both runs then behaved normally.

**Run A (default config).** In-world dwell ~9.5 min, present #54000+.
- Registry: **20 candidates**, stable from tick1800 through tick54000 (`[candump]`),
  20 `[depthcand] … src=create` registrations, **zero evictions** (`[mdcapall]` = 0).
- Soft release observed live: `engine_released cand=1:9 / 1:10 … soft state only; the
  registry reference is retained (§4.2)` — replaced textures keep their identity and
  reference instead of being wiped.
- Cross-check vs the tracker: `SELECTED depth 2b23d264` and `SELECTED depth 401533e4`
  (2560x1440, origfmt 44) are both registered candidates (`cand=1:13`, `cand=1:19`),
  i.e. the registry holds the depth attachment the game demonstrably uses.
- Frame-time, like-for-like with the stage-2 reference (first 41 windows ≤ present
  12600, same 300-present metric): **median 8.39 ms, p90 9.15, max 23.17** (the max is
  the world-load spike at present #7500; stage-2's max window was 29.31). Reference:
  median 8.57 / p90 10.25 / max 29.31. **PASS — no ~200 ms spike signature.**
- Full-run statistics (163 windows): median 12.49 ms. A sustained step 8.36 → ~12.5 ms
  begins at present ~15900 (ts 1797265806507) and holds to present #54000. Attribution:
  game-side, not proxy work — the step coincides with post-intro scene progression and
  the post-login Ubisoft overlay being active; the registry adds no per-frame path that
  fires in both regimes (bind observations were already flowing from frame 7090 per the
  tracker's `binds=` counts, and registry operations are event-driven: 20 inserts and
  ~8 release observations for the whole run), and the stage-2 reference run ended at
  present ~12600, before the step. Recorded as an observation; the like-for-like
  comparison above is the acceptance number.
- No new crash classes: no `logs/crash.log`, no WER entries, game closed cleanly
  (`taskkill /IM farcry3_d3d11.exe /F`).

**Run C (`-Showdepth 2`).** In-world dwell ~60 s.
- **The capture mechanism retrieves a registered depth resource**: `[capture] frame=18053
  copy (source change) src=0x41376ba4 -> slot dst=0x2352e7e4 srv=0x2070884c 2560x1440` —
  the captured source is exactly tracker `SELECTED depth 41376ba4` and registry
  `cand=1:18` (2560x1440, fmt 44); `[mdbind] … origin=capture_full cap=0x2070884c
  full_fresh=true depsrv=0x41b4cc0c`. Stage 2's run C had zero `[capture]` lines and
  `full_fresh=false` throughout; the stage-3 registry gate (`is_depth_candidate` →
  `depthsys::is_candidate`) lets the marker-mode capture fire.
- Visual validation (AGENTS.md rule): `runC_showdepth.png` shows the green field with
  magenta geometry specks — the frozen stage-0 reference view — where stage 2's run C
  was a solid magenta field. Screenshot saved under `evidence/stage3_reference/`.
- Registry: 20 candidates stable (tick18000 dump); no evictions.
- Game closed cleanly after the run.

## 5. Binding-driven registration: observed behavior in FC3 (deviation, explicit)

The binding path is implemented, wired into both OM thunks, and unit-tested, but it
produced **zero new `src=bind` registrations** in either run. The cause is not a broken
hook: the reshade tracker's `SELECTED … binds=2..11` counts prove non-null depth-stencil
DSV bindings do flow through `thunk_omset_rt` (`on_bind` only counts binds whose DSV
resolves to a known depth-stencil resource). Those textures are, however, already
registered by the time the bind arrives, because the create path discovers every
single-sample depth-stencil descriptor — the root cause found during this stage: the
reshade `rewrite_texture_desc` branch in `thunk_create_texture2d` intercepted FC3's depth
descriptors and returned before the `BIND_DEPTH_STENCIL` → `note_depth_texture` call,
which is why stages 0–2 logged zero `[depthcand]` lines. The fix wires
`register_from_create` into that branch, so the auxiliary path now does the discovery
work; the bind path's dedup arm is silent by design and refreshes stamps on existing
entries instead of minting identities.

This inverts the premise of the 2026-12-14 user decision (binding-driven as primary,
because create was believed never to see FC3's depth textures): after the root-cause fix,
create sees them. The mechanism itself is exactly as decided — dedup by identity, correct
temporary-reference handling, no dangling pointers — and it remains the safety net that
would register any depth texture the create hook misses. Flagged here rather than
silently accepted; no scope was widened and no stage-4+ machinery was added.

## 6. Status of the proof items

1. Clean build + deploy: **PASS** (md5 differs, single DLL, no stale dxgi.dll).
2. `cargo test` green + clippy parity: **PASS** (62/62; 573 = 573).
3. `run_tests.ps1 -Part rust` / `-Part smoke`: **PASS** (SUITE PASSED both).
4. In-game smoke run with nonzero registry entries, frame-time no worse than reference,
   evidence saved, game closed: **PASS** (run A numbers in §4; evidence under
   `evidence/stage3_reference/`).
5. Spec-conformance review: **this document**.

Stage-3 acceptance per §7 ("no stale-verdict inheritance observable in `[depthcand]`/
registry dumps; no new crash classes"): verdicts do not exist in stages 2–5 (deleted at
stage 2), so stale-verdict inheritance is structurally unobservable; the registry dumps
carry identity/generation instead, and no new crash classes appeared (F13 watchlist
clean).

## 7. Evidence

`evidence/stage3_reference/`: `proxy_runA_frametime.log` (run-A process segment incl.
full-run history), `tags_runA_frametime.log`, `runA_scene.png`,
`proxy_runC_showdepth.log`, `tags_runC_showdepth.log`, `runC_showdepth.png`.
Run-C log starts at the run's `taaproxy loaded` banner (log rotation dropped the
pre-rotation history of earlier processes; run A's segment is retained in full).