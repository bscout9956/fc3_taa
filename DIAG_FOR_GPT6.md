# FC3 TAA mod — depth-capture briefing for an outside reviewer

Written 2026-12-07. Audience: a fresh reviewer with no access to this session's history.
Everything below marked **VERIFIED** was measured this session or read from a shipped SDK
header. Everything marked **HYPOTHESIS** is a guess that has not been tested. Do not treat
a hypothesis as a finding.

---

## 1. The objective

Add real temporal anti-aliasing to *Far Cry 3* (DX11 executable) without touching the game
binaries, by injecting a D3D11/DXGI proxy DLL that runs a TAA resolve pass over the back
buffer before present.

The stack, outermost first:

```
Far Cry 3 (farcry3_d3d11.exe)
  -> our proxy, installed as bin\d3d11.dll + bin\dxgi.dll
  -> DXVK 3.2 (dxvk_d3d11.dll / dxvk_dxgi.dll, untouched)
  -> Vulkan -> NVIDIA driver
```

The proxy is one crate compiled to two identical DLLs; both copies are loaded, and each has
**its own copy of all static state**. This matters for reading logs (see §6).

Constraint from the operator, repeatedly stated: **"TAA the real deal"** — no blur, no
"like-TAA". A blurred frame is a rejected deliverable, not a fallback.

---

## 2. Current state of the implementation

The proxy already does the hard structural work, and it works:

- Hooks `IDXGISwapChain::Present`, runs a full-screen resolve pass, copies back over the
  back buffer. ~33,000 presents observed in one run, no crash.
- Camera matrix is read out of the game each frame (logged as `cam #N ... pos= fwd= yaw=`),
  and a world-space reprojection is attempted from it.
- A history render target accumulates previous frames with a decay weight (`history_w=0.9`).
- A depth SRV is created over the game's depth-stencil texture and bound during the resolve.

Two diagnostics are the whole basis of the current diagnosis:

- `FC3_TAA_SHOWDEPTH=1` — visualise the depth the resolve reads.
- `FC3_TAA_RAWDEPTH=1` — `CopyResource` the depth texture into a staging texture and report
  per-channel means, so depth is measured numerically rather than eyeballed.
- `FC3_TAA_RBFRAMES='5000,15000'` — only probe at those frame numbers.

---

## 3. What is VERIFIED

### 3.1 The temporal accumulation itself is correct

Proven offline, not in-game. A pulse diagnostic drives the *current* frame to pure black
(`mean=(0,0,0,0)`, 0% painted). With a black current frame, any nonzero history result can
only come from the accumulated buffer — so the test is non-vacuous.

Resolved means over three frames: `255 -> 229 -> 206`.

Expected for decay 0.9: `255*0.9 = 229.5`, `255*0.81 = 206.55`. Observed values match to
within one byte of quantisation.

**Conclusion: history feedback, blending and the resolve pass are not the bug.**

### 3.2 The depth the resolve reads is 1.0 everywhere in-world

`SHOWDEPTH=1` gives a uniformly white screen in-world (not in a menu — 753 draw calls
confirmed in the same log). The numeric readback agrees: `mean=(255,255,255,255)` at frames
300, 1500, 4000, 7000 and 10000, with `depth=true`.

The reprojection helper rejects `depth >= 1.0` as sky. So **every pixel is rejected**, nothing
accumulates temporally, and the output is sharp-but-aliased. The log quantifies this directly:

```
cam #33000 ... decodes=145259 rejects=25188368
```

Roughly 99.4% of samples rejected. That ratio *is* the symptom.

### 3.3 MSAA is off, and that was the original root cause of a *different* failure

With MSAA on, the world depth lived in a **multisampled** 1280x720 D24S8 buffer. A multisampled
resource cannot carry an SRV. The operator set MSAA to 0; the latest run logged **every**
depth-bound texture as `samples=1`. So MSAA is genuinely off now — and depth is *still*
unreadable. **MSAA was not the whole story.**

### 3.4 The format pairing is correct

Read from the shipped SDK header, not guessed. In
`dxgiformat.h`: 44 = `R24G8_TYPELESS`, 45 = `D24_UNORM_S8_UINT`, 46 = `R24_UNORM_X8_TYPELESS`.
DXVK's own log independently rejects view format 41 (`R32_FLOAT`) and accepts 46.

### 3.5 It is not the DSV/SRV binding hazard

`bind=0x48` = `DEPTH_STENCIL(0x40) | SHADER_RESOURCE(0x08)` per `D3D11_BIND_FLAG` in
`um/d3d11.h`. That is a genuine typeless depth buffer usable as an SRV. Depth-stencil is also
unbound before the resolve draws.

### 3.6 NEW: every 1280x720 depth texture is uniform at present time

This is the most important new result. The proxy now enumerates *all* depth-stencil textures
it has seen (each `AddRef`'d, so the probe can safely dereference them), filters to
back-buffer size, and reads back each one independently of the SRV path.

At both frame 5000 and frame 15000, of **8** candidates:

| lane | mean | painted |
|---|---|---|
| 0, 2, 4, 6 | `(0,0,0,0)` | 0.0% |
| 1, 3, 5, 7 | `(255,255,255,0)` | 100.0% |

Both groups are **perfectly uniform**. Not one pixel of structure anywhere in 3.7 MB.

A cleared `D24S8` at depth 1.0 reads `FF FF FF` + stencil `0` = `(255,255,255,0)`. A buffer at
depth 0.0 reads `(0,0,0,0)`. Both groups are explained by *cleared or never-written* state.

**A written world depth buffer cannot look like this.** Sky is at the far plane (high values)
and near geometry is low; a real depth map has structure by definition. So:

> **VERIFIED: at the D3D11 level, at present time, no 1280x720 depth-stencil texture holds
> scene depth.** It is not a view/format/binding problem — the raw-byte probe confirms it
> independently of the SRV path.

---

## 4. The contradiction that defines the problem

ReShade (Vulkan side, *after* DXVK) **does** see a usable depth buffer. The operator's
capture of ReShade's Generic Depth output shows an actual scene: trees, a flag pole, a weapon
— recognisable depth. ReShade's candidate list (MSAA off) includes:

```
0x419b9478 | 1280x720 | D24S8 | 341 draw calls | 700,530 vertices
```

So world depth **exists and is readable in Vulkan**, but is unreachable from D3D11 at present
time. The discrepancy is therefore about *when* and *where* the snapshot is taken, not about
the data's existence.

Note ReShade's addresses are its own Vulkan handles and cannot be matched to our D3D11
pointers. Do not try to correlate them numerically.

---

## 5. HYPOTHESIS (leading, untested): the depth is destroyed by a later clear

ReShade's Generic Depth exposes two options that exist precisely for this situation:

- *Copy depth buffer **before clear operations***
- *Copy depth buffer during frame to prevent artifacts*

The plausible mechanism: the engine renders the scene depth, then clears or re-initialises the
buffer for a subsequent pass, so by the time `Present` runs the buffer is back in cleared
state. A `Present`-time `CopyResource` therefore sees only the cleared value — exactly what
§3.6 measures.

**This is a hypothesis. It has not been tested.** The test is §7.

Alternative explanations that have NOT been ruled out and should not be dismissed:

- DXVK may render the pass into a separate transient Vulkan depth image and never write back
  into the D3D11 texture's memory. If so, no D3D11-side copy can ever see it, and the whole
  D3D11 approach must be abandoned in favour of a Vulkan-side solution.
- The engine may render scene depth at an internal resolution other than 1280x720 and upscale.
  Note ReShade listed 640x360, 512x512 and 256x256 depth buffers, while our D3D11 enumeration
  found **only** 1280x720 ones — the two views do not agree on the inventory. That mismatch is
  unexplained and is a real clue.

---

## 6. Reading the logs — two traps

1. **Both DLL images append to the same log file.** Each loaded copy has its own statics, so
   the same texture pointer can be logged twice, and `candidates=N` counts only the image that
   ran the probe. Do not read duplicate lines as duplicate textures.
2. **The smoketest and the game write to the same `logs/proxy.log`.** Rotate the log before
   each run or read by frame range.

Useful greps (all can legitimately match nothing, and a `grep` exiting 1 fails the whole shell
call — guard them):

```
grep -o "rawdepth\] frame=[0-9]* .*" logs/proxy.log
grep -o "\[rb\] depthraw[0-9]* frame=[0-9]* .*mean=([0-9,]*)" logs/proxy.log
grep -o "depth-bound texture tex=[^ ]* fmt=[0-9]* [0-9]*x[0-9]* samples=[0-9]*" logs/proxy.log
```

**Known gap:** the per-lane probe prints `depthraw<i>` but not the texture pointer, so the
mapping lane -> texture pointer is currently inferred from insertion order, not measured. The
held texture was `0x49f5f2b8`. Adding the pointer to the lane line is a one-line fix and
should be done before drawing any conclusion that depends on *which* lane is the held one.

---

## 7. The experiment to run next

Hook `ID3D11DeviceContext::ClearDepthStencilView` and snapshot the currently-bound depth
resource **immediately before** forwarding the clear. Then read that snapshot back and check
for structure.

**The vtable slot is 53 — VERIFIED, not guessed.** Counted from
`/c/Program Files (x86)/Windows Kits/10/Include/10.0.26100.0/um/d3d11.h`: within
`ID3D11DeviceContext`, `ClearDepthStencilView` is the 46th declared method (0-based index 46),
plus the 7 inherited slots (3 `IUnknown` + 4 `ID3D11DeviceChild`) = **53**.

The counting method is confirmed by two independent anchors already in the codebase:

| method | header index | +7 inherited | codebase constant |
|---|---|---|---|
| `CopyResource` | 40 | 47 | `CTX_COPY_RESOURCE = 47` ✓ |
| `ClearRenderTargetView` | 43 | 50 | `CTX_CLEAR_RT = 50` ✓ |
| `ClearDepthStencilView` | 46 | **53** | not yet defined |

Two implementation notes:

- To know *which* resource is being cleared, the DSV must also be tracked. Either hook
  `OMSetDepthStencilView`, or read the state via `OMGetDepthStencilState`. Neither hook exists
  in the codebase today — `grep` for `ClearDepthStencil`, `OMSetDepthStencilView` and `DSV`
  in `taaproxy/src/taa.rs` returns only one unrelated comment.
- Snapshot only back-buffer-sized resources, once per frame, or the probe will fire hundreds
  of times per frame and swamp both the log and the frame budget.

**A useful side effect:** if the engine clears depth at the *start* of each frame, then a
before-clear snapshot at that moment yields the *previous* frame's depth — which is precisely
what a previous-depth history buffer for temporal rejection needs. The experiment doubles as
the fix if it works.

**Interpretation:**

- Structure appears -> hypothesis confirmed; adopt the before-clear snapshot as the depth source.
- Still uniform -> the D3D11-level approach is exhausted. Pivot to a Vulkan-side capture, or
  reconstruct depth some other way. Do not keep re-probing D3D11 textures.

---

## 8. Explicitly ruled out — do not re-investigate

Each of these was tested and closed. Re-opening them wastes effort.

- **Temporal accumulation / history blending is broken.** Disproven (§3.1).
- **Wrong depth format pairing.** Disproven from the SDK header (§3.4).
- **DSV/SRV typeless-depth hazard.** Disproven (§3.5).
- **MSAA is still on.** Disproven; every texture is `samples=1` (§3.3).
- **The SRV read path is lying.** Disproven; the raw-byte `CopyResource` probe agrees with it (§3.6).
- **The held buffer is somehow correct and the readback is wrong.** Disproven — two independent
  paths give the same answer.

---

## 9. Historical bug, already fixed, worth knowing about

An earlier version of the enumeration probe stored raw pointers from `CreateTexture2D` with
**no `AddRef`**, then `CopyResource`'d textures the game had already freed. That crashed the
game mid-run. Fixed by `AddRef`'ing every recorded candidate and releasing on eviction; the
build now survives 33,000+ frames.

Lesson carried forward: **any probe that dereferences a texture the game owns must hold a
reference.** A crash from a probe is evidence about the probe, never about the game's depth.

A separate, still-**unexplained** early exit exists (`logs/proxy_s32_depthfail.log`: ends after
`source mirror` with **zero** `resolve #` lines, verbose off). It is a different failure from
the probe crash and should not be conflated with it.

---

## 10. Build and deploy (must be followed exactly)

Always `cargo clean` first. The shader blob is embedded with `include_bytes!` and cargo does
not track it, so a shader change without a clean rebuild silently ships old bytecode.

```bash
cd /c/vibedev/fc3_taa/taaproxy && cargo clean && cargo build --release --target i686-pc-windows-msvc
cd /c/vibedev/fc3_taa && SRC=taaproxy/target/i686-pc-windows-msvc/release/taaproxy.dll
cp -f "$SRC" smoketest_bin/d3d11.dll && cp -f "$SRC" smoketest_bin/dxgi.dll
cp -f "$SRC" "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll" && cp -f "$SRC" "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"
md5sum "$SRC" smoketest_bin/d3d11.dll smoketest_bin/dxgi.dll \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll" "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"
```

All four md5s must match. Kill the game before overwriting or the copy fails on a loaded DLL.
Never touch `dxvk_d3d11.dll` / `dxvk_dxgi.dll`.

Current deployed build: md5 `1855b95e9617e8d93291c558b51976aa`.

Offline gate (fast, no game launch):

```bash
cd /c/vibedev/fc3_taa/smoketest_bin && FC3_TAA=1 FC3_TAA_VERBOSE=1 FC3_TAA_RB=1 FC3_TAA_RAWDEPTH=1 ./smoketest.exe
```

Expect `SMOKE TEST PASS`. **The smoketest cannot exercise depth**: it splits device and
swapchain across the two images, so the `dxgi.dll` image never sees `CreateTexture2D` and its
depth pointer is null. Anything depth-dependent must be verified in-game.

---

## 11. Constraints

- `data_win32/` and saves are read-only. Never start a new game — NEW GAME is the *bottom*
  item under CONTINUE.
- No `winapi` crate; all FFI is hand-declared `extern "system"`.
- Ghidra (`X:\Ghidra`) is a stated last resort.
- The crate is a `cdylib`, so there is no test harness; verification is done with scripts
  under `tools/` plus the smoketest.
- The game runs at lowest settings deliberately, because it competes with the inference engine
  for the same hardware.

---

## 12. The single question to answer

**Can a before-clear snapshot of the bound depth-stencil resource contain scene depth, when a
present-time snapshot of every 1280x720 depth texture provably does not?**

If yes, the TAA mod is unblocked and the same snapshot supplies the previous-depth buffer.
If no, the depth is not reachable from D3D11 under DXVK and the approach must change.