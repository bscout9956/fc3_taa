# Internals

Distilled engine/proxy facts that current work depends on. Every section links to its full source in `docs/archive/` (originals kept verbatim; links *inside* archived docs use their pre-consolidation `docs/` paths and are left as written).

## Binary and engine surface

- The entire game is `FC3_d3d11.dll`: `farcry3_d3d11.exe` imports exactly one function, `RunGame(HINSTANCE, LPCSTR)`. [archive/GHIDRA_FINDINGS.md §0](archive/GHIDRA_FINDINGS.md)
- The engine calls D3D11 through register-indirect calls, so vtable hooks see ~zero draws; OMSetRT ordering/chaining, chained dual-observer and hidden-device retests are closed leads. [archive/GHIDRA_FINDINGS.md](archive/GHIDRA_FINDINGS.md) · closed leads in [CURRENT-ISSUES.md](CURRENT-ISSUES.md)
- No named velocity render target exists in the DLL string table; the named previous-view inputs (`PreviousViewMatrix`, `PreviousViewProjectionMatrix`) belong to the motion-blur post effect and cover camera motion only. Unnamed resources are not ruled out but no hook-visible lead exists. [archive/MOTION_VECTOR.md §1](archive/MOTION_VECTOR.md)
- `FCXConsole` is a game mode (`GameModesConfig.xml`), not a retail SP console: the in-game backtick console is inert on retail SP and the Lua `DoConsoleCommand` native is stubbed. Hidden launch parameters and console commands are inventoried in the ops manual. [archive/FCXCONSOLE.md](archive/FCXCONSOLE.md) · [OPS.md](OPS.md)

## Camera, jitter, and the map/unmap hot path

- Camera decode and jitter patching live in `src/camera.rs`: jitter is added to the projection upstream (stage 2b) and unbaked in the shader via `gJitterCur`/`gJitterPrev`; a jitter-signature counter verifies each patch lands on a real camera buffer.
- `thunk_map` records every mapped resource (15k–80k maps/s); `thunk_unmap` decodes and jitter-patches resources ≥ 624 B while the mapping is still live. The VirtualQuery optimization design for the ~16% `region_readable()` cost is archived. [archive/UNMAP_VQ_OPT.md](archive/UNMAP_VQ_OPT.md)

## Depth system (sole authority)

- Pipeline: `CandidateRegistry` → `CaptureManager` → `DepthSelector` → `PublishedDepthSlot` → `read_published` (`src/depth/depthsys.rs`). Migration stages 0–7 landed 2026-12-14; the legacy tracker path and the `FC3_TAA_DEPTHSEL` switch were deleted at stage 7. [archive/depth_architecture_review/REDESIGN_SPEC.md](archive/depth_architecture_review/REDESIGN_SPEC.md) · [archive/depth_architecture_review/STAGE7_REPORT.md](archive/depth_architecture_review/STAGE7_REPORT.md)
- Per-capture validation is off by default; `FC3_TAA_VALIDATE=1` arms it at ~+32% frame time at 1440p from mandatory validation copies.
- Outdoor scenes read depth `1.0` everywhere, which disables depth rejection and any outdoor object-motion measurement — the prerequisite blocker for the motion-source probes in [TAA_PLAN.md §3](TAA_PLAN.md). [archive/MOTION_VECTOR.md §5](archive/MOTION_VECTOR.md)

## Motion vectors and resolve

- The resolve reprojects every history slot through *that slot's own* view-projection and depth-checks each tap: exact for static geometry. The only error class a motion vector can fix is independent object motion — foliage in wind, fan blades, animals, vehicles. [archive/MOTION_VECTOR.md §2](archive/MOTION_VECTOR.md)
- The opt-in per-pixel estimator (object motion vectors, 7×7 search window by default, 49 taps) ships off by default; it is a trick behind a flag per [TAA_PLAN.md §5](TAA_PLAN.md). Runtime toggle: HUD **Diagnostics → Object motion vectors** (search radius adjustable beside it) or console `motionvec`; `FC3_TAA_MOTIONVEC`/`FC3_TAA_MVRAD` seed it at startup.
- Per-draw capture works: the Amanaki fan's moving blades were isolated to one indexed draw (756) with constant-buffer slots 0–3 identified and vertex code captured directly at the draw via the `trace-geometry`/`trace-vertex` probes. [archive/MOTION_VECTOR.md §11](archive/MOTION_VECTOR.md)
- NPC automatic matching identifies draws by verified shader/material hashes (`src/vectors/object_vector_rules.rs`): SKIN and SKIN_VARIANT use per-object offsets, CLOTH does not. It is a runtime toggle — HUD **Anti-aliasing → Auto NPC vectors** or console `autonpc` (`FC3_TAA_AUTO_NPC_VECTORS=1` seeds it at startup) — and stays off while a fan/object rule profile is selected. Foliage-wind and NPC/object candidate recording is unconditional (shader bytecode is only capturable at CreateShader time), so the vector hooks install and candidate shaders record on every run; the runtime flags decide whether replay is armed.
- Reflex-sight glass protection is capture-only (225 MiB paired HDR at 1440p); a live version needs a compact mask. [archive/MOTION_VECTOR.md §10](archive/MOTION_VECTOR.md)

## Proxy surfaces and shared state

- Shared sections: `Local\FC3TAA_Cfg` (feature flags, read every frame so toggles land next present) and `Local\FC3TAA_Cam` (state at offset 132, pause latch at 136).
- Backtick console: off by default (`FC3_TAA_CONSOLE=1` or launcher `-Console`), shares the Home HUD's single ImGui session as a separate window, and bridges to the engine's console command manager. [archive/CONSOLE.md](archive/CONSOLE.md)
- **Diagnostics → Motion debug view** shows vector direction and magnitude, source, or history use. For ring-based resolves, the vector view represents the newest history slot, while History reports whether any slot contributed. Colors are written to a second render target alongside the normal resolve. The normal color still feeds history, and the game draws its HUD over the displayed view. Source colors depend on the active resolve and launch flags. `-ViewmodelProbe` can show weapon and arm vectors at 1440p without starting a capture. These probe vectors are display-only. [Source view](../evidence/fc3_motion_hud/motion-source.png) · [History view](../evidence/fc3_motion_hud/motion-history.png)
- The frame-time window samples the latest 240 Present intervals, including while the settings are closed. It shows current, mean, 95th-percentile and peak frame times, mean FPS, and the 16.67 ms line for 60 FPS. Home, backtick, and F9 use silent proxy hotkeys. [Frame-time graph](../evidence/fc3_motion_hud/frame-time-graph.png)
- The Home HUD uses persistent TAA, render-size, and depth readouts above independently scrolling settings pages. **Anti-aliasing** contains presets, sampling, sharpening, and the runtime foliage-wind and auto-NPC vector toggles. **Post FX** owns the live effect overrides, including FXAA. **Diagnostics** adds the object-motion-vector enable + radius and the static-edge / motion-edge / depth-validation / sample-validation trials. **Advanced** holds resolve tuning (including sky-onto-geometry) and instrumentation controls. [1440p settings pages](../evidence/fc3_hud_refresh/settings-pages.png)
- Logging: `logs/proxy.log` through an async batched writer thread with 16 MB rotation (`.1`–`.4`); the crash trace is gated by `FC3_TAA_CRASHLOG=1` into `logs/crash.log`.
