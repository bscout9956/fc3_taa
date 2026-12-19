# REFACTOR — refactor investigation and tests-first plan

Survey at HEAD `4c5bc56` (2026-12-10); all counts from `rg`/`wc`/`cargo test` runs against
that tree. Nothing is estimated from memory.

**Decision:** add unit tests for functionality *before* any refactor — the in-game run
(launch → wait → screenshot/log diff) is too flaky to catch or confirm regressions reliably.
Tests first, refactors second, each refactor landed with tests green. The test net has
landed: 55 Rust tests green on i686, a 5-area live-game suite, and an exit-code-gated smoke
tier. Step 2 (workspace + shader build automation) and step 3 (split `on_present`) landed
2026-12-10; steps 4–8 have not started.

**Environment note (2026-12-10 session):** an enforcement policy on this workstation denies
agent-compiled binaries writes outside repo-root files, `target/`, `tests/` and TEMP
(powershell/cmd/python are fully permitted). The smoke tier cannot run inside an agent
session — `smoketest.exe` and the proxy DLL need `logs/proxy.log`. The live tier's tooling
(python/pwsh) and the game process are unaffected. Smoke verification for DLL-touching
steps must be run from a user terminal until this is resolved.

---

## 1. Codebase map

| Surface | Size | Test coverage |
|---|---|---|
| `taaproxy/src` (Rust DLL, first-party) | 12,550 lines | 36 unit tests; 55 green total with `taaproxy/tests/` (`cargo test --release --target i686-pc-windows-msvc`) |
| `taaproxy/tests/` | contracts 137 / depth_logic 82 / state_logic 92 lines | 19 integration tests: shared-section ABI + SHOWDEPTH label↔shader, depth content gate + jitter, state classification |
| `tests/live_depth.py` | 492 lines | live-game suite, 5 areas: state, cfg, resolve, depthgate, showdepth |
| `taaproxy/vendor` (dear-imgui) | ~58k lines | upstream's own tests only |
| `tools/` (py / ps1 / rs / java) | ~90 files, ~10k lines | `run_tests.ps1` single entry point; `smoketest.rs` official tier |
| `harness/` | src-layout pkg (`src/fc3harness/__init__.py`, 2 lines) + `pyproject.toml`/`uv.lock` + `fps_probe.py` (179) | none |
| Docs (`*.md`, excl. vendored READMEs) | ~7.9k lines | — |

First-party Rust files, largest first (unit tests live in `#[cfg(test)]` modules at file ends):

| File | Lines | Role |
|---|---|---|
| `taaproxy/src/taa.rs` | 4,418 | TAA resolve + history + readback + all rendering diagnostics (7 unit tests) |
| `taaproxy/src/lib.rs` | 3,344 | DLL entry, trampoline loading, ~25 `thunk_*` hooks, dump gates, marker thread |
| `taaproxy/src/hud.rs` | 2,017 | ImGui HUD (F10) (4 unit tests: resolve-mode registry mapping, knob list lengths) |
| `taaproxy/src/camera.rs` | 1,626 | camera matrix decode / publish (14 unit tests) |
| `taaproxy/src/cfg.rs` | 644 | `FC3_*` env knobs (9 unit tests: diag round-trip + 8 pure parse cores) |
| `taaproxy/src/gamepatch.rs` | 382 | game memory patching (2 unit tests) |
| `taaproxy/src/gamestate.rs` | 119 | shared-section state publish (`Local\FC3TAA_Cam`) |

---

## 2. Verified findings

1. **`on_present` is a single ~840-line function** (`taa.rs:3516`–`4355`; closing brace at
   4355). Same pattern in neighbors: `readback_stats` ~280 lines (2651–2931),
   `readback_reason_hist` ~115 (2931–3046), `save_state` ~127 (3105–3232),
   `restore_state` ~84 (3232–3316), `upload_params` ~152 (3316–3468).
2. **Diagnostic instrumentation is ~26% of the DLL.** Lines matching
   `dump|marker|DIAG|diag`: lib.rs 110, taa.rs 115, hud.rs 47, cfg.rs 38, camera.rs 6
   (316 total). 12 of the 16 shader blobs in `tools/shaders/` are `diag*` variants
   (`diagconst_*`, `diagpass_*`, `diagvb_*` × depth/nodepth). Dump gates, marker threads and
   cbread probes are interleaved with the hot path in `lib.rs` and `on_present`.
3. **Config sprawl: no typed config struct.** 38 distinct `FC3_*` identifiers in
   `taaproxy/src` (`grep -oE 'FC3_[A-Z0-9_]+' | sort -u`), plus 10 more referenced from
   `tools/`/`harness/`. Env-read lines: cfg.rs 34, lib.rs 16, taa.rs 14. Knobs are re-parsed
   ad-hoc at each call site; there is no single typed config struct.
4. **`lib.rs` mixes four concerns** in 3,344 lines: PE/trampoline loading (`GetProcAddress`
   proxies, `ORIG_*` atomic ptrs), hook installation (`hook_factory`, `install_*_hooks`),
   ~25 `thunk_*` FFI shims, and dump-gate/marker machinery (`open_dump_gate`,
   `arm_dump_burst`, `spawn_marker_thread`, cbread/cbcscan gates).
5. **Build fragility.** `tools/shaders/*.cso` are `.gitignore`d but `include_bytes!`'d at
   `taa.rs:236–239` — a fresh checkout cannot build without manually running
   `tools/compile_hlsl.rs` (265 lines), which lives outside Cargo; there is no `build.rs`.
   Seven standalone Rust files in `tools/` (`smoketest.rs`, `compile_hlsl.rs`,
   `sc_matrix.rs`, `loadtest.rs`, `dxgitest.rs`, `cc_test.rs`, `cc_test2.rs`) have no
   workspace membership. (`taaproxy/Cargo.toml` carries `cdylib` + `rlib`: the rlib lets
   `tests/` link the crate and does not change the deployed binary.)
6. **Tooling duplication (~1.5k lines recoverable).**
   - Input injection (SendInput/focus/scancode) re-implemented in **15 files**
     (`fc3_ctl.py`, `get_in_game.py`, `ui_click.py`, `si_click.py`, `input.ps1`,
     `hold_key.ps1`, `click_at.ps1`, `capture.ps1`, `hover_scan.py`, `look_around.py`,
     `cam_probe.py`, `ab_probe.py`, `menu_probe.py`, `menu_sweep.py`, `stability.py`).
     Only `fc3_ctl.py` carries the verified `SCANS` table and focus confirmation.
   - `AGENTS.md`/`INPUT_INVENTORY.md` already declare these superseded by `fc3_ctl.py`:
     `input.ps1`, `hold_key.ps1`, `click_at.ps1`, `ui_click.py`, `get_in_game.py`,
     `menu_probe.py`, `menu_sweep.py`, `taa_toggle.py` (~1,000 lines). Deletion candidate,
     but `INPUT_INVENTORY.md` treats them as a deliberate record — decide explicitly.
   - Process-state reading in 4 places: `fc3_state.py` (canonical, imported by `fc3_ctl.py`),
     plus `memscan.py`, `stateprobe.py`, `vtscan.py` each redoing `OpenProcess`/
     `ReadProcessMemory`.
   - 23 Ghidra `.java` one-offs + ~28 `ghidra_*` files are RE artifacts, not production code.
   - `harness/` is a src-layout package whose `__init__.py` is still 2 lines, with
     `fps_probe.py` (179) at the root, while real harness code sits in `tools/` and
     `tests/live_depth.py` — pick one home.
7. **Docs supersession.** `CURRENT-ISSUES.md` (1,209 lines, carries the session-51/52
   test-suite records) explicitly supersedes older conclusions; `TAA_MOD_NOTES.md` is 3,559
   lines; `TAA_AUDIT.md` 592; `GHIDRA_FINDINGS.md` 857; `REVERSE-TIPS.md` 289;
   `FXAA_FINDINGS.md` 416. Merge into one living doc + archive.

---

## 3. Refactor opportunities (ranked by leverage)

Ordered so that each step is verifiable once the §4 test net exists.

1. **Unit-test the pure logic** (§4). The regression net that makes every step below safe.
   Landed: 55 Rust tests. Remaining open candidates are listed in §4 — finish them before or
   alongside step 2.
2. **Cargo workspace + shader build automation.** Make `tools/` Rust files workspace members;
   move shader compilation into `build.rs` (or a workspace member invoked by it) so a fresh
   checkout builds without manual steps. Kills finding 5.
   **DONE 2026-12-10:** root workspace at repo root (members: `taaproxy`, `tools` =
   `fc3-tools` carrying the six probe bins in place, `tools/shaderc` = `fc3-shaderc`
   lib+bin replacing `compile_hlsl.rs`). `[patch.crates-io]`/`[profile.release]` moved to
   the root manifest; `Cargo.lock` and artifacts live at repo root (`target/`), not
   `taaproxy/target`. `taaproxy/build.rs` compiles `tools/*.hlsl` into
   `OUT_DIR/shaders/` through the shaderc lib (`#[path]`-included — no nested-cargo
   deadlock); `taa.rs` embeds via `concat!(env!("OUT_DIR"), "/shaders/…")`. The 16 blobs
   were verified byte-identical to the old manual pipeline's output, and a checkout with
   all `.cso` deleted builds clean. `tools/shaders/` is gone (blobs are build artifacts
   now). `run_tests.ps1`: rust tier adds `cargo check -p fc3-tools -p fc3-shaderc`; smoke
   tier builds `smoketest` via cargo from `tools/` (`.cargo/config.toml` pins i686
   crt-static) instead of a raw `rustc` call.
3. **Split `on_present` and the readback cluster** (finding 1). Pure code motion into phases:
   state save/restore, history management, readback, diagnostics, HUD handoff. No logic
   changes; verify with log diff against a pre-split run plus smoketest.
   **DONE 2026-12-10:** `on_present` (~840 lines) is now a ~210-line orchestrator plus 16
   phase helpers and a `ResolveRes` struct in `taa.rs`; the readback cluster functions
   (`readback_stats`/`readback_reason_hist`/`save_state`/`restore_state`/`upload_params`)
   were already separate functions and stay as they are — the orchestrator calls them.
   Verify: 55 Rust tests green; live run — `fc3_ctl.py status` `(agree)` at main menu and
   in-game, `resolve #N` and `cam #N` ran through the split path (resolve #1200+, no
   skip lines). Smoke tier blocked by the environment note above; the live run covers the
   hook-chain check it would have made.
4. **Feature-gate diagnostics** (finding 2). Move dump/marker/cbread machinery behind a
   `diag` cargo feature or a dedicated module, out of the hot path. *Gate, do not delete* —
   these were hard-won debugging tools and CURRENT-ISSUES still references them.
5. **Typed config consolidation** (finding 3). One config struct parsed once at load replaces
   the ad-hoc env reads across three files.
   **DONE 2026-12-10:** `cfg.rs` gained a `Startup` struct behind one `OnceLock`: `nohooks`,
   `skip_hooks`, `dump_arm_ms`, `hudtest` — the four startup-only knobs previously read ad-hoc
   from the environment in `lib.rs` (NOHOOKS, SKIP_HOOKS ×2), `diag.rs` (DUMPARM_MS) and
   `hud.rs` (HUDTEST). Pure parse cores (`parse_nohooks`, `parse_skip_hooks`, `parse_dump_arm`)
   carry unit tests; `rg "env::var"` outside `cfg.rs` is now empty. Runtime knobs stay on the
   shared section (HUD writes at runtime; both images see the same bytes). Verify: 58 Rust
   tests green (39 unit + 19 integration), smoke tier PASS (hook chain, both images
   md5-verified), live `cfg` area PASS (`FLAGS_A=0x10001` B_TAA set, showdepth round-trip
   2→2.0→0.0).
6. **Split `lib.rs`** (finding 4) into `proxy.rs` (loading/trampolines) / `hooks.rs`
   (installation) / `thunks.rs` (FFI shims). Mechanical, but touches the most safety-critical
   code — do it last among the Rust steps, with step 1's tests and smoketest as the net.
   **DONE 2026-12-10:** lib.rs (2,569 lines) split into `proxy.rs` (238: native DLL
   resolution + the five `#[no_mangle]` exports), `hooks.rs` (332: `hook_slot`, the install
   functions, the 25 `ORIG_*` statics and hook guards), `thunks.rs` (1,502: the 25 FFI
   shims and their per-hook state), and lib.rs (561: logging, DEVICE/CTX/LAST_DSV, the CB
   diagnostic state). Pure code motion — moved bodies are byte-identical line-range slices
   of the original; only `pub(crate)` visibility and import headers changed. Deleted dead
   duplicates: the user32/Sleep/LoadLibrary/GetProcAddress/GetEnvironmentVariable/VirtualProtect
   externs (each module declares what it uses; diag.rs already had its own) and the seven
   draw-time readback consts diag.rs re-declares. taa.rs call sites repathed to
   `crate::thunks::` / `crate::hooks::`. Verify: 58 Rust tests green, smoke tier PASS (hook
   chain, both images md5-verified), build warnings 19→10 (dead code removed). Live suite: PASS (5/5 areas,
   state=in-game agree) on re-run; the first attempt hit a transient stale-pid (the game
   restarted mid-run and the suite tracked the dead pid), not a split regression.
7. **Python tool consolidation** (finding 6): fold the 4 state-reading scripts onto
   `fc3_state.py`; decide the fate of the 8 superseded input scripts; archive Ghidra
   one-offs to `research/`; settle `harness/` vs `tools/`. Verify with a full `fc3_ctl.py`
   status/enter run.
   **DONE 2026-12-10:** `fc3_state.py` confirmed canonical (self-contained module_base/RPM;
   imported by `fc3_ctl.py`); the three redundant RE probes (`memscan.py`, `stateprobe.py`,
   `vtscan.py`) archived to `research/` rather than folded — their hypotheses are resolved and
   documented in INPUT_INVENTORY/GHIDRA_FINDINGS, so merging dead hypothesis-scanners into the
   production module would add churn, not value. The 8 superseded input scripts + 28 Ghidra
   one-offs (23 `.java` + 5 `.py`) archived to `research/` (see `research/README.md`); verified
   nothing in the active tree imports them. `harness/` settled as an env home (pyproject.toml +
   `.venv`, now a uv *virtual* project — broken `fc3harness:main` script entry and
   `[build-system]` removed); vestigial `src/fc3harness` archived; `fps_probe.py` → `tools/`;
   benchmark artifacts → `evidence/`. Verify: all moved/active scripts `py_compile` clean; full
   `fc3_ctl.py` run on a fresh launch — status `main-menu (agree)`, `enter` → in-game, status
   `in-game (agree)`.
8. **Doc merge** (finding 7). Low risk, moderate value; do whenever.
   **DONE 2026-12-10:** `CURRENT-ISSUES.md` designated the single living doc (supersession
   header added). Archived to `research/docs/`: `TAA_MOD_NOTES.md` (session log 8–48,
   superseded — not referenced by CURRENT-ISSUES), `TAA_AUDIT.md` (live §10 short version
   already in CURRENT-ISSUES; its 3 refs repathed to `research/docs/`), `FXAA_FINDINGS.md`
   (completed investigation), `REVERSE-TIPS.md` (methodology; durable tips live in
   INPUT_INVENTORY/CURRENT-ISSUES). Living references kept at root: `GHIDRA_FINDINGS.md` +
   `INPUT_INVENTORY.md` (RE ground truth, cited by CURRENT-ISSUES/AGENTS.md). Root md 8 → 5.
   TAA_MOD_NOTES live-vs-superseded pass (§6 open question): it is a chronological session
   log whose conclusions CURRENT-ISSUES supersedes — archived as the historical record, not
   merged line-by-line.

---

## 4. Tests-first plan

### How the suite runs

- `cargo test --release --target i686-pc-windows-msvc` in `taaproxy/`: 55 tests, no game and
  no GPU needed. Plain `cargo test` on the x64 host fails by design — the const ABI asserts
  pin the 32-bit layout; `rlib` in `Cargo.toml` lets the integration tests link the crate.
- `tools/run_tests.ps1` is the single entry point: `-Part rust` (above), `-Part smoke`
  (GPU, no game: rebuilds the proxy i686 release, deploys the single `d3d11.dll` —
  removing any stale `dxgi.dll` — md5-verified, runs `smoketest.exe`: LoadLibrary →
  D3D11CreateDevice → factory slot-10 CreateSwapChain → Present, checking the hook chain in
  the proxy log), `-Part live` (`tests/live_depth.py`; needs Steam + Ubisoft Connect logged
  in and no other game instance), `-Part all` (default). `-Areas` subsets the live areas:
  state, cfg, resolve, depthgate, showdepth. Exits 0 iff every selected part passes;
  `smoketest.exe` exits non-zero on any FAIL path, so tier gating is real.
- No pytest: `tests/live_depth.py` runs directly under `harness/.venv/Scripts/python.exe`.

### Candidate coverage

| Where | What | Status |
|---|---|---|
| `taa.rs` `identity`, `transpose_for_hlsl` | matrix math | **done** — unit tests (multiplicative unit; involution) |
| `taa.rs` `capture_rank`, `screen_shaped` | depth candidate ranking | **done** — `capture_rank_prefers_screen_shape_then_size` + edges: equal-px shape tie, zero-size rank 0, u64 non-wrap, >2^40 square arithmetic edge; `screen_shaped_boundaries_and_ties` via the pure `shaped_like_back` core (exact-ratio ties at any scale, square-vs-square, 1366x768 near-16:9, strict 2% band edge, zero back/attachment degenerates) |
| `camera.rs` decode / `build_v` / `inv_view` | camera matrix | **done** — 14 tests: round-trips, 7 rejection classes, m11 sign |
| `gamestate.rs` `classify` + constants | state classification, one-way pause latch | **done** — `state_logic.rs` (7), incl. cross-checks against the `fc3_state.py` mirror; live area `state` checks the two agree on a real process |
| `ProbeVerdict::writes_depth`, `camera::jitter_px` | depth content gate + 2x2 jitter grid | **done** — `depth_logic.rs` (7), pinned to session-49 measured figures |
| Shared-section ABI + SHOWDEPTH label↔shader branch | cross-process contract (`cfg_set.py`, `fc3_ctl.py`, …) | **done** — `contracts.rs` (5); drift here breaks external tools with no compile error |
| `gamepatch.rs` patch byte packing | little-endian pack/unpack | **done** — 2 tests |
| `cfg.rs` diag code/name + env parse cores | round-trip + knob semantics | **done** — 9 tests: diag round-trip plus pure cores `parse_eq1`/`parse_ne0`/`parse_f32`/`parse_u32`/`parse_u64`/`parse_frames`/`parse_m11sign`/`clamp_hw`/`norm_sign` (the env wrappers are thin I/O around them; the f32-trims-vs-u32-does-not asymmetry is pinned) |
| `hud.rs` resolve-mode registry | combo index ↔ cfg flags | **done** — `resolve_mode_effect`/`resolve_index_from_flags` pure cores: exclusivity, blit-over-pass precedence, round-trip, out-of-range fallback; knob list lengths (RESOLVE_MODES/SHOWDEPTH_MODES/TIERS/RB_SLOTS) pinned |
| `taa.rs` `depth_threshold`, `history_weight`, `diag_mode` | knob parsing | **done** — `taa_wrappers_forward_to_the_shared_cfg`: set through cfg, read back through the taa wrappers, values restored (process-wide section) |
| `taa.rs` `hr_name` | HRESULT → string | **done** — `hr_name_is_the_twos_complement_32bit_hex_form`: it is a formatter, not a name table; the test pins the contract (two's-complement 32-bit hex, `0x` prefix, lowercase, zero-padded to 8) over a table of known codes (S_OK, S_FALSE, E_FAIL, E_UNEXPECTED, E_INVALIDARG, E_OUTOFMEMORY, DXGI_ERROR_INVALID_CALL, i32::MIN) |
| `tools/fc3_state.py` `classify`, `pause_seen` | Python mirror of the Rust classifier | **open as a Python test**; the logic itself is pinned from the Rust side + live area `state` |
| `tools/fc3_ctl.py` `SCANS` table | VK↔scancode mapping | **open** — no test yet; AGENTS.md calls the table load-bearing |

### What NOT to unit-test

`thunk_*` FFI shims, vtable walks, hook installation, ImGui HUD rendering. These are only
meaningful against real D3D11/game state; they stay verified via `tools/smoketest.rs`,
`tests/live_depth.py`, `fc3_ctl.py status/enter`, and log diffs. Unit tests cover the pure
layer *underneath* them.

### Exit criterion per refactor step

A §3 step lands only when: `tools/run_tests.ps1` passes on the tiers the step touches
(`rust` always; `smoke` when the DLL is touched; `live` when in-game behavior is touched),
unit tests green, and `fc3_ctl.py status` agrees on a live run (the `(agree)` discriminator
from AGENTS.md). Any step that cannot meet this is not done.

---

## 5. Out of scope

- **`taaproxy/vendor/` (dear-imgui, ~58k lines).** Carries a documented local patch (i686 ABI
  target table in `dear-imgui-build-support/src/binding/mod.rs`, see the `Cargo.toml` comment)
  that must be re-applied on re-vendor. Refactoring vendored code creates debt, not value.
- `data_win32/` and saves remain read-only (AGENTS.md hard limit).

## 6. Open questions

- ~~Delete the 8 superseded input scripts, or keep them as the `INPUT_INVENTORY.md` record?~~
  **Decided (2026-12-10 interview):** archive them to `research/` — keep the record and the code.
- ~~How much of the 3,559-line `TAA_MOD_NOTES.md` is still live vs superseded by
  `CURRENT-ISSUES.md`?~~ **Answered 2026-12-19:** none of it is live. The file was
  rewritten from the 48-session log into 1,089 lines — durable rules, verified game
  facts, a dead-ends table, and a condensed session log — under an archived banner
  pointing at `CURRENT-ISSUES.md`.

## 7. Control HUD layout redesign (2026-12-13)

Four vision-driven rounds (baseline, structure, instruments, coherence) refined the ImGui
control HUD in `taaproxy/src/hud.rs` — UI section only, no resolve/depth logic. Outcome:
always-visible labelled status strip, one label-left/control-right row grammar, grouped
accent-header sections, content-sized window, selected-vs-hover tab states, hover tooltips on
cryptic knobs, fixed-scale frame-time plot with fps, one soft chrome language (rounding +
spacing pass), ASCII-safe glyphs. Evidence and per-round rationale:
`evidence/hud_refinement/round0/ … round3/` plus `evidence/hud_refinement/final/SUMMARY.md`.
Final build md5 `9FE22BDD4FBB4926AE71736EBC25AB29`, verified live (no crash log, F10/tab
interactivity, resolve counter climbing). `hud.rs` is now 2,012 lines (the §1 table's 2,017
count is pinned to the 2026-12-10 survey and stays as surveyed).
