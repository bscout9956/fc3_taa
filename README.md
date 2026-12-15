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
pwsh -NoProfile -File tools/build.ps1 -DeployGame
```

That builds the mod and copies `d3d11.dll` into the game's `bin` folder
automatically (the game must be closed). Without `-DeployGame` it builds into
the local `smoketest_bin` folder instead. For faster iteration between changes:

```powershell
pwsh -NoProfile -File tools/build.ps1 -NoClean
```

The build is always a clean release build, and it refuses to report success if
the deployed file ended up identical to the previous one — a stale binary means
your test run proved nothing.

## Repository layout

- `taaproxy/` — the mod itself, written in Rust.
- `tools/` — build script, game launcher, and a small automation harness used
  to drive the game for testing (`fc3_ctl.py`), plus purpose subfolders:
  `probes/` (capture/measurement probes), `analysis/` (log and image analysis),
  `input/` (input/cfg automation), `research/` (PE/Ghidra helpers).
- `docs/` — technical notes from the reverse-engineering work (see "More detail").
- `harness/` — the Python environment the tooling scripts run in.
- `research/` — reverse-engineering notes and legacy Ghidra scripts.
- `logs/` and `evidence/` — runtime logs and saved screenshots from testing
  (`evidence/INDEX.md` indexes the saved artifacts).

## More detail

- `AGENTS.md` — development rules and notes on the mod's internals.
- `docs/GHIDRA_FINDINGS.md`, `docs/REFACTOR.md`, `docs/CURRENT-ISSUES.md` — deeper
  technical notes from the reverse-engineering work.
