# FC3 TAA release

Single release doc. **No changelog until 1.0.1** — when that tag lands, a `## Changelog` section opens here and stays.

## 1.0 target

Scope = [TAA_PLAN.md](TAA_PLAN.md) §6 (work items) and §7 (milestones). Direction verdicts 2026-12-27: standard TAA skeleton plus motion sources parsed from the game; Motion Grid derivation and edge coverage are tricks behind flags (plan §5 ledger). Player-facing scope carried from the archived release plan: Halton jitter with the fallback resolve (Motion Grid repeat requires Rook), weapon/arm mask and sky accumulation on, native motion blur off by default; player choices **Adaptive / Prefer motion clarity / Off**; advanced knobs stay developer-accessible with a DIM notice whenever an exposed control is unavailable in the selected mode.

## Readiness checklist

State as of 2026-12-27, distilled from [archive/RELEASE-1.0.md](archive/RELEASE-1.0.md) (full text kept there).

Verified:

- [x] HUD mode names (Adaptive / Prefer motion clarity / Off) validated live at 2560×1440; each radio flips state in the proxy log; Off stops projection jitter; returning to Adaptive rebuilds history cleanly. [Evidence](../evidence/fc3_hud_modes/README.md)
- [x] Weapon-mask release behavior and DIM notice verified live on a clean build. [Evidence](../evidence/fc3_weapon_notice_1225/README.md)
- [x] Pre-HUD boundary and recovery re-verified at 720p outdoor pan and 1440p DoF on/off; forced misses recover same-frame or safely (single warn, jitter suspended, history invalidated). The one both-boundaries miss in forced mode 1 is documented with a repro recipe in [CURRENT-ISSUES §7](CURRENT-ISSUES.md). [Evidence](../evidence/fc3_hud_depth_1225/README.md)
- [x] Reflex-sight glass scope set: weapon/arm mask on by default, glass protection capture-only (225 MiB paired-HDR trade-off recorded).
- [x] Artifact confirmed: clean 32-bit `d3d11.dll`, Rust suite (92 tests) and D3D11 smoke suite passed, install/upgrade/uninstall verified at file level, LAA bit set and modded-campaign session stable, launcher/resolution record (Steam + Ubisoft Connect, DX11; 1920×1080, 1280×720 and 2560×1440 tested). [Evidence](../evidence/fc3_install_1225/README.md)
- [x] Release notes drafted (player notes below).

Open:

- [ ] Finalize the notes and package the selected build: remaining control-name / limitation / setup checks against the selected candidate, and the tested commit + DLL checksum. The only recorded md5 (`6eda9213…`) came from uncommitted changes and cannot be the release artifact; the build is byte-non-deterministic (shader `.cso` regenerated each build), so the checksum is per-build.

Tracked separately (re-scoped in plan §6): live reflex-sight protection; automatic NPC vectors (now a runtime HUD/console toggle — `autonpc` / AA page; material and object expansion is plan §4); broader testing (pause/resume, loading, resolution changes, frame cost); experiment backlog (deeper jitter coverage, custom jitter patterns, image-based motion estimator).

Post-1.0 ideas (carried from the archive): DLSS Super Resolution (blocked by the x86 executable; candidate is a separate x64 DX11 process with shared-texture round trip), FSR 3.1 offline first then FSR 4 on supported Radeon hardware, and a shared upscaling test reusing the mod's pre-HUD color/depth/camera/jitter captures.

## Player notes

Adapted from [archive/RELEASE-NOTES-1.0.md](archive/RELEASE-NOTES-1.0.md), with current defaults.

The mod adds temporal anti-aliasing to Far Cry 3 in DirectX 11 mode. Halton jitter uses the fallback resolve by default; selecting Rook allows the adaptive Motion Grid repeat path when its other gates are met. The game draws its HUD after the resolve, so the minimap and text stay sharp on the verified gameplay paths. The mod adapts to whatever resolution the game runs at; validation covered 1280x720 and 2560x1440, and no resolution-specific issues have been observed.

### Install or remove

Follow the [install guide](../README.md#installing) for the Large Address Aware setup. Copy the release `d3d11.dll` into the game's `bin` folder and launch the DirectX 11 version. When upgrading from an earlier version of this mod, replace its `d3d11.dll` and remove its old `dxgi.dll` if present. To uninstall, remove the mod's `d3d11.dll` from `bin`.

### In-game controls

- **Home** opens the settings. Halton jitter is the default; the adaptive Motion Grid repeat path requires Rook.
- **Prefer motion clarity** prioritizes clarity during movement and reduces the extra smoothing on settled edges. Select **Off** to turn TAA off; this also stops projection jitter.
- **Protect weapon and arms** is enabled by default. Native motion blur starts off. **Post FX** can restore the game's motion blur setting and control gameplay and cinematic depth of field independently.
- **Diagnostics** contains the motion and depth views. **Performance** controls the frame-time window. **Advanced** contains history tuning, camera, cursor, logging, and startup settings.

### Known limitations

- The weapon and arm mask reduces trails on opaque foreground geometry. Transparent reflex-sight glass can still leave a trail on a weapon swap. The experimental glass fix is still capture-only.
- Animated foliage and independently moving objects can still shimmer or leave trails. Per-object motion vectors are experimental and opt-in.

### Comparison captures

- [720p roof edge with the camera settled](../evidence/fc3_daylight_720/adaptive-roof/comparison.png)
- [1440p HUD with Gameplay Depth of Field on and off](../evidence/fc3_dof_boundary_1440/verify/comparison.png)

## Changelog

Pending — opens at 1.0.1.
