# TAA Mod for Far Cry 3

A mod that adds temporal anti-aliasing (TAA) to Far Cry 3. The game's built-in
anti-aliasing is weak by modern standards, leaving edges shimmering and
crawling — especially in motion. This mod replaces it with TAA, which
averages each frame with previous frames to produce a much cleaner, more
stable image.

It also captures the game's depth buffer, which is used internally to keep the
anti-aliasing stable and is available for debugging.

## Installing

**Requirement on 64-bit Windows:** Enable Large Address Aware (LAA) on the
game's `bin/farcry3_d3d11.exe` before launching the mod. Back up the executable,
then apply the [Large Address Aware workaround](https://www.pcgamingwiki.com/wiki/Far_Cry_3).
This gives the 32-bit game up to 4 GiB of virtual address space and helps prevent
the index-buffer allocation crash seen near the stock 2 GiB limit.

1. Build or download the mod (see [Building from source](#building-from-source)).
2. Copy the resulting `d3d11.dll` into the game's `bin` folder
   (`<Steam>\steamapps\common\Far Cry 3\bin`).
3. Launch Far Cry 3 in DirectX 11 mode.

The mod ships as a single file named `d3d11.dll`. The game loads it instead of
the system's DirectX library, and it passes everything through while adding the
mod on top. If you have an older copy of the mod installed, replace it — and
make sure no leftover `dxgi.dll` remains in that folder, as it would break the
mod.

Uninstalling is just deleting `d3d11.dll` from the game's `bin` folder.

## Building from source

You need the Rust toolchain with the 32-bit Windows target
(`i686-pc-windows-msvc`) and PowerShell. From the repo root:

```powershell
pwsh -NoProfile -File tools/build/build.ps1 -DeployGame
```

That builds the mod and copies `d3d11.dll` into the game's `bin` folder
automatically (the game must be closed). Without `-DeployGame` it builds into
the local `tools/smoketest` folder instead. For faster iteration between changes:

```powershell
pwsh -NoProfile -File tools/build/build.ps1 -NoClean
```

The build is always a clean release build, and it refuses to report success if
the deployed file ended up identical to the previous one — a stale binary means
your test run proved nothing.

## Experimental fixed-grid resolve

Build and deploy the proxy, then launch through the project script with `-FixedGrid`.

```powershell
pwsh -NoProfile -File tools/build/build.ps1 -DeployGame
pwsh -NoProfile -File tools/build/launch_game.ps1 -FixedGrid
```

This opt-in mode is intended for stationary scenes with the rook jitter pattern and an
SDR UNORM back buffer. It averages four consecutive raw phases in linear light at
identical texel coordinates. The normal resolve handles the warm-up and history resets.
The camera guard covers changes in pose, projection and frame continuity. Moving
objects and the game UI still share the accumulated buffer. Launch without
`-FixedGrid` to use the normal resolve. See the [measurement record](docs/CURRENT-ISSUES.md#measurement-record)
and `evidence/fc3_fixed_grid_720/README.md`.

Use `-MotionGrid` in place of `-FixedGrid` to try the camera-motion experiment.
It reprojects three consecutive raw color frames onto a stable output grid
and checks each bilinear tap against its own frame's depth in view-space units.
It uses matching, freshly captured full-size scene depth. The normal resolve
handles history warm-up, camera cuts, and unavailable or mismatched depth.
Scene geometry can be reprojected through camera turns. The resolve runs after
FC3 composites the world and before it draws the minimap and other HUD elements.
Independently moving objects still lack per-object motion vectors; an opt-in estimator
(`-MotionVec`, `FC3_TAA_MOTIONVEC=1`) exists but is inert outside scenes with moving
geometry — see [docs/archive/MOTION_VECTOR.md](docs/archive/MOTION_VECTOR.md). See the
[measurement record](docs/CURRENT-ISSUES.md#measurement-record) and
`evidence/fc3_pre_ui_720/README.md`.

## Repository layout

- The repo root **is** the mod itself — the Rust crate `taamod`: `src/`
  (including `src/shaders/`, the HLSL sources compiled into the DLL at build
  time), `tests/`, `vendor/` (vendored Dear ImGui), `build.rs`, `Cargo.toml`.
- `tools/` — everything that drives the mod, grouped by purpose:
  `build/` (build/test/launch scripts), `ctl/` (the game-control harness,
  `fc3_ctl.py` + `fc3_state.py`), `scripts/` (capture/crashlog/whatsat helpers),
  `probes/` (capture/measurement probes), `analysis/` (log and image analysis),
  `input/` (input/cfg automation), `smoketest/` (canonical deploy + smoke-run
  location), `research/` (PE/Ghidra helpers), `shaderc/` (offline HLSL
  compiler), `probe_bins/` (the standalone 32-bit Rust probe binaries). See
  `tools/README.md`.
- `docs/` — living technical notes from the reverse-engineering work (see "More detail").
- `harness/` — the Python environment the tooling scripts run in.
- `research/` — archive of superseded scripts and RE artifacts (historical notes
  were removed 2026-12-26; they remain in git history).
- `logs/` and `evidence/` — runtime logs and saved screenshots from testing
  (`evidence/INDEX.md` indexes the saved artifacts).

## More detail

- [TAA plan](docs/TAA_PLAN.md) — direction, principles, trick ledger, milestones and work items.
- [Release doc](docs/RELEASE.md) — 1.0 target, readiness checklist and player notes (changelog opens at 1.0.1).
- `AGENTS.md` — development rules and notes on the mod's internals.
- `docs/archive/GHIDRA_FINDINGS.md`, `docs/CURRENT-ISSUES.md` — deeper
  technical notes from the reverse-engineering work.
