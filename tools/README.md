# tools/ — layout and conventions

Everything that drives the mod lives here, grouped by purpose. Canonical entry
points (see `AGENTS.md` for the rules around them):

| Task | Command |
| --- | --- |
| Build + deploy the proxy | `pwsh -NoProfile -File tools/build/build.ps1` (`-DeployGame`, `-NoClean`, `-Diagnostic`) |
| Test suite (rust / smoke / live) | `pwsh -NoProfile -File tools/build/run_tests.ps1` |
| Launch the game | `pwsh -NoProfile -File tools/build/launch_game.ps1` |
| Drive / inspect the game | `./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py <cmd> <pid>` |

## Directory map

| Directory | What it holds |
| --- | --- |
| `ctl/` | The game-control harness: `fc3_ctl.py` (state + input; the one entry point per AGENTS.md) and `fc3_state.py` (out-of-process state reader it imports). Commands, exit codes and the timing model: `docs/CONTROL_HARNESS.md`. |
| `build/` | `build.ps1`, `run_tests.ps1`, `launch_game.ps1`. |
| `scripts/` | Ops helpers: `capture.ps1` (screenshot), `crashlog.ps1` (crash-log tails), `whatsat.ps1` (pixel probe). |
| `input/` | Shared-section config/capture automation (`cfg_set.py`, `cfg_knobs.py`, `cfg_showdepth.py`, `cap_rect.py`, `ctrl.py`, `ctrl_sweep.py`, `si_click.py`, `stability.py`, `vtslot.py`, `vtslot_ctx.py`). |
| `probes/` | Measurement probes run against a live process (`fps_probe.py`, `cam_probe.py`, `look_around.py`, `jitter_check.py`), the DPI-verification scripts, and `v11_getters/` (a C++ probe + its runner). |
| `analysis/` | Offline log/image analysis (`analyze_log*.py`, `check_vp*.py`, `taa_sim.py`, `taa_diag.py`, `hist_reason.py`, …). |
| `shaderc/` | `fc3-shaderc`, the offline HLSL → DXBC compiler (workspace member; its lib is `#[path]`-included by the root `build.rs`). **Builds for x86_64 only** — its `.cargo/config.toml` overrides the repo-root i686 default when building from that directory (see Conventions). |
| `probe_bins/` | The standalone 32-bit Rust probe binaries (`smoketest`, `sc_matrix`, `loadtest`, `dxgitest`, `cc_test`, `cc_test2`) — workspace member `fc3-tools`. |
| `smoketest/` | Canonical deploy + smoke-run location: the deployed `d3d11.dll` and `smoketest.exe` land here (build artifacts, gitignored; see its README). |
| `object_profiles/` | Traced object draw-range rules (`.rules`) for the object-vector experiment. |
| `research/` | PE/Ghidra helpers (distinct from the repo-root `research/`, which is the archive of superseded code). |

## Conventions

- **Probe binaries are built from their own directory.** `probe_bins/.cargo/config.toml`
  pins `-C target-feature=+crt-static` for `i686-pc-windows-msvc`, and cargo config applies
  per cwd — so build from `tools/probe_bins/` (as `run_tests.ps1` does), not from the repo root.
- **The repo root defaults cargo to `i686-pc-windows-msvc`** (`.cargo/config.toml`): the
  shipped proxy and probes are 32-bit, so bare `cargo build`/`check`/`test` cannot produce a
  64-bit artifact the game would refuse to load. `build.ps1` keeps its explicit `--target`
  and its clean/deploy/md5 enforcement, which the config does not replace.
- **The shader compiler stays x86_64.** `tools/shaderc/.cargo/config.toml` overrides the root
  default for builds run from that directory; from the root pass
  `--target x86_64-pc-windows-msvc` explicitly (as `run_tests.ps1` does). The x86 stdcall ABI
  of the D3D compiler exports makes a 32-bit harness a stack-corruption risk
  (`tools/shaderc/src/lib.rs` "WHY A 64-BIT HOST"); DXBC bytecode is arch-neutral, and the
  build-script path that produces the shipped blobs is always host-compiled.
- **Shader sources live in the crate** (`src/shaders/*.hlsl`); **bytecode is a build
  artifact.** The root `build.rs` compiles them into `OUT_DIR/shaders/` on every build;
  `.cso` blobs are never committed. A clean build (`build.ps1`, default) is the rule —
  see AGENTS.md.
- **Python runs under the harness venv:** `./harness/.venv/Scripts/python.exe`, scripts run
  by path. Screen-coordinate tools must keep their DPI-awareness initialization
  (`tools/probes/verify_dpi_init.py` checks the set; see `docs/DPI_AWARENESS_FIXES.md`).
- **One-offs get archived, not left here.** Superseded input scripts, Ghidra one-offs and
  broken probes go to the repo-root `research/` (inventory in `research/README.md`), which
  keeps the record without cluttering the active tree.
- **Shared-section ABI is a contract.** Offsets/flags in `input/` scripts are pinned from
  the Rust side by `tests/contracts.rs`; changing one side breaks the other silently.
