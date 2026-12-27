> **Archived 2026-12-27.** Player notes folded verbatim into [RELEASE.md](../RELEASE.md).

# Far Cry 3 TAA 1.0 release notes

Adaptive Motion Grid adds temporal anti-aliasing to Far Cry 3 in DirectX 11 mode. It smooths edges when the camera settles and uses a motion-aware resolve during turns. The game draws its HUD after the resolve, so the minimap and text stay sharp on the verified gameplay paths. The mod adapts to whatever resolution the game runs at; validation covered 1280x720 and 2560x1440, and no resolution-specific issues have been observed.

## Install or remove

Follow the [install guide](../README.md#installing) for the Large Address Aware setup. Copy the release `d3d11.dll` into the game's `bin` folder and launch the DirectX 11 version. When upgrading from an earlier version of this mod, replace its `d3d11.dll` and remove its old `dxgi.dll` if present. To uninstall, remove the mod's `d3d11.dll` from `bin`.

## In-game controls

- **F10** opens the settings. Adaptive Motion Grid with Rook jitter is the default.
- **Prefer motion clarity** prioritizes clarity during movement and reduces the extra smoothing on settled edges. Select **Off** to turn TAA off; this also stops projection jitter.
- **Protect weapon and arms** is enabled by default. Native motion blur starts off. The **Post FX** tab can restore the game's motion blur setting and control Gameplay and Cinematic Depth of Field independently.

## Known limitations

- The weapon and arm mask reduces trails on opaque foreground geometry. Transparent reflex-sight glass can still leave a trail on a weapon swap. The experimental glass fix is still capture-only.
- Animated foliage and independently moving objects can still shimmer or leave trails. Per-object motion vectors are experimental and opt-in.

## Comparison captures

- [720p roof edge with the camera settled](../evidence/fc3_daylight_720/adaptive-roof/comparison.png)
- [1440p HUD with Gameplay Depth of Field on and off](../evidence/fc3_dof_boundary_1440/verify/comparison.png)
