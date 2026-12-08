# GHIDRA_FINDINGS — targeted RE of FC3_d3d11.dll (camera CB, jitter, depth)

Started 2026-12-08. Scope and method per CURRENT-ISSUES.md §7: answer Q1–Q4,
structural analysis only (imports → xrefs → callers), no signature hunting, no
full-Dunia reconstruction. Verified vs. inferred is marked per finding.

Modules analyzed: `FC3_d3d11.dll` (40,869,416 B, i386, imagebase 0x10000000,
`.text` 0x1000..0x1bdf1c1 ≈ 29 MB). Ghidra 12.2 headless, project
`C:\vibedev\ghidra_fc3\fc3`. Analysis completed 2026-12-08 (~32 min, 6 cores);
phases E/F re-run against the saved program with `-noanalysis` (~12 s each).

> **Address correction (verified):** the earlier raw string scan reported **file
> offsets** as if they were RVAs. `.rdata` has `rva = file_offset + 0x1a00`
> (rawptr 0x1bdf600 → vaddr 0x1be1000), so every address in the first draft of
> this file was 0x1a00 too low. `tools/fix_rva.py` re-derives them from the real
> PE section table; all addresses below are the corrected Ghidra addresses
> (0x10000000 + rva), cross-checked against Ghidra's own defined-data listing.

---

## 0. PE import surface (verified, tools/peimports.py)

`farcry3_d3d11.exe` imports exactly one function: `RunGame(HINSTANCE, LPCSTR)`
from `FC3_d3d11.dll`. The whole game is that DLL.

`FC3_d3d11.dll` imports, from the entire D3D11/DXGI surface, only:

| function | source DLL | IAT RVA |
|---|---|---|
| D3D11CreateDevice | d3d11.dll | 0x1be1944 |
| CreateDXGIFactory1 | dxgi.dll | 0x1be197c |
| D3DXMatrixInverse | d3dx10_43.dll | 0x1be194c |
| D3DXMatrixTranspose | d3dx10_43.dll | 0x1be1950 |
| D3DXPlaneNormalize | d3dx10_43.dll | 0x1be1954 |
| D3DXPlaneTransform | d3dx10_43.dll | 0x1be1958 |
| D3DReflect | D3DCOMPILER_43.dll | 0x1be1024 |
| D3DDisassemble | D3DCOMPILER_43.dll | 0x1be1020 |
| D3D11CreateTextureFromMemory etc. | d3dx11_43.dll | 0x1be1960..74 |

**Consequence (structural, verified):** every other D3D11 call — `Map`, `Unmap`,
`UpdateSubresource`, `VSSetConstantBuffers`, `CreateTexture2D`, … — goes through
COM vtables obtained from those two creation calls. Static xrefs cannot enumerate
them directly. The investigation therefore proceeds via the shader-parameter
registry strings (which the engine references by name) and the code around them.

No plaintext HLSL is embedded (0 hits for `float4x4`/`cbuffer`/`tex2D`), and the
PE's RTTI covers only Havok physics (`hk*`/`hka*`, 442 classes — renderer classes
have no RTTI). Shader reflection is by compiled blob (`D3DReflect` is imported),
and the parameter names below are the engine's own registry.

---

## 1. Phase A — IAT callers (verified, logs/ghidra_iat.txt)

Only 16 references to the interesting imports exist in the whole 29 MB `.text`:

| import | refs | caller function(s) |
|---|---|---|
| D3D11CreateDevice + CreateDXGIFactory1 | 1 each | **FUN_114f1240** — the single device/factory creation point |
| D3DXMatrixInverse / Transpose / PlaneNormalize / PlaneTransform | 1 each | **FUN_11508160** — a thin math wrapper calling all four at consecutive sites |
| D3DReflect | 2 | FUN_114f5c10, FUN_114f6340 (shader reflection) |
| D3DDisassemble | 1 | FUN_114f4b40 |
| D3D11CreateTextureFromMemory / GetImageInfoFromMemory | 1 / 3 | FUN_114f3b80, FUN_11507570, FUN_114efa50 (texture loading) |

**Note (verified, phase F):** `FUN_11508160` (the D3DX wrapper) has **0 code
callers** — its 2 references are not inside any identified function. The engine's
hot-path matrix math is therefore **not** routed through the imported D3DX
functions; it is inline (SSE) or via function pointers. So the D3DX imports are a
dead end for finding camera construction.

---

## 2. The shader-parameter registry (.rdata) — verified

The DLL contains a dot-separated name table of shader-parameter *providers* and
their parameters. Corrected Ghidra addresses (0x10000000 + rva):

### 2a. `CViewportShaderParameterProvider` @0x11f698c4 — the camera CB (Q1)

Parameters (corrected addresses): `ViewProjectionMatrix` @0x11f69910,
`ProjectionMatrix`, `ViewMatrix`, `InvViewMatrix`, `GrassCylindricalBillboardMatrix`,
`ViewRotProjectionMatrix` @0x11f69978, `InvProjectionMatrix`,
`InvProjectionMatrixDepth`, `ViewPoint_ShadowProjDepthMin`,
`CameraPosition_DistanceScale`, `CameraPositionFractions_ZOffsetWS`,
`CameraRight` @0x11f69a24, `CameraDirection_FOVDeg` @0x11f69a30, `CameraUp`,
`CameraDistances`, `DepthScale`, `CameraNearPlaneSize` @0x11f69a70, `ViewportSize`,
`DepthVPSampler`, `ResolvedDepthVPSampler`, `DepthTextureScale/Offset/RcpSize`, …

`ViewRotProjectionMatrix` is literally "view rotation × projection" without
translation — matching the proxy's decoded `P·R` block. **Inferred** that this
provider's data is what the proxy's 896-byte CB carries; the xrefs below confirm
which code registers it.

### 2b. Second VP + post-FX + AA providers (verified)

- `CullingViewProjectionMatrix` @0x11f69c80 — a **second** view-projection matrix
  (culling camera), registered in the *same* viewport provider (see §3).
- `WorldViewProjectionMatrix` @0x11f6d33c — belongs to
  `CPostFXRegionBlurFixedColorMeshParameterProvider` (a **post-FX region-blur**
  effect, FUN_101c2bf0), **not** a scene camera. Ruled out as a camera candidate.
- `CPostFxMotionBlurParameterProvider` @0x11f6cd14 — `PreviousViewMatrix`
  @0x11f6cd90, `PreviousViewProjectionMatrix` @0x11f6cdc0, `VelocityClampMultiplier`,
  `NumSamples` (FUN_101c0ac0). Previous-frame matrices exist for **motion-blur
  velocity reprojection**, not TAA.
- `CAARendererParameterProvider` @0x11f6f004 — `ColorBufferTexture`, `FXAAParams`
  @0x11f6f038, `TexelSizeRcp`, `RcpFrame`, `ConsoleRcpFrameOpt*`,
  `ViewportOffsetAdjust` (FUN_101ce690). **The game's AA is spatial FXAA only.**

### Q3 — is projection jitter applied? (verified, strong)

**No.** Three independent lines of evidence:
1. No `TAA`/`temporal`/`jitter`/`motionvector`/`velocity` parameter exists in any
   rendering context. The only "jitter" strings are UI stick-jitter and a
   "random size jittering" particle/UI parameter.
2. The AA renderer (`CAARendererParameterProvider`) is pure spatial FXAA — no
   temporal accumulation, no per-frame projection offset.
3. The only previous-frame matrices (`PreviousViewMatrix` etc.) feed motion blur's
   velocity clamp, not a temporal resolve.

**Consequence:** the proxy's `Unmap` jitter patch is the **only** source of
sub-pixel offset in the whole chain. Hypothesis 2a reduces purely to *"did the
patch land on the CB the scene is drawn with"* — there is **no risk of
double-application or fighting the game.** A residual caveat: a jitter could in
principle be computed without a registry string, but the FXAA-only post chain and
absence of any temporal-accumulate parameter make an unnamed jitter path very
unlikely.

---

## 3. Phase E — registry strings → code (verified, logs/ghidra_phase_e.txt)

The registry strings are referenced only from `.text` immediates (no `.rdata`
pointer slots, and Ghidra's reference manager had no refs to them — the manual
byte-scan in `tools/ghidra_phase_e.py` found them). The camera parameters cluster
in **two registration functions** and their constructors:

| string | referenced in |
|---|---|
| ViewProjectionMatrix, ViewRotProjectionMatrix, CameraRight, CameraDirection_FOVDeg, CameraNearPlaneSize, CullingViewProjectionMatrix | **FUN_101aa240** and its twin **FUN_101ab6d0** |
| CViewportShaderParameterProvider | FUN_11a20f80, FUN_11b528f0 |
| CViewportShaderParameterProviderDirect | FUN_11a20f40, FUN_11b52b20 |
| InvViewRotProjectionMatrix (SSAO) | FUN_10188250, FUN_101d03c0, FUN_119bd010, FUN_119bda70 |
| CPostFxMotionBlurParameterProvider / PreviousViewMatrix | FUN_101c0ac0 |

### The viewport provider (Q1/Q2 core — verified pseudocode)

`FUN_11a20f80` is the `CViewportShaderParameterProvider` constructor:

```c
void FUN_11a20f80(void) {
  undefined1 local_800 [2044];          // the provider's parameter block (~2 KB)
  FUN_11a20ef0();                        // base-provider init
  _DAT_128bb0e8 = local_800;             // block base pointer (global)
  _DAT_128bb0ec = "CViewportShaderParameterProvider";
  FUN_101aa240(local_800);                // register name -> offset map
  FUN_10187d00();
}
```

`FUN_101aa240(block)` is the **registration** function — it maps each parameter
*name* to a fixed **byte offset within the ~2 KB block** (verified decompile):

| parameter | offset | | parameter | offset |
|---|---|---|---|---|
| ViewProjectionMatrix | 0x090 | | CameraRight | 0x370 |
| ProjectionMatrix | 0x0e0 | | CameraDirection_FOVDeg | 0x390 |
| ViewMatrix | 0x130 | | CameraUp | 0x3b0 |
| InvViewMatrix | 0x180 | | CameraDistances | 0x3d0 |
| GrassCylindricalBillboardMatrix | 0x1d0 | | DepthScale | 0x3f0 |
| **ViewRotProjectionMatrix** | **0x220** | | CameraNearPlaneSize | 0x410 |
| InvProjectionMatrix | 0x270 | | ViewportSize | 0x4b0 |
| InvProjectionMatrixDepth | 0x2c0 | | DepthVPSampler | 0x4d0 |
| ViewPoint_ShadowProjDepthMin | 0x310 | | ResolvedDepthVPSampler | 0x4e0 |
| CameraPosition_DistanceScale | 0x330 | | DepthTextureScale/Offset/RcpSize | 0x540/560/580 |
| CameraPositionFractions_ZOffsetWS | 0x350 | | **CullingViewProjectionMatrix** | **0x740** |

`FUN_11a20f40` is the constructor of the second variant
`CViewportShaderParameterProviderDirect` (block ~2252 B, registration
`FUN_101ab6d0`, base `_DAT_128bb0c0`).

**Key structural fact (verified):** the viewport provider holds **both** the scene
`ViewProjectionMatrix` (0x090) **and** the `CullingViewProjectionMatrix` (0x740)
in one block. Multiple view-projection cameras exist by design.

---

## 4. Phase F — can we reach the fill/upload function? (verified negative)

Xrefs to the block-base globals (`_DAT_128bb0e8` viewport, `_DAT_128bb0c0`
Direct): **49 references each, but only 3 unique functions** — the constructor
(FUN_11a20f80 / FUN_11a20f40), the init/reset (FUN_11b528f0 / FUN_11b52b20), and
the registration (FUN_101aa240 / FUN_101ab6d0). **The per-frame fill function does
not touch the block-base global directly** — it must receive the block via the
provider object (a method or callback registered with the shader-parameter
system). Combined with §1 (D3DX wrapper has 0 code callers) and §0 (all D3D11
calls are vtable-based), **the CB-fill and CB-upload functions are not statically
traceable** by xref walking on this binary. This is a real limitation, not an
unpursued lead.

---

## 5. Answers to the four questions

### Q1 — Which buffer holds the camera matrices; which shader stages consume it?

**Buffer identity (verified, structural):** the camera matrices live in the
`CViewportShaderParameterProvider` parameter block (constructor FUN_11a20f80,
registration FUN_101aa240, ~2 KB). The block carries `ViewRotProjectionMatrix`
(P·R, the proxy's floats 0..15), camera position/basis (`CameraRight/Up/Direction`),
`CameraNearPlaneSize`, and — separately — `CullingViewProjectionMatrix`. The
proxy's 896-byte CB is a **packed upload buffer** derived from this block (the
block is ~2 KB and its offsets — VP@0x090, VRP@0x220 — do **not** match the CB's
P·R@0x000 / pos@0x260 layout, so the upload repacks a subset).

**Upload call site + buffer binding (verified negative + inferred):** the actual
`Map`/`UpdateSubresource`/`VSSetConstantBuffers` calls are COM vtable invocations
(§0), so the exact upload site is **not statically identifiable**. The runtime
proxy is the instrument that sees it: it Unmaps an 896-byte CB whose contents
match this provider's parameter set. **Inferred:** that CB is the viewport
provider's packed upload buffer.

**Shader stages (inferred):** the block feeds both vertex-side matrices
(ViewProjectionMatrix, ViewRotProjectionMatrix) and pixel/depth-side parameters
(DepthVPSampler, ResolvedDepthVPSampler, CameraNearPlaneSize, depth textures), so
the CB is consumed by **vertex and pixel stages** (and whatever reads the depth
samplers). It is shared across passes that use the viewport provider.

**Proxy test:** the proxy already decodes this CB at `Unmap`. To confirm identity,
log the CB's pointer/size alongside the decoded `P·R` and check the size is 896
and the `P·R` reprojects the decoded position consistently (already true).

### Q2 — Where is the main camera matrix constructed?

**Not statically found (verified negative).** The registration function (Q1) builds
only the name→offset metadata; it does not compute matrices. The fill function
that writes the actual `P·R`/position into the block is reached through the
provider object, not the block-base global (phase F: only 3 functions reference
the global), and the imported D3DX matrix functions have no hot-path callers
(§1) — so construction is inline/SSE or callback-based and **not xref-traceable**.
The runtime proxy already captures the constructed matrices (the decoded `P·R`
and position), which is the practical source of truth for Q2.

### Q3 — Is projection jitter applied anywhere? (§2 above)

**No — verified.** FXAA-only AA, no temporal/jitter parameter surface, previous-frame
matrices exist solely for motion blur. The proxy's patch is the only jitter source;
no double-application risk.

### Q4 — Which resource is main scene depth; when is it cleared?

**Partially answered (verified strings + inferred).** The viewport provider carries
`DepthVPSampler` (0x4d0) and `ResolvedDepthVPSampler` (0x4e0) plus
`DepthTextureScale/Offset/RcpSize` — the engine samples depth through these. The
registry also has `OffscreenDepthStencil`, `ReloadDepthStencil`,
`gfx_useFastHiZStencilReload` ("use a color-buffer alias to reload Depth/Stencil
into EDRAM"), `ResolveDepth`/`MULTISAMPLE_RESOLVE`. **Inferred:** with MSAA off the
scene depth is a single D24S8 render-target; the "reload/fast HiZ" path means depth
may be reloaded/copied rather than persistent. The **creation and clear call chain
is not statically traceable** (vtable-based, §0/§4). The proxy's existing depth
capture is the runtime instrument to confirm which resource holds final scene depth.

---

## 6. The three-cameras problem — what this means for the proxy

CURRENT-ISSUES §4: one run published three distinct projections at an identical
position (m00 = 0.804380 → FOVx 102.4°, 1.303225 → 75.4°, 1.569685 → 65.0°; same
pos, same near plane). The static findings explain this and bear directly on it:

- The viewport provider holds **scene VP + culling VP** (§3); there is also a
  `CViewportShaderParameterProviderDirect` variant and a
  `WaterCameraPlaneParameterProvider` (water/reflection). Multiple view cameras
  are expected — the three runtime projections are **not** a bug.
- **The widest FOV (102.4°) is almost certainly the culling camera** — culling
  frustums are deliberately wider than the view frustum to avoid false culling.
  It is **not** the camera geometry is drawn with.
- `WorldViewProjectionMatrix` is post-FX region blur (§2b), ruled out.

**Actionable recommendation (for the proxy, not implemented here):** the jitter
patch currently lands on whichever camera arrives first. Because all three share
position and near plane and differ only in FOV, and because jittering a *culling*
or *reflection* camera is harmless (culling does not rasterize; reflections are
already approximate), the robust fix is to **apply the jitter patch to every
decoded camera CB, not just the first** — this removes the camera-selection
ambiguity entirely. If instead a single camera must be chosen, prefer the one
whose FOV matches the gameplay FOV (~65°, m00≈1.57) and exclude the widest
(culling). This is a policy change in the existing decode/patch machinery, not a
rewrite around a guessed engine interface.

---

## 7. §2b side-check (offline, 2026-12-08)

`logs/proxy.log` tail confirms the latest run: 57,720 presents over ~500 s,
`decodes=0` the entire run, `rejects=32,874,234` (~570/frame). The camera never
published once. `git diff 0f2b9a3..c2df545 -- taaproxy/src/camera.rs` (the only
camera.rs change since the provenance build) adds the F9 pause toggle and the
jitter-signature logger; it does not touch `decode()`/`publish()`, and the new
section offset (OFF_TAA_OFF=128) does not collide with existing fields. So no
obvious regression in the diff — **§2b still needs one live re-run** to classify
as flaky vs. environmental (per CURRENT-ISSUES §11.1). Not resolved here.

---

## 8. Tooling notes (for reproducibility)

- `tools/fix_rva.py` — authoritative string→RVA map (correct PE section parse).
- `tools/ghidra_scan.py` — phases A–D (IAT xrefs, decompile callers, strings,
  float consts). Phase D (`getBytes`) hit a JPype overload bug; A/C landed.
- `tools/ghidra_phase_e.py` — registry-string → code tracer (manual `.text`/`.rdata`
  byte-scan + Ghidra refs + decompile). Produced `logs/ghidra_phase_e.txt`.
- `tools/ghidra_phase_f.py` — block-base-global xref tracer (fill/upload hunt).
  Produced `logs/ghidra_phase_f.txt` (negative result, §4).
- PyGhidra gotchas hit and fixed: postScript `monitor` global is undefined (use
  `ConsoleTaskMonitor`); `DecompiledFunction.getC()` not `.getCCode()`;
  `Memory.getBytes` needs a `byte[]` (JPype `JArray`), not `(Address, long)`;
  `getReferencesTo` needs a real `Address`, not a Python int.
- Headless re-run pattern (no re-analysis): `AnalyzeHeadless <projdir> fc3
  -process FC3_d3d11.dll -noanalysis -scriptPath tools -postScript <s.py> -max-cpu 6`.
- REA (rea-agents MCP) validated as an alternative interactive engine: warm session
  serves repeat queries in ~0 s; its Ghidra JVM heap honors `GHIDRA_HEADLESS_MAXMEM`
  (default 2G). It imports into a *temporary* project, so it cannot attach to the
  `fc3` project database — for bulk work the headless pipeline above is cheaper.