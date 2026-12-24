# FC3 TAA 1.0 release plan

**Draft.** Update each checkbox with a result and evidence link when it closes. Keep technical investigations in [Current issues](CURRENT-ISSUES.md) and [Motion vectors](MOTION_VECTOR.md).

## Proposed 1.0 scope

Ship adaptive Motion Grid with Rook jitter, the weapon and arm mask and sky accumulation on, and native motion blur off by default. Offer **Adaptive**, **Prefer motion clarity**, and **Off** as the main TAA choices. Keep live Post FX controls in their own pane. Keep experimental resolves and tuning knobs accessible to developers while giving players a clear indication whenever an exposed control is unavailable in the selected mode.

## Already verified

- [x] At 720p, the roof-edge capture shows that Rook phases change rasterized coverage. Adaptive Motion Grid smooths the settled edge and the outdoor start/stop pan recovers after a forced missed pre-HUD resolve. [Measurements](CURRENT-ISSUES.md#measurement-record)
- [x] At 1440p, Motion Grid resolves before the HUD with Gameplay DoF on and off. The forced primary miss exercised the first-HUD fallback. [Boundary status](CURRENT-ISSUES.md#7-the-pre-hud-boundary-depends-on-a-shader-signature)
- [x] At 1440p, the default foreground mask eliminates the arm and weapon trails from the tested swap. The rectangular-glass capture prototype also clears its visible trail. [Weapon and glass evidence](MOTION_VECTOR.md#10-reflex-sight-coverage-and-history-rejection)
- [x] Native object vectors work on the Amanaki fan and profiled Rakyat. The opt-in matcher found previously unprofiled Gaztown mesh draws and accepted their history in all 180 paired frames. [Automatic matching evidence](MOTION_VECTOR.md#automatic-npc-matching)

## Before cutting a release candidate

- [ ] **Make the defaults easy to use.** Give Adaptive, Prefer motion clarity, and Off clear names in the HUD. Verify that each switches live, that Off stops jitter as well as resolve, and that returning to Adaptive rebuilds history cleanly. Identify which advanced knobs should remain available and explain any mode-specific controls. Keep the existing weapon-mask control until we decide its release behavior.
- [ ] **Close the HUD and missing-depth gaps for supported gameplay.** Reuse the 720p outdoor pan and 1440p DoF on/off scenes. Check that the HUD stays sharp and that missing depth or a missed world-composite signature recovers without sustained shaking or stale history. Record any reproducible both-boundaries miss and fix it or document the affected configuration before tagging. [Pre-HUD boundary and recovery](CURRENT-ISSUES.md#7-the-pre-hud-boundary-depends-on-a-shader-signature)
- [x] **Set the 1.0 scope for rectangular reflex-sight glass.** Keep the weapon and arm mask enabled by default and leave glass protection capture-only. The 1440p swap shows the prototype clears the visible trail, but it uses 225 MiB for HDR copies and skips temporal smoothing through the current glass. Residual glass trails are listed in the player-facing notes. [Prototype and tradeoffs](MOTION_VECTOR.md#10-reflex-sight-coverage-and-history-rejection)
- [ ] **Confirm the artifact players will install.** Clean-build the 32-bit `d3d11.dll`, run the Rust and D3D11 smoke suites, and test a clean install, upgrade and uninstall on the documented DX11 setup. Verify the Large Address Aware install guidance against a modded campaign session and record which launchers and resolutions the candidate was actually tested on. [Install and build instructions](../README.md#installing)
- [x] **Draft the release notes.** The [player-facing draft](RELEASE-NOTES-1.0.md) covers controls, installation and removal, current limitations, and saved 720p and 1440p comparisons.
- [ ] **Finalize the notes and package the selected build.** Verify the control names, limitations and supported setup against the selected candidate. Include the comparison images with the public notes and record the tested commit and DLL checksum with the release artifact before tagging.

## Track separately

- **Live reflex-sight protection.** Prototype a compact draw-based mask. Rerun the 1440p weapon swap and an aim-and-pan across foliage or a fence. Compare the trail, shimmer through the glass, and a world region outside it. Check GPU memory and frame time before enabling it by default.
- **Automatic NPC vectors.** Keep opt-in. The next test is two similarly dressed NPCs in one view, with a full walk and a change in mesh detail as one moves farther away. Save a same-frame 1440p A/B and verify the match stays with the correct character. Expand materials and other objects only as evidence warrants. [Motion-vector backlog](MOTION_VECTOR.md#automatic-npc-matching)
- **Broader testing.** Pause/resume, loading, resolution changes and frame-cost investigation remain on the deferred list. Capture a reproducible issue if one turns up during candidate testing.
- **Experiment backlog.** Keep deeper jitter coverage, custom jitter patterns and the image-based motion estimator in the technical notes. The eight-frame static history trial was removed after no visible gain, and eligible sky history already accumulates by default. [Closed leads](CURRENT-ISSUES.md#closed-leads--do-not-redo)

## Future ideas after 1.0

- [ ] **DLSS Super Resolution.** The installed FC3 executable is x86. NVIDIA exposes DX11 NGX APIs and ships an x64 runtime for this PC, which cannot load inside FC3. A candidate live prototype would run NGX in a separate x64 DX11 process and test a shared-texture round trip on the same GPU. This path has yet to run in FC3. [NVIDIA NGX header](https://github.com/NVIDIA/DLSS/blob/main/include/nvsdk_ngx.h) · [NVIDIA SDK binaries](https://github.com/NVIDIA/DLSS/tree/main/lib) · [Windows process interoperability](https://learn.microsoft.com/en-us/windows/win32/winprog64/process-interoperability)
- [ ] **FSR 3.1 first for offline testing, FSR 4 on supported Radeon hardware.** Run the published FSR 3.1 DX12 sample on RTX 30 and feed it captured FC3 inputs in a standalone test. The SDK targets DX12 and Vulkan. A live path from FC3 would need cross-API GPU resource sharing or a custom DX11 shader and backend port. AMD's official FSR 4 ML upscaler targets supported Radeon hardware. [FSR 3.1 hardware support](https://gpuopen.com/learn/amd_fsr_3_1_release/) · [FSR 3.1 sample](https://gpuopen.com/manuals/fidelityfx_sdk/samples/super-resolution/) · [FSR 4 requirements](https://gpuopen.com/manuals/fsr_sdk/techniques/super-resolution-ml/)
- [ ] **Define a shared upscaling test.** Reuse the mod's pre-HUD color capture, depth, camera matrices and raster jitter. Start with camera-derived motion in a static scene, then cover independently moving objects. The fan and NPC replays only cover selected draws. For a live performance test, verify that FC3 can render the world at reduced resolution while the HUD and output stay native. Compare to native 1440p Motion Grid on the same static edge, camera pan, and weapon swap. Leave frame generation for a separate experiment. [Motion-vector inputs and limits](MOTION_VECTOR.md#8-native-inputs-captured-at-25601440)
