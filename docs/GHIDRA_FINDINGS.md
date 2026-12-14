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
> this file was 0x1a00 too low. `tools/research/fix_rva.py` re-derives them from the real
> PE section table; all addresses below are the corrected Ghidra addresses
> (0x10000000 + rva), cross-checked against Ghidra's own defined-data listing.

---

## 0. PE import surface (verified, tools/research/peimports.py)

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
- ~~The widest FOV (102.4°) is almost certainly the culling camera.~~ **SUPERSEDED
  (session 42):** the `FOVScaleFactor` experiment showed the projection the proxy
  publishes moves 1:1 with the user's FOV, so the bound camera *is* the main scene
  camera. Camera selection is closed — see CURRENT-ISSUES.md open-question item 2.
- `WorldViewProjectionMatrix` is post-FX region blur (§2b), ruled out.

**Actionable recommendation (for the proxy, not implemented here):** the jitter
patch currently lands on whichever camera arrives first. Because all three share
position and near plane and differ only in FOV, and because jittering a *culling*
or *reflection* camera is harmless (culling does not rasterize; reflections are
already approximate), the robust fix is to **apply the jitter patch to every
decoded camera CB, not just the first** — this removes the camera-selection
ambiguity entirely. This is a policy change in the existing decode/patch machinery,
not a rewrite around a guessed engine interface.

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

- `tools/research/fix_rva.py` — authoritative string→RVA map (correct PE section parse).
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

---

## 9. The input pipeline — where gameplay input comes from (2026-12-08)

Question, stated as one checkable sentence: **where does FC3 read keyboard and mouse, and is there a
single point where that input can be neutralised while the HUD is open?** Motivation is the HUD, not
TAA: the operator reported that the game keeps receiving input while the overlay is up.

Everything below is **verified** offline — PE parse plus a `.text` scan, no decompiler needed.

### 9-pre. Which module is actually loaded — and the first pass had it wrong

The first pass analysed **`FC3.dll`** on the assumption from research/docs/REVERSE-TIPS §2 that it holds game logic.
That assumption is wrong for the build we run. `farcry3_d3d11.exe` imports **exactly one** game module:

```
## FC3_d3d11.dll
   ?RunGame@@YA_NPAUHINSTANCE__@@PBD@Z   (iat=0x2000)
```

plus MSVCR100 and nothing else. It never loads `FC3.dll`; that belongs to the DX9 `farcry3.exe`, which
is also present in `bin/`. **So the input code that runs is in `FC3_d3d11.dll`.**

Reproduce: `python tools/research/peimports.py <path>/farcry3_d3d11.exe`.

The two modules are near-identical builds of the same engine — both import `DirectInput8Create` and
XInput ordinals 2 and 3, and the input class strings occur with the same counts in each
(`CInputDriver` 8, `CInputDriverKeyboard` 2, `CGSFInputManager` 2, `CMouseInputData` 1, `CInputConfig` 1).
So the FC3.dll findings below transfer structurally, but **the RVAs do not** — they are per-module, and
nothing maps between them. Use the `FC3_d3d11.dll` column.

This is also a cost win: `FC3_d3d11.dll` is already analysed in `/c/vibedev/ghidra_fc3/fc3.gpr`, so
PyGhidra with `-noanalysis` answers input questions in seconds. FC3.dll is not in that project and
costs a full analysis (see §9c-ter).

| | FC3.dll (DX9, not loaded) | **FC3_d3d11.dll (loaded)** |
|---|---|---|
| DINPUT8 import thunk | `0x208b064` | `0x20af20c` |
| `DirectInput8Create` IAT slot | `0x1bcb020` | `0x1be102c` |
| its call site | `0x160eada` | **`0x161fa3a`** |
| `push "CInputDriverKeyboard"` | `0x000c0489` | **`0x000c03e9`** |
| `push "CGSFInputManager"` | `0x00db9e41` | **`0x00dcc681`** |
| `push "CMouseInputData"` | `0x0011ba39` | **`0x0011b539`** |
| `push "CInputConfig"` | `0x00050c39`, `0x00052948` | **`0x00050e59`, `0x00052bf8`** |

Both call sites are the same shape — a single `FF 15` through the IAT, zero thunk calls — so the
"one creation point" conclusion holds in the module that matters.

`tools/ghidra_input.py` is the tracer for these addresses.

### 9a. One DirectInput import, and only one (verified)

`FC3.dll` imports **exactly one** function from `DINPUT8.dll`:

| | |
|---|---|
| function | `DirectInput8Create` |
| import thunk RVA | `0x208b064` |
| IAT slot RVA | `0x1bcb020` |

Reproduce: `python tools/research/peimports.py <path>/FC3.dll --dll dinput8`.

`XINPUT1_3.dll` contributes only ordinals 2 and 3 — `XInputGetState` and `XInputSetState`. So the
split is: **keyboard and mouse are DirectInput, gamepad is XInput.** Any input suppression that covers
only DirectInput leaves the gamepad working, which is worth knowing before claiming "input captured".

### 9b. Exactly one call site (verified)

Scanning `.text` for calls into the import found **one** reference, at **RVA `0x160eada`**, encoded
`FF 15` — `call dword ptr [DirectInput8Create]`, an indirect call through the IAT rather than a call to
the thunk. Zero `E8 rel32` calls target the thunk, so a scanner that only looks for thunk calls finds
nothing here; that is the trap in this scan.

Consequence: **every** `IDirectInput8` the game ever holds is produced at that one instruction. There is
no second creation path, and no delay-load indirection to chase.

### 9c. The engine's input classes, and the code that names them (verified)

`.rdata` carries readable class names for an input layer, and they **are** referenced from `.text` by
`push imm32` (`0x68`). Instruction RVAs, with the string each pushes:

| pushed string | string RVA | `push` RVA |
|---|---|---|
| `CInputConfig` | `0x01f17c10` | `0x00050c39`, `0x00052948` |
| `CInputDriver` | `0x01f24f3c` | `0x000ba043` |
| `CInputDriverGamepad` | `0x01f24f60` | `0x000ba089` |
| `CInputDriverKeyboard` | `0x01f26708` | `0x000c0489` |
| `CMouseInputData` | `0x01f369f4` | `0x0011ba39` |
| `CInputDriverGamepad_Win32` | `0x01f3a49c` | `0x0013b2a9` |
| `CGSFInputManagerPlayer` | `0x0204d788` | `0x00db90ad` |
| `CGSFInputManager` | `0x0204d7a0` | `0x00db9e41` |

`CInputDriverJoystick_Win32` produced two hits with no `0x68` before them — those are not pushes, so
treat them as data, not code.

**The scanner trap that produced a false negative here, and cost a round trip.** The first pass searched
`.text` and the whole image for the little-endian **RVA** of each string and found nothing, which read
as "these names are dead, string-tracing cannot reach the input code". That was wrong: a 32-bit image
stores **absolute** VAs, `image_base + rva` = `0x10000000 + rva`. Searching for the RVA alone can only
ever return zero hits, so the negative was an artifact of the needle, not a fact about the binary.

The rule for any future xref scan on this module: **needle = image base + RVA**, and confirm the
preceding opcode byte before believing a hit (`0x68` = `push imm32`). A zero-hit result from a scan you
have not validated against a known-good reference is not evidence.

This reopens the §3 method — registry/string → code — for input. The two most useful entry points are
`0x000c0489` (`CInputDriverKeyboard`) and `0x00db9e41` (`CGSFInputManager`).

### 9c-ter. Tooling cost for this module (verified, saves the next session time)

`/c/vibedev/ghidra_fc3/fc3.gpr` (1.3 GB, analyzed) contains **only `FC3_d3d11.dll`**. FC3.dll is not in
it, so the PyGhidra `-noanalysis` shortcut in research/docs/REVERSE-TIPS §4 does not apply to input questions — every
query against FC3.dll pays full import plus analysis.

REA imports FC3.dll in ~2.6 s and defers analysis, but its default startup deadline is 330 s
(`REA_GHIDRA_STARTUP_TIMEOUT_MS`), which a 40 MB module blows through: the first
`analyze_function` on `0x1160eada` died at 331.8 s with `provider_timeout`, and explicitly reported
that no OutOfMemoryError was confirmed. The deadline is raiseable at runtime without restarting the
daemon:

```
update_analysis_settings {"changes":[{"setting":"ghidra.startup_timeout_ms","value":2700000,"action":"set"}]}
```

Note the argument shape — it takes a `changes` **array**, not flat `setting`/`value` fields. The change
applies at the next startup, so `close_binary` then `open_binary` before retrying. Memory is not the
problem at `GHIDRA_HEADLESS_MAXMEM=8G`; the JVM sat near 2 GB while working.

### 9c-bis. There is a second, message-based input path (verified)

`FC3.dll` pulls 56 functions from `USER32.dll`, and the input-relevant ones are not a leftover:

`PeekMessageA`, `TranslateMessage`, `GetKeyState`, `GetKeyboardLayout`, `ToUnicodeEx`,
`MapVirtualKeyExA`, `GetFocus`, `GetCursorPos`, `ClipCursor`, `SetCursor`, `LoadCursorA`.

So keyboard and mouse reach the game by **two** routes: DirectInput (§9a) and its own window-message
pump with USER32 key/text translation. Notably there is **no `GetAsyncKeyState` and no `GetKeyState`-
style polling import beyond `GetKeyState`**, and no mouse-import functions at all — the mouse comes
from DirectInput and from window messages.

Two consequences, both load-bearing:

- Suppressing DirectInput alone would **not** capture input. Whatever the HUD does has to account for
  the message path too.
- The HUD's existing subclass *does* sit on that second path: swallowed `WM_KEYDOWN`/`WM_CHAR` never
  reach `DefWindowProcA`. But it only bites if the game dispatches those messages rather than inspecting
  them straight out of `PeekMessageA`. Which of the two it does is a runtime question, and it is the
  reason the operator still sees the game reacting.
- `GetCursorPos` + `ClipCursor` means the game manages the cursor rectangle itself, consistent with
  §15e of CURRENT-ISSUES: it hides the hardware cursor and drives its own.

### 9d. Section map, for any further offline scan (verified)

`FC3.dll`, image base `0x10000000`:

| section | VA | raw size | raw offset | offset→RVA |
|---|---|---|---|---|
| `.text` | `0x00001000` | `0x01bc9e00` | `0x00000400` | +0xC00 |
| `.rdata` | `0x01bcb000` | `0x004c7e00` | `0x01bca200` | +0xE00 |
| `.data` | `0x02093000` | `0x000e7c00` | `0x02092000` | −0x2092000 |

### 9f. Decompiled: what the DirectInput call actually does (verified, FC3_d3d11.dll)

`tools/ghidra_input.java` against the analysed project. The call site lands in **`FUN_1161f990`**
(entry `0x1161f990`, 359 bytes, callers `FUN_1161fb00` and `FUN_1163bb60`). It is a **constructor**, not
a poll loop:

```c
DirectInput8Create(hInstance, 0x800 /*DIRECTINPUT_VERSION*/, &DAT_11e8ff14 /*IID_IDirectInput8*/,
                   this + 0x3604, 0);
pDI = this[0xd81];                       // stored at this+0x3604
if (pDI) {
    (**(code(**)(**pDI + 0x10))(pDI, 4, FUN_116084d0, &pDI, 0);   // vtable index 4
    ...
    if (this[0xd7f]) { do { FUN_116083f0(); i++; } while (i < this[0xd7f]); }
}
```

Three things follow:

- The `IDirectInput8*` lives at **`this+0x3604`**, and the object's vtables are `PTR_FUN_11f5f750`,
  `PTR_FUN_11f60c24`, `PTR_FUN_11f60c18`.
- The vtable call at index `0x10/4 = 4` with `dwDevClass = 4` and a callback is
  **`EnumDevices(DI8DEVCLASS_GAMEPAD, …)`**. Class 4 is gamepad, not keyboard (2) or mouse (3).
- So this is **device enumeration at init**, and the loop over `this[0xd7f]` walks the enumerated
  devices. DirectInput's role here looks like joystick/gamepad discovery, **not** per-frame keyboard or
  mouse polling. That is consistent with `CInputDriverJoystick_Win32` existing as a class.

`CGSFInputManager` (`FUN_10dcc670`, 942 bytes) is **not** gameplay input either — it registers UI widget
properties (`Button_1_OasisID`, `ButtonType_1..4`, `local_2c = 0x1f`) through a property-descriptor
helper. It is the Oasis/UI framework's input manager. The hoped-for internal "disable gameplay input"
flag was **not** found here.

### 9g. The message pump settles part of it (verified)

`FC3_d3d11.dll` imports `PeekMessageA`, `TranslateMessage` **and `DispatchMessageA`**, and imports
**no raw-input functions** (no `RegisterRawInputDevices`).

So keyboard and mouse reach the game through its own `PeekMessage` loop, and the messages *are*
dispatched — which means our subclassed WndProc does see them. But there is an ordering problem that no
amount of subclassing fixes:

> `PeekMessage` hands the message to the game **before** `DispatchMessageA` reaches our WndProc. If the
> pump inspects `msg.message`/`wParam` in the loop rather than only dispatching, the game has already
> seen the input by the time we swallow it.

Whether FC3's loop inspects or only dispatches was the open question. **It is now verified: it only
dispatches.** The pump is `FUN_10f9b880` (entry `0x10f9b880`, 1170 bytes, no static callers — it is the
main loop):

```c
iVar6 = PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE);
while (iVar6 != 0) {
    if (msg.message == 0x12 /* WM_DESTROY */) { bVar3 = true; goto out; }
    TranslateMessage(&msg);
    DispatchMessageA(&msg);
    iVar6 = PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE);
}
```

The **only** message it looks at is `WM_DESTROY`. Everything else goes straight to
`TranslateMessage` + `DispatchMessageA`, so gameplay input is never read from the peeked copy — it
arrives at the window procedure, which is exactly where our subclass sits. The ordering worry in the
paragraph above is therefore **wrong** and is retired here.

### 9h. Runtime confirmation, and what it rules out (verified)

The HUD-close counters (`msgs_while_open`) from a real in-game run, HUD open 6.3 s:

```
taa: HUD opened ts_ms=1796783123549
taa: HUD closed ts_ms=1796783129807 msgs_while_open mouse=774 key=1 swallowed=736
```

So the subclass receives mouse messages and swallows 736 of 774 — ImGui asked for capture, the
messages were withheld from the game's window procedure, and the pump did not consume them first.

Combined with §9g, this **rules out** the window-message path as the reason the game still reacts:
that path is intercepted, and it is the only path the pump feeds. If the game still moves the camera
while the HUD is open, the mouse is reaching it some *other* way. The two candidates left, both from
the module's own import list:

- **`GetCursorPos`** — imported, alongside `ClipCursor`. A per-frame poll of cursor position would
  compute look deltas without any window message, and no amount of swallowing can touch it.
- **DirectInput device state** — but §9f shows the only `DirectInput8Create` is followed by
  `EnumDevices(DI8DEVCLASS_GAMEPAD)`, so keyboard/mouse are not its purpose.

`key=1` in six seconds is the other half of the evidence and it is ambiguous on its own: it could be the
F10 that closed the HUD, or it could mean the operator pressed nothing. **The decisive follow-up is
which device leaks** — if the keyboard is blocked while the mouse is not, the mouse is coming from
`GetCursorPos` polling and the fix is different from a keyboard fix.

**Answered 2026-12-08: both leak.** With the HUD open the operator pressed `W` and the player still
walked, and the mouse still turned the camera. So neither channel is message-bound, and §9e's premise —
that a window-proc swallow could be enough — is dead. §9i below shows why.

### 9i. The input bypass is polling, not messages (verified 2026-12-08)

`tools/research/peimports.py` (new — parses the PE import directory) enumerates all **622** imports of
`FC3_d3d11.dll`. The input-relevant ones, with the corrected IAT addresses:

```
ShowCursor      iat_rva=0x1be178c   GetKeyState    iat_rva=0x1be1794
GetCursorPos    iat_rva=0x1be17a8   ClipCursor     iat_rva=0x1be17b4
SetCursor       iat_rva=0x1be17e0   DirectInput8Create iat_rva=0x1be102c
```

**Absent, and this is the load-bearing fact:** there is no `GetAsyncKeyState`, no `GetKeyboardState`,
and no RawInput (`RegisterRawInputDevices`/`GetRawInputData`) anywhere in the module. So keyboard state
cannot be arriving by the usual "poll the async key array" route at all.

`tools/ghidra_poll.java` (new) resolves references to those IAT slots and decompiles the callers:

| Import | Single caller | Shape |
|---|---|---|
| `GetKeyState` | `FUN_1160e140` (604 B) | also does a COM vtable read |
| `GetCursorPos` | `FUN_11608da0` (511 B) | `GetCursorPos` + `ScreenToClient` |
| `ClipCursor` | `FUN_116085a0` (333 B) | 3 call sites |
| `ShowCursor` | `FUN_117b4ac0` (160 B) | one-shot |

**Keyboard — `FUN_1160e140`.** Alongside its one `GetKeyState` call it makes a COM virtual call at
vtable+0x28 with four arguments that identify it precisely:

```c
iVar5 = (**(code **)(**(int **)(param_1 + 0x2e28) + 0x28))
              (*(int **)(param_1 + 0x2e28), 0x14, local_1408, &local_152c, 0);
```

`0x14` = 20 = `sizeof(DIDEVICEOBJECTDATA)`, and `local_152c` is initialised to `0x100` = 256 entries,
against a `local_1408[1279]`-uint buffer — 1280 uints = 5120 bytes = **exactly 256 × 20**. That is
`IDirectInputDevice8::GetDeviceData(20, buf, &n, 0)`: a *buffered* device read. The error branches test
two HRESULTs and then re-arm the device, the classic `DIERR_INPUTLOST`/`DIERR_NOTACQUIRED` retry.

A buffered read is filled by the raw-input path, not by the application's `PeekMessage`. Withholding a
message at our `WndProc` therefore cannot remove it — the bytes are already in DirectInput's ring by the
time the pump dispatches. **This is why keyboard leaks, and it is structural, not a tuning problem.**

**Mouse — `FUN_11608da0`.** Gated by a per-instance flag at `this+0x15`, it calls `GetCursorPos(&pt)`
then `ScreenToClient(hwnd, &pt)` and scales the result (`this[2] * pt`, times a sensitivity constant).
That is cursor-position-delta mouse look: it needs no window message, and `ClipCursor` in `FUN_116085a0`
is the usual clamp that keeps the pointer inside the window while it is polled.

**Why the static caller trace came back empty.** All three functions have **zero** direct code
references — they are virtual methods, dispatched through vtables from the engine tick. So "no callers"
here means *indirect dispatch*, not dead code, and it is consistent with per-frame use. Do not read the
empty caller lists as evidence of anything.

**Consequence for the fix.** Gameplay input is bound to neither the message queue nor anything we can
see from a `WndProc`. Suppressing it has to happen *below* the application:

- **Low-level hooks** (`WH_KEYBOARD_LL`, `WH_MOUSE_LL`) on a dedicated message-pumping thread. Suppression
  at this level removes the key/mouse from the system entirely, so neither the queue nor DirectInput's
  buffer ever sees it. This is the only route that covers keyboard without shipping a COM proxy.
- A `dinput8.dll` proxy would kill the keyboard channel but is a large COM vtable surface to hand-roll,
  and it cannot touch the `GetCursorPos` mouse channel at all.

The catch that shapes the design: the HUD itself needs the mouse and keyboard. So the hooks cannot simply
discard input while the HUD is open — they must **capture** it and feed ImGui directly, which also retires
the `WndProc` subclass as the input source.

### 9j. The low-level-hook route was tried and FAILED (2026-12-09) — do not repeat it

Implemented in `taaproxy/src/hooks.rs` and run in game. It did not work, and it cost the
operator control of the desktop. The close log is the whole story:

```
suppressed_key=0   suppressed_mouse=4456   swallowed=0
```

Three separate failures, each independently fatal:

1. **LL mouse suppression freezes the hardware cursor.** Suppressing a move event stops
   the pointer moving, so `GetCursorPos`-derived positions never change — the very channel
   §9i identified as the mouse's source. The overlay was being fed a constant cursor, so
   its own arrow stuck. *Capturing* the mouse and *feeding ImGui a moving cursor* are the
   same event; you cannot have both by suppressing.
2. **The keyboard hook suppressed nothing** (`suppressed_key=0`). The foreground gate
   passed every key through whenever the game window was not `GetForegroundWindow()`, so
   the keyboard leak was never addressed at all. Note this also means a backgrounded game
   still receives keyboard via DirectInput's background cooperative level.
3. **`swallowed=0`** confirms nothing reached the WndProc either, so the subclass could no
   longer act as a fallback.

The module was **deleted**, not gated. Any retry has to answer question 1 first, and
must never suppress Alt+Tab, Ctrl+Alt+Del or the Win key.

### 9k. The replacement: patch FC3's keyboard reader (implemented, not yet verified in game)

`taaproxy/src/gamepatch.rs` replaces the prologue of `FUN_1160e140` with `ret 4` while the
HUD is open and restores the original bytes on teardown. Three readings from Ghidra were
load-bearing, and guessing any of them produces a crash rather than a misbehaviour:

| Fact | Value | Consequence of getting it wrong |
|---|---|---|
| Image base | `0x10000000` | `FUN_1160e140` is file RVA `0x160e140`; using the Ghidra address `0x1160e140` as an RVA lands outside the image and faults on the first write |
| Prologue | `55 8B EC` (`push ebp; mov ebp,esp; and esp,-8`) | exactly 3 bytes, so the patch fits without relocating anything |
| Returns | both are `ret 4` | a bare `ret` leaks 4 bytes of stack per call and crashes minutes later, not immediately |

Entry bytes read as `55 8B EC 83 E4 F8 B8 24 15 00 00 E8 ...` — the `B8 24 15 00 00` +
`call` pair is the `alloca_probe` for the function's 0x1524-byte stack frame, which
matches the decompiler's `__alloca_probe` warning and confirms 0x1524 is a stack size, not
an argument.

**The mouse is deliberately untouched.** `FUN_11608da0`'s tail shows why stubbing its
`GetCursorPos` is not safe: when the poll fails the whole block is skipped, so
`this[0x13..0x17]` keep their previous values instead of being reset. Whether that freezes
the camera or makes it drift cannot be settled statically without tracing the consumer.

> **Superseded for the mouse by §9l.** The mouse reader turned out to be `FUN_116094c0`, not
> `FUN_11608da0`; `FUN_11608da0` is only the cursor-position path and is no longer the target.

### 9e. What this means for suppressing input — SUPERSEDED by §9i

> Kept for the record. This section assumed a window-proc swallow could be enough and framed the
> question as "wrap DirectInput or find an internal disable flag". §9i proved both channels are polled
> below the message layer, so the DirectInput-wrap idea is the smaller half of a problem that has no
> message-layer solution. Read §9i instead.

The single creation point is attractive: wrap `DirectInput8Create`, take the `IDirectInput8*`, and wrap

The single creation point is attractive: wrap `DirectInput8Create`, take the `IDirectInput8*`, and wrap
the devices it hands out so their polled state reads neutral while the HUD is open. That is surgical —
it touches only FC3.dll's own calls, needs no system-wide hook and no third shipped DLL.

Two things are **not** established and decide whether it is viable:

1. Whether the game polls through `GetDeviceState`/`GetDeviceData` (buffered, interceptable) or reads
   device state directly in a way a vtable wrapper cannot see.
2. Whether FC3 already has an internal "gameplay input disabled" flag — the pause-menu path must
   suppress input somehow, and reusing that would beat wrapping COM. The `CGSFInputManager` strings
   hint an input manager exists, but 9c shows they cannot be traced, so this needs the decompiler.

Proxy-side test once either is found: toggle it from the HUD and confirm in a capture that the game
stops reacting to a held key while the HUD is open, without the proxy logging any camera or resolve
change.### 9l. The mouse reader was found — and it was never a cursor poll (2026-12-09)

Three mouse-suppression strategies had failed in game before this. The log settled two of them
definitively rather than by reasoning:

| Attempt | Evidence | Verdict |
|---|---|---|
| `WH_MOUSE_LL` hook | locked the desktop; code deleted | dead |
| Park `GetCursorPos` (IAT stub) | menu pointer blocked, camera still moved | wrong layer |
| Swallow every `WM_MOUSEMOVE` while the HUD is open | `HUD closed ... mouse=2246 swallowed=2246` — the game's window proc was genuinely never called, and the camera **still** turned | wrong layer |

The swallow is worth stating precisely, because it is the fact that kills the whole message-layer
theory: `hud_wndproc` returns 0 without calling `CallWindowProcW` when `imgui_takes` is true, so
2246 mouse messages were withheld and the camera moved anyway. In-game look is **polled**, not
messaged.

**How the reader was located.** The pointer table at file RVA `0x1f60b50` — which holds the
keyboard reader's address and is followed by the literals `CInputDriverMouse` and
`CInputDriverMouse_e_Win32` — turned out to be the **keyboard** driver's vtable: its members are
`ToUnicodeEx` / scan-code helpers (`FUN_11609a20`, `FUN_11609e00`). The class-name literals were a
red herring; they simply happen to sit next to it in `.rdata`.

The real mouse driver vtable is at file RVA **`0x1f60c18`**, stored into the input manager at
offset `0x2e78` (`param_1[0xb9e]`) by the constructor `FUN_1161f990`, which also does the only
`DirectInput8Create` + `EnumDevices(DI8DEVCLASS_GAMEPAD)` pair. Its slots:

| Slot | Address | Note |
|---|---|---|
| +5 | `0x11608880` | |
| +6 | `0x115f6570` | |
| **+7** | **`0x116094c0`** | **the reader** — calls `FUN_11608da0`, the `GetCursorPos` poll |
| +8 | `0x11609230` | |
| +9 | `0x11608fb0` | |
| +10 | `0x11608900` | |
| +11 | `0x116087f0` | |

`FUN_116094c0` reads a buffered `GetDeviceData` off the device at `param_1 + 0x2c` — the same
shape as the keyboard reader's call on the device at `param_1 + 0x2e28`. **That is the in-game
look producer.** The `GetCursorPos` call inside it is only the cursor-position path, which is
exactly why parking the cursor froze the menu pointer and nothing else.

The literals immediately after this vtable are WMI names (`root\cimv2`, `Win32_PnPEntity`), i.e.
FC3 identifies the mouse by PnP entity rather than by a DirectInput RID — consistent with the
zero-hit RID byte search in `tools/research/rid_search.py`.

**The patch** is identical in shape to the keyboard's, and both readings were confirmed before
writing anything: entry bytes `55 8B EC` (3-byte prologue) and a **single** `ret` with operand
`0x4`. So `C2 04 00` over three bytes, saved and restored on teardown.

**Encoding lesson that cost a wasted byte-search:** the vtable call here is emitted as
`mov edx,[eax]; mov edx,[edx+0x28]; call edx` (`8B 10` / `8B 52 28` / `FF D2`), **not**
`call dword ptr [reg+0x28]`. Scanning for `FF 5x 28` across `.text` finds only 2 hits, neither
of them an input call. Any future scan for vtable calls has to account for the load-then-call
form.

Status: build clean, all five deployed copies verified at the same md5, smoke test PASS with zero
panics, and **operator-verified in game — the mouse no longer turns the camera while the HUD is
open.** The smoketest does not load `FC3_d3d11.dll`, so the patches no-op there by design; the game
is the only place this can be confirmed.
## 10. Game-state machinery — how to tell menu / in-game / paused (2026-12-09)

Goal: an observable, read-only signal for "where is the game right now", so an input
harness can navigate without vision. Method is research/docs/REVERSE-TIPS (targeted PE/`.rdata`
string search + Ghidra xrefs), then a runtime memory probe; each claim below is marked
**verified** (observed at runtime) or **inferred** (static only).

### 10a. The state classes exist as strings, not as RTTI

`.rdata` holds the engine's state-class names as plain strings (file offsets; `rva = file_off + 0x1a00`):

| string | .rdata file off |
|---|---|
| `CGRStateMenu` | `0x1ff43ac` |
| `CFCXGRStateMain` | `0x1fdabdc` |
| `CFCXGRStateSingleInGame` | `0x1fdce7c` |
| `CFCXGRStateGameLoad` | `0x1ff43bc` |
| `CFCXGRStatePause` | `0x2013360` |
| `CFCXGRStateEndOfGame` | `0x201320c` |
| `CGRStateLoad` / `CGRStateLoadWorld` | `0x1f94f4c` / `0x1f94f5c` |

There is **no MSVC RTTI** in the module (no `.?AV` strings), so the usual "walk the
vtable, compare type_info name" route is dead. Instead each class is registered by a
lazy name-object accessor, and `FUN_10038870` is the registrar that hashes those names.
**Verified** by xref: each accessor's returned `.rdata` slot is a pointer that is null
until the state class first registers itself.

| accessor | name-object slot | state |
|---|---|---|
| `FUN_10265450` | `0x1287ee5c` | main menu |
| `FUN_102691c0` | `0x1287ef58` | in progress |
| `FUN_1040b000` | `0x12887768` | game load |
| `FUN_1046cfe0` | `0x12889034` | EndOfGame |
| `FUN_105254e0` | `0x1288bed0` | pause |

(Ghidra addresses = `0x10000000 + rva`; ASLR: loaded module base was `0x66e40000` for
pid 14204, so `loaded = base + (ghidra − 0x10000000)`.)

### 10b. The pending-state table — found, but a dead end for a pointer chase

`FUN_10ee8b50` is a pending-state query that reads controller flags at `+0x60`
(EndOfGame), `+0x61` (GameLoad), `+0x62` (Pause). Its only reference is a function-pointer
slot at Ghidra `0x12048d20`, sitting inside a 53-slot pointer run at rva `0x2048c78`.
The table is real (its loaded pointers match the module base), but a heap scan for
pointers *into* the table found **zero** hits, both at the menu and in game.
**Verified negative** — hypothesis H1 (a reachable controller object) is refuted; the
table is only reachable from inside the module.

### 10c. What actually discriminates the states (verified, two processes)

Reading the five name objects out of the running 32-bit process (`tools/fc3_state.py`,
`tools/stateprobe.py`):

| signal | main menu | in-world | after first Esc |
|---|---|---|---|
| `endofgame` name obj | `0x0` | **registered** | registered |
| `pause` name obj | `0x0` | `0x0` | **registered** |
| `mainmenu` / `inprogress` / `gameload` | registered | registered | registered |

- **`endofgame` registration is the menu↔in-game discriminator.** Verified on pid 14204
  and re-verified on a fresh process (pid 24320, `evidence/e2e_menu.png` vs
  `evidence/e2e_ingame.png`).
- **`pause != 0` means "the pause menu has been opened at least once", not "currently
  paused"** — registration never un-registers. So it is a latched flag, not a level.
- **Current-pause has no signal yet.** 24 dwords around both name objects do not toggle
  across pause/resume (`evidence/sp_pause_dump.json`), and `DAT_1282a5bc` /
  `DAT_1282a640` are identical in every state. **Unverified candidate:** camera freeze
  while the proxy's own frame counter advances. Left as a known limitation, documented.

### 10d. Bitness traps (both cost a debugging round)

The game is 32-bit. From a 64-bit caller: use `psapi.EnumProcessModulesEx` +
`GetModuleBaseNameW`, **not** Toolhelp `Module32First`; and pick the `MEMORY_BASIC_INFORMATION`
layout via `IsWow64Process`. See `tools/vtscan.py` and `tools/stateprobe.py`.

### 10e. Where it is used

`tools/fc3_state.py` (`module_base` / `read_names` / `classify` / `pause_seen`) is the
detector, wired into `tools/fc3_ctl.py status|enter`. End-to-end proof of the whole
chain — launch, menu detect, Enter×2 into the world, in-game confirm — is recorded in
`INPUT_INVENTORY.md` §"End-to-end verification".
