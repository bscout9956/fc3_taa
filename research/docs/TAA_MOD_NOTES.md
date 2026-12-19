# FC3 TAA Mod — Progress Notes (archived session log)

Goal was a working TAA mod for Far Cry 3 on **native Windows D3D11**. Sessions 1–48 run
2026-12-06 → 2026-12-09.

**This is a historical record, not current state.** Current state lives in
`docs/CURRENT-ISSUES.md`; the depth architecture in `docs/depth_architecture_review/`
(stage 7 made `depthsys.rs` the sole authority); binary RE in `docs/GHIDRA_FINDINGS.md`.
Several systems described below have since been removed — DXVK, the dual
`d3d11.dll`/`dxgi.dll` proxy images, the candidate-probe depth path, and CBREAD. Each
entry below keeps the finding and the rule it produced; the narrative, the superseded
hypotheses, and the per-build md5 churn are condensed to their verdicts.

Game: `Y:\SteamLibrary\steamapps\common\Far Cry 3`. **The game is 32-bit (x86)** —
everything is built `--target i686-pc-windows-msvc`. GPU is shared with llama.cpp, so
the operating policy is: keep the game closed unless actively testing, one short
purposeful run per launch.

---

## Durable rules

These outlive the sessions that produced them. Every one came from a real failure.

- **Never hand-write a COM signature or enum value.** Read the arity out of the
  `#define ID3D11DeviceContext_*` macros near the end of `d3d11.h` and count
  top-level commas; check enum values against the SDK too. Every mysterious failure in
  this project was a hand-written constant or signature that looked right. Two traps:
  a naive comma-split of the *declaration* text gives wrong counts for
  `PSSetShaderResources` and friends (SAL annotations contain commas), and let the Rust
  compiler catch the call site you missed by eye.
- **Always build clean, and never deploy one build under only some of the names it
  loads as.** A stale artifact invalidates every conclusion drawn from it.
- **When a statistic looks like a clean fraction, suspect the statistic before the
  renderer.** (The "quarter coverage" bug was a divisor, not rasterisation.)
- **A convention question about a normalized range is settled at the endpoint where the
  two conventions disagree, not where they agree.** For depth that is `depth=0`.
- **A round-trip check alone can never catch a convention error**, because a consistent
  wrong pair is self-consistent. Encode the conversion on both sides and the errors
  cancel.
- **When a resource reads as a constant, check whether anything ever writes it before
  checking whether the view is correct.** An empty buffer and a broken view look
  identical from the consumer side.
- **Any accumulation test needs camera motion or an injected marker.** With a static
  camera the previous frame is nearly identical to the current one, so the test looks
  the same whether accumulation works or not.
- **A guard that rejects must still be reached through the cheap path.** Putting a full
  decode before a dedup check cost 7x framerate.
- **Any diagnostic that is supposed to be a control has to actually disable the thing it
  controls.** A `Jit=0` run that still told the shader to un-invert an offset was not a
  control, so it was useless as a reference.
- **A vacuous pass is worse than a failure.** Count what you tested; refuse to pass on
  zero payloads.
- **Do not judge payload identity from a tail; compute it.**
- **A bounded window has to be bounded by something that cannot stall.** A window bounded
  by a counter that the same defect stalls is not bounded.
- **When a run goes silent, check whether the game is actually still rendering** (two
  screenshots three seconds apart is cheap and decisive). A silent log from a hung
  process is not evidence about anything.
- **`present #` is logged only every 120th present.** Spacing between those lines is 120x
  the real frame interval; an FPS estimate built from them can be wrong by two orders of
  magnitude.
- **Injected keypresses do not register with `GetAsyncKeyState`.** F9 (resolve toggle)
  and F10 (dump gate) must be pressed for real. SendInput works for the game's own menu
  path but not for these polls.
- **Look before concluding.** Several wrong conclusions came from reading a log instead
  of the screenshot in front of it.
- **Never click NEW GAME.** It is visible on the save menu and the Chapter 9 autosave is
  real. Saves are read-only.

---

## Verified facts about the game

### The camera

A per-frame **896-byte** constant buffer carries the camera. Floats 0–15 are
**`P · R` stored without translation**; floats 152–155 are the position with `w = 1`;
float 160 is a second copy of the position.

Decoding `R_row0 = row0/m00`, `R_row1 = -row1/|m11|`, `R_row2 = -row3[:3]` gives rows
orthonormal to 1e-8. The projection is recoverable per frame, not something to hardcode:

| quantity | value | meaning |
|---|---|---|
| `m00 = |row0.head|` | 1.5696854 | FOVx = 2·atan(1/m00) = **65.0°** |
| `|m11| = |row1.head|` | 2.7905520 | `m11 = m00 × 1.777` (16/9, the aspect constant) |
| `m22` | −1.000013 | far-plane limit; `m22 + 1 ≈ 1.3e-5` sits in a denominator |
| `m23` | −0.100001 | `zn ≈ 0.1` |
| `zf = m22·zn/(m22+1)` | ≈ 7993 | finite, and fragile — do not treat as exact |

- **Forward is `−R_row2`.** The decoded row points backward. Rows 0 and 1 return `w = 0`
  because they lie in the camera's image plane, where `w = −z_view = 0`.
- **The sign of `m11` cancels algebraically** — it was listed as open for two sessions and
  is not a question. `vp_prev` is built from the same decoded camera, so negating `m11` in
  the unprojection is undone by the re-projection.
- `vp*pos` must land on `(0, 0, m23, 0)`; measured to 1.6e-12 relative. The camera sits at
  the origin of its own view space.
- **The buffer the resolve publishes is the scene camera.** Changing `FOVScaleFactor` in
  `GamerProfile.xml` from 100.1 to 0.9975 (≈73.15) moved the published projection from
  `m00=0.804380` (102.4°) to `m00=1.307650` (74.8°); the ratio of measured to set FOV is
  1.0230 and 1.0226 — a constant convention offset, not a coincidence. The 65.0°
  projection did not move, so it is a fixed-FOV camera (culling, shadow or reflection).
  **Camera selection was never the problem.**
- `inv(VP)` must be built as `inv(V)·inv(P)`, not by cofactor inversion. `cond(VP) = 4.4e7`
  because `zn=0.1` against `zf≈7993` spans world units of thousands against clip units of
  ~1; in float32 the residual is 0.26 even for numpy's own inverse. Keep `inv(V)` and
  `inv(P)` separate and compose inside the shader, where each intermediate stays bounded.

### Depth

- `D24_UNORM_S8_UINT` is **not** a shader-resource format, so probing it can never
  succeed. The compatible SRV view of a typeless D24S8 buffer is
  **`R24_UNORM_X8_TYPELESS` (46)**. FC3 creates its depth typeless (`fmt=44`,
  `R24G8_TYPELESS`), so 46 is exactly right. A probe rejection at format 41
  (`R32_FLOAT`, `hr=0x80070057` = `E_INVALIDARG`) is the probe working as designed.
- Depth textures appear in creation order: 256×256 helper, **1280×720 (the real one)**,
  1280×720 MSAA variant, 640×360 helper created **last**. A "most recent candidate wins"
  rule lets the half-res helper displace the real one, so selection must be a preference.
- **MSAA must be off.** With MSAA on the world renders into the *multisampled* depth, and
  D3D11 cannot put an SRV on a multisampled resource, so the probe can only find the plain
  buffer — which a post/UI pass clears and never writes into.
- **The engine clears depth twice per frame**: clear, render scene, clear again. Every
  present-time probe was reading the state *after* scene depth had been destroyed. The
  pre-clear snapshot before the second clear holds structured scene depth
  (`(160,166,245,82)`), and its inventory then matches ReShade's exactly.
- **The depth convention is `[0,1]` and the shader is right.**
  `z_view = -m23 / (depth + m22)` gives `0.1000003` at `depth=0` (the projection's own
  near plane) and `7692` at `depth=1`. The `2d-1` variant maps `depth=0` to `-0.05`, which
  is *in front of* the near plane — geometry that cannot exist. `depth=0.5` landing near
  the near plane is correct: depth is non-linear, so half the 24-bit range covers only the
  first few percent of world distance at `zn=0.1`.
- The linearised depth view needs a tuned reference distance, `LINEAR_VIS_FAR = 200` world
  units, not the far plane. At `zf≈7692` every surface in a typical scene collapses to
  near-black. **A black linearised frame is not evidence of a broken depth read — check
  where the camera is first.**
- Rejection histogram in-world (camera stationary, 1280×720, buckets sum to exactly
  921600): **57.8% accept, 41.2% sky** (`depth >= 1`, rejected by design), 1.0% depth
  discontinuity, 0.03% prev clip W, 0% out-of-bounds, 0% reconstruction failure. The
  histogram only means something on a frame the camera is actually rendering the world;
  menu/loading frames read 100% sky.
- The depth test was never truly temporal: `gDepthTex` is the *current* frame's depth, so
  the 1% discontinuity is a local depth-gradient measure, not a current-vs-history
  comparison.

### D3D11 / DXGI constants that were wrong once and are right now

| constant | wrong value | correct |
|---|---|---|
| `ID3D11DeviceContext::Map` arity | 7 | **6** |
| `PSSetShaderResources` / `PSGetShaderResources` arity | 5 | **4** |
| `OMSetRenderTargetsAndUnorderedAccessViews` arity | 7 | **8** |
| `VSGetShader` / `PSGetShader` arity | 3 | **4** |
| `MAP_WRITE_DISCARD` | 3 (that is `READ_WRITE`) | **4** |
| `D3D11_MAP_WRITE_NO_OVERWRITE` | 8 | **5** |
| `D3D11_MAP_FLAG_DO_NOT_WAIT` | 1 | **0x100000** (a flag, OR'd in — mask it off before comparing the type) |
| `DXGI_USAGE_RENDER_TARGET_OUTPUT` | 0x2 (not a usage bit at all) | **0x20** |
| `D3D11CreateDevice` DriverType | 2 (REFERENCE) | **1 = HARDWARE** |
| `CopyResource` return | `HRESULT` | **`void`** |
| `ClearRenderTargetView` return | `HRESULT` | **`void`** |

`Unmap`, `PSSetConstantBuffers`, `OMSetRenderTargets`,
`OMSetRenderTargetsAndUnorderedAccessViews`, `RSSetViewports` and `UpdateSubresource` all
return **void**; `Map` returns `HRESULT`. Verified against SDK 10.0.26100.0.

**Vtable numbering is derived, not guessed.** `ID3D11DeviceContext` is `IUnknown`
(slots 0–2) plus `ID3D11DeviceChild` (`GetDevice`=3 … `SetPrivateDataInterface`=6) plus its
own methods, so **`slot = 7 + position`**. There is no `ID3D10Device` in the vtable.
Verified slots: `ClearDepthStencilView`=**53**, `ID3D11View::GetResource`=**7**,
`ID3D11Texture2D::GetDesc`=**10**, `OMGetRenderTargets`=**89** (guessing from
`OMSetRenderTargets`-adjacent numbering gives 39 and a wrong pointer read),
`CopyResource`=47, `ClearRenderTargetView`=50, `GSSetShader`=23, `HSSetShader`=60,
`DSSetShader`=64, `GSGetShader`=82, `HSGetShader`=98, `DSGetShader`=102,
`SOGetTargets`=93.

Naming trap: `CTX_OM_DS`=36 / `CTX_OM_GET_DS`=92 are the *depth-stencil state*, while
`CTX_DS_SHADER`=64 is the *domain shader*.

Other verified identities:
`IID_IDXGIFactory = {7b7166ec-21c7-44ae-b21a-c9ae321ae369}`,
`IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}`,
`IID_IDXGIFactory2 = {50c83a1c-e072-4c48-87b0-3630fa36a6d0}` (verified from two
independent sources; it is not the GUID one guesses from memory). Factory slot
15 = `CreateSwapChainForHwnd`.

The local SDK has **no** `um/dxgi.h` — only `shared/dxgi.h`, which stops at
`IDXGIFactory1`. mingw-w64 and wine headers are the fallback for DXGI 1.2+.

`DXGI_MODE_DESC` field order is Width, Height, RefreshRate, **Format, ScanlineOrdering,
Scaling** — Format comes fourth, not last.

---

## Dead ends — do not redo

| lead | verdict |
|---|---|
| DXVK as a requirement | Never was one. Removed in session 48; it needed an API-level `CreateSwapChain` shim, its back buffers report `bind=0`, and its strictness shaped code the native chain does not need. |
| `CreateSwapChain` factory slot 10 | Broken in DXVK 3.2 x32 (reaches `D3D11SwapChain` with Format 0), but FC3 builds its swapchain through `D3D11CreateDeviceAndSwapChain`, so it was an **offline-smoketest artifact, not a game blocker**. |
| Dense bind-time CBREAD (`-CbRead 1 -CbCan 1`) | **Hangs the render thread.** `Map(READ)` on a staging buffer issued from inside a `SetConstantBuffers` hook is a blocking sync while the command list is still being recorded. It does not always deadlock (526 and 1348 reads completed before it did), so it is the worst kind of probe: usually works, occasionally freezes the game. Also unnecessary — the CPU-side camera is sufficient. |
| Cheat Engine table `FarCry3_Screenshooting.CT` | Its AOBs target `FC3_d3d11.dll` and **are not present in this build** (0 hits for both full patterns; the 5-byte prefixes are abundant but followed by unrelated bytes). The table targets a different install. |
| `vp_prev` does not carry the jitter its frame used | **Dead.** `take_for_present()` builds `cur = build_vp(cam, jitter_ndc(k))` and stores it as `CAM_PREV`; the patch sign (`row0[j] -= jx*r2[j]` → `ndc.x += jx`) agrees with `build_vp`'s `P[0][2] = -jx`. Both checked by hand against the buffer's actual `P*R` layout. |
| `FC3_TAA_HISTCOPY` role separation | **Did not work.** The copy executes, the texture is created once, the SRV matches — so the RT-write→SRV-read transition hypothesis is dead too. Do not re-try it. |
| "MSAA off makes depth readable" (session 33 addendum) | **Overstated and then disproven.** MSAA is confirmed off (`samples=1` on every depth-bound texture) and depth still reads cleared. The real cause was the double clear, found in session 34. |
| "Camera acquisition stops after the loading phase" | **Disproven** (sessions 37–38). 153/153 consecutive `camframe` samples across eleven minutes of in-world rendering, zero gaps. The premise that motivated CBREAD does not hold. |
| "The widest runtime FOV (102.4°) is the culling camera" | **Wrong** (session 42). The width was the player's own `FOVScaleFactor` setting. |
| MAD A/B: "resolve ON changes the image ~8x more than OFF" | **Withdrawn** (session 47). The resolve costs ~10 fps, so the two arms span a different number of game frames; MAD measures capture cadence as much as image change. The regions also came from 1286×749 window captures against a 1280×720 pair. Do not re-run it as an A/B without first equalising frame rate and capture geometry. |
| Session 38 gate 4 "round-trip stable to 0.000e+00" | **Vacuous.** Every accumulator starts at `0.0` and the loop body skips payloads under 624 bytes, so all payloads were skipped and the PASS was composed entirely of initial zeros. Gates 1–3 stand; gate 4 does not. |
| `check_reproject.py` as engine-camera verification | It is partly self-consistent, not independent — reconstruction and projection share decoded assumptions, so a convention error in both cancels. Its PASS is a unit test. Provenance is the `FC3_TAA_CAMPROV` run. |
| Ghidra static trace of the camera upload site | **Dead end.** Every D3D11 call is a COM vtable invocation; only `D3D11CreateDevice` and `CreateDXGIFactory1` are direct imports. The imported D3DX matrix functions have **0 code callers** — hot-path matrix math is inline/SSE or via pointers. |
| 14 camera-discovery scanners | Removed once the decode was verified in-game (`find_camera.py`, `find_triple.py`, `scan_*.py`, `decode_camera.py`, `inspect_*.py`, `dump_*.py`, `join_*.py`). Mentions elsewhere are history, not live tools. Kept: `vtslot.py`, `sigcheck.py` (FFI guards), `check_vp.py`, `check_vp_inv.py`, `check_reproject.py`, `jitter_check.py` (verification gates). |

---

## Session log (condensed)

### 2026-12-06, sessions 1–7 — baseline, proxy chain, first shaders

- Baseline launch of `farcry3_d3d11.exe` succeeds: direct launch, no DRM prompt, windowed
  1280×720, version V1.06. BitBlt window capture works. No saves found at first — later
  corrected: saves **do** exist under
  `C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\savegames\2608e479-…\46\`, and
  they are read-only.
- Root cause of "LoadLibrary error 126": test code passed non-NUL-terminated `&str` to
  `LoadLibraryA`. Use `CString`.
- Proxy built `+crt-static` so it has no runtime DLL dependencies of its own.
- `GetModuleHandleExA` flag constants were wrong (`FROM_ADDRESS`/`UNCHANGED_REFCOUNT`);
  correct values are `0x4` and `0x2`.
- `GetModuleFileNameA` returns length **excluding** the NUL; slicing `&buf[..len]` failed
  `NotNulTerminated` and produced an empty path. Slice `&buf[..len+1]`.
- `hook_slot` patches the COM **vtable** (shared per class), so the single-context guard
  already covers all immediate contexts of the same class. Do not add per-context hooking —
  it double-hooks and overwrites `ORIG` with your own thunk, causing recursion.
- **Menu-only CB contents are noise** (small integer patterns; score-3.0 colmaj-persp hits
  are false positives). The main menu is a dead end for matrices.
- Synthetic input did not reach the UI at first — but that was because `tools/input.ps1`
  never compiled (`GetWindowThreadProcessId` declared `(IntPtr, IntPtr)`, called with
  `out uint`). All prior "RETURN did nothing" results were invalid. Once fixed, the menu
  path works (see session 37 for the exact sequence).
- **Offline HLSL compile decision:** shaders are compiled offline and embedded with
  `include_bytes!`, not compiled at runtime. DXBC is architecture-neutral, so a blob
  compiled by an x64 host loads unchanged in the 32-bit device. `D3DCompile`'s
  `D3DERR_INVALIDCALL` was non-NUL-terminated entry-point/target literals. The x86 export
  epilogues are `ret 44` (`D3DCompile`) and `ret 56` (`D3DCompile2`) — 11 and 14
  parameters, the full documented signatures.
- Fullscreen-triangle gotcha: the classic `float2 p = float2((id << 1) & 2, id & 2)`
  bit-trick does **not** give uv in [0,1] — visible clip space maps p∈[0.5,1.5], so uv
  lands in [0.25,0.75]. Use an explicit oversized triangle, and set cull mode NONE.

### Session 8 — the stdcall arity bug class

The resolve segfaulted (exit 139) as soon as it ran. The cause was **not** rendering state
but wrong *parameter counts* on `extern "system"` pointers. On i686 `__stdcall` the
**callee** pops the stack, so pushing N args against a function that cleans N−1 leaves
`esp` 4 bytes off and every subsequent stack access misaligned — a silent crash well after
the offending call. Four signatures were wrong (table above), plus `MAP_WRITE_DISCARD`.

`PSSetShaderResources` and `PSGetShader` are the easy ones to misremember: both have a
class-instance out-parameter that "looks optional" and is nevertheless a real argument the
callee pops.

Also fixed: `save_state` called `VSSetConstantBuffers` (slot 7) where it meant
`VSGetConstantBuffers` (slot 72), binding 16 CBVs over the game's vertex shader every
frame; scissor-rect save/restore added; constant-buffer slots dropped 16 → `CB_SLOTS = 14`
(16 exceeds `D3D11_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT` and runs off the end of
the driver's array).

### Session 9 — the segfault was a stale DLL

Three observations were mutually impossible: a string proved present in the deployed DLL
never logged; markers printed for a function whose body was commented out; `eprintln!`
produced nothing in a process whose `log()` worked.

Root cause: the crate shipped as **both** `d3d11.dll` and `dxgi.dll`. Windows loads them as
two independent modules, each with its own statics, each running the full hook chain, both
writing to the same hardcoded log path. The `dxgi.dll` copy was hours stale. The instance
that owns the `Present` hook — and therefore the whole resolve path — is the `dxgi.dll`
one, so every edit made to `d3d11.dll` that session was inert.

**Decisive test:** the same binary under both names, md5s verified equal → exit 0. Slot 72
was never the fault. Because the stale binary masked several fixes at once, the crash cannot
be attributed to one specific change; per the stop-when-solved rule that question is closed.

This hazard is why the proxy now ships as a **single `d3d11.dll`**. A stale `dxgi.dll` copy
in the game dir shadows the real system DXGI and splits the hook chain.

### Session 10 — code-review fixes landed and gated

- **Bounded diagnostic reads.** Both dump sites read a fixed length regardless of resource
  size (`hexn(..., 1024)` after `Map`, `hexn(..., 256)` after `UpdateSubresource`); a CB is
  routinely smaller than 1024 bytes, so this was the likeliest in-game AV. Added a
  `RES_SIZE` cache and `subresource_byte_bound()` derived from the description, box
  dimensions and row/depth pitch. Deliberate choice: **no** `ByteWidth` fallback for the
  tightly-packed case — a heuristic can still over-read.
- **Hook installation verified before claimed.** `hook_slot` returns `bool`, restores page
  protection on every exit path, and re-reads the slot after writing, rolling back if the
  write did not stick. Callers set their guard only after verified success.
- **Back-buffer reference release.** There was exactly **one** unreleased `GetBuffer()`
  (the review's "~10" was wrong and is corrected rather than fixed against a phantom).
  Implemented as an RAII `OwnedRef` guard rather than manual releases, because `on_present`
  has four early returns and an over-release underflows the refcount.
- The factory fallback now `QI`s for `IDXGIFactory2` and releases on every exit path,
  instead of assuming slot 15 is there.

### Session 11 — the black frame was `Draw(0,0)`

`Draw` takes `(VertexCount, StartVertexLocation)`. The resolve called `f_draw(ctx, 0, 0)`,
so **nothing was ever drawn** — and requesting zero vertices is not an error, so DXVK
logged nothing while every state readback said "matches".

An earlier session misread this: it passed `(0, 3)`, saw `SV_VertexID` come back as 3, 4, 5,
and concluded the second argument was not a vertex count. That is **ordinary, correct D3D11
behaviour** — `BaseVertexLocation` is added to the vertex index.

The green screen was deliberate: `const`/`vb` diag modes clear to green so "clear works,
draw doesn't" separates from "RT binding is broken".

**The "quarter coverage" anomaly was a logging bug.** `mean` was exactly `max/4` — 25%
painted. `readback_stats` was extended to report pixel geometry (`painted=N/total`, `bbox`,
a quadrant histogram), which answered it immediately: coverage was always 100%. The
divisor was wrong — `sum[lane]` accumulates one byte per *pixel* but `count` was `w*h*4`.
The earlier "verification" of the mean arithmetic checked stride, pitch, rows and
`chunks(pitch)`, all correct, and never checked the divisor.

### Session 12 — the resolve preserves the complete game pipeline state

`save_state`/`restore_state` had assumed FC3 binds little: two render targets, two
viewports, two scissors. A proxy that promises not to disturb the host pipeline cannot rest
on that. Restoring a shorter array clears whatever the game had bound above the last
restored slot — silent corruption, the worst kind.

- Render targets 2 → **8** slots; viewports and scissors 2 → **16** each. The D3D11 getters
  write `NumViewports`/`NumScissorRects` as *in/out*, so the caller supplies capacity first
  and clamps the count out.
- Vertex buffer slot 0 saved and restored (`CTX_IA_GET_VB`=79 / `CTX_IA_SET_VB`=18).
- Geometry/hull/domain shaders unbound for the resolve and restored after. A tessellation
  or geometry stage the game left bound would **still execute** on our draw — the binding is
  stage state, not per-draw state. Their SRVs, samplers and CBs are deliberately untouched:
  with no shader attached those bindings are inert.
- **Flagged assumption:** VB slot 0 is restored unconditionally, including when it was NULL.
  `IASetVertexBuffers(NULL)` is routine, but the input layout in the same function is
  restored **only when non-null** because `IASetInputLayout(NULL)` crashes DXVK 3.2 x32.
  That precedent means DXVK is fragile about NULL binds in general, so the unconditional VB
  restore is the one place resting on documented behaviour rather than observation.
- **Out of scope by decision:** stream-output targets and compute-shader state. FC3 has no
  stream output on its normal path.
- Honesty point recorded at the time: VB and IL are bound **only in `DIAG=vb` mode**. In
  production the game's own bindings are what the resolve inherits, so the save/restore is
  contract hygiene, not a live-game fix.

### Session 13 — first in-game run; depth is SRV-readable

Readback at 1280×720, `fmt=87`, `pitch=5120`: `in`, `back` and `resolved` are
**bit-identical** with `history_weight=0` — the correct signature for a pure passthrough.
Coverage 100%. Honest caveat: frames 9 and 49 read all-zero on all three buffers (the
game's own loading/fade-in state), so the first ~50 presents carry no image.

Priority 3 separated depth *availability* from depth *resource validity*. A single early
return once `DEPTH_MODE != 0` caused three latent failures: a resolution change kept the
stale SRV, a recreated depth buffer never replaced it, and the 30-present fallback
disabled discovery **permanently**. `probe_depth` additionally refuses a depth buffer whose
dimensions do not match the back buffer (a 640×360 depth cannot reproject onto 1280×720),
and that refusal deliberately does not latch the mode — the real buffer may still be coming.

Depth dedup keyed on `desc.format`; since every FC3 depth texture shares `fmt=44`, only the
first was ever logged, which made "was this texture ever seen?" unanswerable and hid the
640×360 displacement. Dedup now keys on the **texture pointer**, bounded and
clear-on-overflow.

The cross-instance question closed as a smoketest artifact: both DLLs report the *same*
texture pointer in-game, so the hook chain forwards correctly.

**The smoketest is a regression gate, not evidence.** It verifies API correctness without
launching the game, but it cannot speak to real rendering, and its `dxgi` instance never
sees a depth texture — so it cannot test depth selection at all.

### Session 19 — the projection matrix is found; the view matrix is not

The projection was reproduced in two independent runs, always at offset 0 of an 896-byte
buffer. Two independent confirmations it is the camera projection: `m00/m11 = -0.5625`
exactly (−9/16, the reciprocal of 1280×720), and the depth row solving cleanly.

Real 4×4 view matrices exist — orthonormal upper 3×3, last row `[0,0,0,1]`, world-space
translations tracking the player — but the buffer carrying them holds *five* matrices per
dump at different orientations at nearly the same position (a shadow-cascade or probe-array
pattern), and only ~8 samples were ever obtained.

**The structural argument that matters:** a per-frame camera matrix implies a buffer mapped
roughly every frame. No buffer with view matrices was ever observed being mapped per frame.
The buffers that *were* mapped per frame (one hit its 1000-dump cap) turned out to be
constant — 1000 dumps, **1 distinct payload**.

Instrumentation bugs found and fixed, all self-inflicted: a duplicate regex group name that
made the scanner match 0 of 8000 lines and report "no candidates" (a meaningless negative);
the scanner ignoring `usr dst=` dumps entirely; the `cand` budget shared with `cb` so 20
known CBs drained all 8000 before a single widened resource was sampled (a silent no-op,
not a negative); a map-type whitelist chosen with no evidence, which hid **type 1
(`DO_NOT_WAIT`)** until removed; and lowering the `cand` cap to favour the hot tier, which
**starved** it and lost the projection entirely.

### Session 24 — the camera is found: position *and* orientation, per frame

What is actually in the game's memory is a **camera struct**, and the matrix that was wanted
was never stored as one. (Facts and the decode are in "Verified facts" above.)

The blocker was instrumentation, not absence. Two earlier "negative results" were both
budget starvation: `usr_budget()` granted each destination resource **8**
`UpdateSubresource` dumps ever, so a long-lived CB's per-frame camera update was visible
only for its first eight uploads (all during load); and the four tier budgets were drained
by the 13-minute Chapter 9 load, so a 64-second camera drive logged **0** hex payloads.
All five budgets became env-overridable.

The third blind spot was the change detector: the main-menu news carousel animates on its
own and out-diffed a real menu transition, so a full-frame mean-difference threshold stopped
on noise. Change detection is now confined to a box left of the carousel and right of the HUD.

**Input: the click had to be split.** Batched `move + down + up` in one `SendInput` gives a
hover only; `move`, sleep 250 ms, then `down + up` selects. The game samples the cursor on
its own frame, so a move and a button-down inside one injected batch are read as a single
event at the *old* position.

Why the earlier matrix scans missed it: `scan_proj_matrices.py` looks for a *complete* view
matrix or a complete perspective projection. Neither exists here — the translation lives in
a separate float4 and the projection's scales are folded into the rotation's rows. A
structural matrix detector cannot match data that has been deliberately split.

### Session 25 — the camera is wired into TaaParams

**The blocking gotcha: two DLL images, two sets of statics.** The Map/Unmap hooks land in
the image that saw `D3D11CreateDevice` (`d3d11.dll`); the Present hook and therefore the
resolve land in the image that saw the factory (`dxgi.dll`). Those are two separate Windows
images, so a plain `static` written by the decoder is invisible to the reader. The decode
was running the whole time; the resolve simply could not see it. Fixed with a named shared
section guarded by a seqlock.

**Second blind spot: the camera buffer is only written in-world.** At the main menu the
896-byte `type=4` buffers map and unmap normally and read **all zeros** — mapped, never
written. Every earlier "nothing found" run was watching the menu. A zero-filled buffer is
indistinguishable from a guard failure unless the bytes themselves are logged.

**The analytic inverse caught two real bugs before anything shipped:** the accumulator was
indexed transposed, and `inv(V)`'s translation column was `-R^T·pos` when it is **`+pos`**
(V maps a world point to `R·p − R·pos`, so its inverse maps a view point back to
`R^T·x + pos`) — wrong by twice the camera position, not a small error.

### Session 26 — reprojection built; the temporal path was never reachable

`TaaParams::new` sets `resolve = [0.0, 0.2, 0.0, 0.0]` and nothing ever wrote past index 0,
so `gResolve.w` — the flag the shader gates the whole reprojection on — was permanently 0.
Raising the history weight alone would have changed nothing.

Two traps worth remembering:

- **Two game processes can be alive at once.** A stale instance had loaded the pre-rebuild
  DLLs, and because Windows keeps a handle to a renamed file it kept appending to
  `proxy.log` *after* it was rotated — so the rotated file grew and the new run's log never
  appeared. A run that looks silent may simply be the wrong instance writing somewhere
  else. Always confirm exactly one game PID before trusting a log.
- **Ubisoft Connect re-auth blocks the game.** After killing the game, relaunching produced
  no process at all and a login dialog; killing `UplayWebCore` did not clear it.

Also established: **depth rejection masks a broken reprojection.** With rejection on, a
wrong `prevUv` samples depth from the wrong place, the relative-depth test fires, and the
shader falls back to the current frame — so a broken reproject renders as if it were not
there. That is why `FC3_TAA_DT` exists.

**A crash worth remembering:** logging the applied matrices from inside `upload_params`
caused a reproducible access violation in `dxgi.dll` in every TAA-on configuration and never
with `FC3_TAA=0`. Removing that one `format!` fixed it. The mechanism was never identified.
The existing `taa: cam #N` line already reports `valid=` from a call site that is known
stable — prefer that over adding logging to the resolve's upload path.

### Session 31 — the camera-selection blocker, and the jitter derivation

Analysing a 28-minute run offline (649 published samples) showed the decode and the
cross-image plumbing already worked in-world. What broke was that `publish()` is
last-write-wins: once the real camera stopped updating, an *unwritten* buffer holding the
identity camera took the slot and held it for 21 minutes. `decodes` froze while `rejects`
kept climbing — that is the signature.

The fix is a guard, not a selection rule: FC3's world coordinates run into the thousands, so
a position of exactly `(0,0,0)` is an unfilled buffer, not somewhere the player stands.

**Where the jitter offset goes is the part that is easy to get wrong.** The stored buffer is
`P*R`, so its row 0 head is `m00*R_row0`; adding a constant to element `[0][2]` scales with
that element's z, which shifts by depth and **warps** the image instead of moving it. What
moves a pixel is a term multiplying `w`, and `w = -z_view = R_row2 · (pos - world)`, so the
offset must be spread across the row in proportion to `R_row2`:

```
row0[j] += A * R_row2[j]   ->   clip.x += -A*w   ->   ndc.x -= A
```

The shader inverts `+jx`, so **`A` must be `-jx`**. This was derived twice and backwards
once; `tools/probes/jitter_check.py` now measures both signs instead of asserting either.
The inverted sign is ~2.3e-3 ndc error — about three pixels of smear at 1280 wide, enough
to turn TAA into the smear it exists to remove.

`vp_prev` needs no separate handling: the jitter is baked into the matrix that becomes the
*next* frame's `vp_prev`, so each stored matrix already carries the offset its own frame
used, and `gJitterPrev` stays zero. A resource is stamped with the frame it was last patched
for, because a buffer mapped twice in one frame would otherwise accumulate and double the
offset.

**Not established, and not to be claimed:** that the measured high-frequency-energy
reduction is aliasing removal rather than detail loss. Both lower high-frequency energy,
and strong-edge density falls 4.8x between no-jitter and jitter — uncomfortably close to
what over-blurring would do.

### Session 32 — the depth convention, and the patch that was corrupting the game

Two genuine defects, both found from an outside review rather than instrumentation, and both
sitting under everything measured in earlier sessions.

1. **The depth reconstruction used the wrong NDC range** (`zNdc = depth * 2.0 - 1.0`, an
   OpenGL-range assumption). D3D11 depth buffers hold NDC z directly. Every scene point was
   reconstructed roughly **half as far from the camera as it really is**, so parallax was
   wrong whenever the camera moved — which reads as image-wide softness rather than edge
   ghosting. See "Verified facts" for why the near plane settles it and the far plane
   cannot.
2. **The jitter patch wrote into buffers that are not the camera.** `patch_jitter` ran on
   every mapped buffer of at least `MIN_LEN` bytes, and its only structural check was that
   floats 12..14 were non-zero — despite a docstring claiming the guards "reject the shapes
   that cannot hold" a camera. They do not. Shadow matrices and other uploads share this
   path, and because dedup is keyed per resource per frame, a *different* buffer took the
   offset on different frames. Isolated by A/B on one build: the only difference was
   `FC3_TAA_JITTER`, and the artifacts (palm-tree shadows spazzing, polygons stretching into
   hard-edged slivers, canopy blockiness) disappeared. The fix reuses `decode()`'s own
   verdict.

**The ordering of that guard cost 7x framerate.** Putting the decode *before* the dedup
check meant a non-camera buffer never short-circuits, so it paid a full 156-float read
through `read_volatile` — which the compiler cannot cache or vectorise — on every Unmap,
forever. Measured on the same build and scene: decode-before-dedup **15.6 FPS**,
dedup-before-decode **60.5**, dedup then a 5-read shape hint **92.1**, after the scene
finished loading **120**. The shape hint tests the cheapest guards first (`pos_w == 1.0`, an
empty w column, `m23` in range) so only a real candidate pays for the full read.

### Sessions 33–34 — depth: empty at present time, reachable before the clear

Session 33 proved **history feedback works, to within one byte**, with a one-frame pulse
that isolates feedback from everything else (no camera motion, no jitter, no matrix
precision, no depth). `gResolve.z` became a diagnostic *mode* rather than a boolean:

| `FC3_TAA_SHOWDEPTH` | mode |
|---|---|
| `0` | off |
| `1` | depth painted to output as grayscale |
| `2` | reprojection validity mask (green = geometry, magenta = rejected as sky) |
| `3` | history feedback pulse |

The pulse repeats every 45 frames rather than firing once, because **at 120 FPS a single
pulse decays over roughly 17 frames (~0.14 s), shorter than a screenshot round trip** — a
one-shot marker would be missed and "no marker seen" would prove nothing.

Session 33 also found depth reading 1.0 everywhere, and ReShade's Generic Depth enumeration
explained why: **MSAA was on**, so the world rendered into the multisampled depth, which
cannot carry an SRV. The plain 1280×720 buffer the probe could reach was a post/UI pass that
never receives scene depth. Turning MSAA off was predicted to fix it — **that prediction was
later disproven** (see dead ends).

Session 34 then measured that at present time *no* 1280×720 depth-stencil texture holds
scene depth: of 8 candidates, four read `(0,0,0,0)` and four `(255,255,255,0)`, both
perfectly uniform across all 921,600 pixels. A written depth map cannot be uniform. The
contradiction: ReShade, on the Vulkan side and *after* DXVK, does see usable depth. So the
gap was about *when* the snapshot is taken, leading to the before-clear hypothesis.

**The before-clear experiment succeeded.** A `ClearDepthStencilView` hook at vtable slot 53
showed the 1280×720 depth texture is cleared twice per frame, and the two pre-clear
snapshots are completely different: before clear #1 `(255,255,255,0)` (cleared), before
clear #2 `(160,166,245,82)` — **structured, non-zero stencil**. The engine clears depth,
renders the scene into it, then clears it again. The depth was never inaccessible; it was
only ever unreadable at the one moment being sampled. The smaller buffers show structure
too, and their inventory then matches ReShade's exactly — resolving the discrepancy where
`CreateTexture2D` enumeration had missed them.

Two implementation notes: snapshots are armed by a **countdown** set by the F10 marker rather
than by frame number (frame arithmetic is the wrong tool — the operator cannot time a press
to a frame, and `RESOLVES` is stored as `n+1`, so a `+1` pushed the gate one frame past the
target); and the clear hook is installed under its own guard, deliberately outside
`install_context_hooks`, which is all-or-nothing and would double-hook slots that already
succeeded.

The next step that follows: copy depth into a persistent texture before each clear of a
back-buffer-sized depth resource. Since the *last* clear of the 1280×720 buffer each frame
is the one whose pre-state holds scene depth, "copy before every clear, last one wins"
leaves the persistent buffer holding the current frame's world depth by Present — no
clear-index heuristic required.

**Verified visually:** `SHOWDEPTH=1` in-world renders the near weapon as a dark silhouette
with foliage structure faintly visible over a white sky — near dark, far white, the
expected non-reversed convention. `SHOWDEPTH=4` (linearised) reproduces ReShade's
`DisplayDepth` distribution, which settles that the depth **data is correct and usable**;
the whiteness in mode 1 was the raw nonlinear hardware depth mapping, not a capture defect.

The bug that stopped it working the first time: the capture was wired into the image that
saw `D3D11CreateDevice`, while `BACK_W`/`BACK_H` are set in `on_present`, which runs in the
image that hooked `Present`. So the size gate compared against `BACK_W == 0` and silently
rejected every clear. Fix: hook the clear from the image that runs the resolve too. Hooking
the same context twice chains through, so each image captures once.

### Session 35 — the jitter instrumentation found a broken pipeline, not a tuning problem

`PATCH_OK`/`PATCH_SKIP` had to move out of `static` atomics into the shared section:
`hook Unmap` is installed in only one image while the `cam #N` line reporting the counters
is emitted by the other. A local counter would read zero exactly where it is needed.

Two counters froze in four independent runs, and every camera decode milestone landed at
**present ≤ 2280** — roughly 19 seconds in, the menu/loading phase. The player walked out of
the container and took the wing suit high over the ocean, and the published camera never
budged while the captured frame showed a completely different view.

**Consequence: the resolve had been reprojecting against a loading-screen camera for the
entire session.** Every quality judgement made before this was produced with a stale
view-projection matrix.

Two corrections to earlier notes in the file: "camera frame adjacency confirmed,
stale-matrix pairing ruled out" was **wrong** — `cam_frame` is a local present counter, so
its adjacency was true by construction and proved nothing about buffer freshness; and the
rejection histogram **does not certify reprojection**, having been measured with a camera
that was neither moving nor matching the scene.

What the probes ruled out: the `UpdateSubresource` probe fired but produced **zero** camera
decodes; the 7,924,000 width-unknown skips in Unmap are all `ID3D11_BUFFER` QueryInterface
failures, i.e. textures, not the camera CB; and persistent-mapped records do exist (the
engine does call `Map` repeatedly in-world) but 511 of 517 scans returned `ERR pos_w`.

**Session 35b — the lifecycle experiment refuted the "never unmapped" hypothesis.** Maps and
unmaps balance to within one event across 10.4 million pairs, with
`remap_before_unmap = 0`. The width histogram then found the 896-byte buffers — the
camera's own size — mapped and unmapped in-world at ~17,000 per 100,000 maps. **But they are
empty:** all zeros at Unmap time, mapped with `type=4` (WRITE_DISCARD) and never written.
They are decoys, not the camera.

### Session 36 — code review: three real defects fixed

Most review claims did not survive contact with the build; three did.

1. **`subresource_byte_bound` overread a row and a slice.** MSDN is explicit that
   `D3D11_BOX` right/bottom/back are *exclusive* — "one pixel past the end of the pixels
   that are included". The `+1` overestimated a value that sizes a slice built straight
   from `p_src_data`, so it could read past the caller's array. Diagnostic path only, but a
   genuine memory-safety defect.
2. **The jitter patch wrote into read-only mappings.** Now gated on a writable kind, with
   the `DO_NOT_WAIT` flag masked off before comparing the type. Not theoretical: the
   verification run logged `jitter patch refused … type=1` — a real read-only mapping
   reaching the patch path. Map-type census over one run: `type=4` ×34838, `type=1` ×199,
   `type=5` ×94, `type=2` ×30. Previously all of those would have been written to.
3. **Two comments described code that no longer exists** — one claimed CB readback "stays at
   Present" because bind-time readback faulted (logs disprove it: thousands of successful
   reads), and one gave wrong enum values.

Added: a publication frame stamp (`OFF_PUBFRAME`=100), so a frozen `pubframe` under a
running `nxt` is a stale camera visible on one line; `CAM_PREV` and its frame index made one
structure under one lock, because a reader could pair a matrix from one frame with an index
from another; and a compile-time 32-bit assertion next to the u32 pointer serialisation.

Claims checked and **rejected**: `CreateFileMappingW` needs `INVALID_HANDLE_VALUE` not NULL
(**wrong** — a NULL `hFile` means the section is backed by the system paging file, which is
legal, and the section empirically works); CB slot pointers truncated to u32 (not a bug on
an i686 target); `OFF_VALID` never reset (harmless — a fresh pagefile-backed section is
zeroed by the OS); `patched_frames` grows unbounded (bounded in practice, addresses are
recycled).

Left alone rather than fixed blind: jitter accumulation on a reused buffer (whether FC3
rewrites the projection before every patch is unmeasured; note the decode's orthonormality
check is accidentally self-limiting here — a second application puts `row0·row2` at ~7.8e-4,
still under `ORTHO_TOL = 1e-3`, but a third exceeds it); and moving the dedup `insert` after
the shape check (the 7x regression came from exactly this kind of per-Unmap cost).

### Session 37 — the camera is reachable at draw time, and the window that never closed

A dense bind-time CBREAD run produced 526 payloads of which 24 decoded as a valid camera,
and the decoded position **matched the CPU-side camera the resolve published in the same
run** — an independent cross-check, because a garbage payload does not reproduce another
subsystem's camera position to one decimal place.

**What it does not prove:** every decode carried the *same* position and every read in the
burst carried the same frame stamp, so the run establishes that a camera is reachable at
draw time but **not** whether that buffer is updated per frame. It could not tell "updates to
the same value" from "never updates" — and that distinction is the whole question.

**The window that never closed.** 1914 readbacks in half a second, every one a forced GPU
sync, because the dense window's termination condition depended on `camera::frame_index()` —
the one counter that was broken. With it stalled, `cur.wrapping_sub(start)` never reached the
limit, the window stayed open, and the throttle was silently off for the rest of the run.
Fix: bound the window by a local bind counter and a wall-clock deadline, whichever lands
first; `frame_index()` becomes an observation, not a bound. Every logged payload also gained
a `seq=`, a plain monotonic readback counter, because `frame=` alone cannot order reads.

**A measurement trap, recorded so it is not repeated.** The log tail looked like
byte-identical payloads across different `cb` pointers at different sizes with `ms=0`, which
reads like a stale staging buffer being re-mapped. It was an artifact of how it was looked
at: comparing the *last* payload retained per size shows the sizes genuinely differ. The
identical-looking tail lines were repeated reads of the *same* buffer at the same instant.

Four defects fixed earlier in the session: `cbslots_write` did a full `std::fs::write` on
every bind, unguarded by the dump gate — dozens of disk writes per frame, holding the game
at ~1 FPS (the comment had always claimed the I/O was bounded; nothing enforced it);
`cbcan_gate()` was called before the dump-gate check and burned its whole frame window on
binds that read nothing; injected keypresses do not register with the F10 poll, so a timed
arm was added; and a **crash from a stale `logs/cbslots.bin`** — the record outlived the
process, so a later run read `dev`/`ctx` pointers belonging to a *previous* process and
called `CopyResource`/`Map` on them. Fixed by writing the PID into the record and rejecting
on mismatch.

**Menu navigation — solved, use this exact sequence.** Clicking SELECT by coordinate failed
twice; **Enter-twice worked**.

```bash
P=./harness/.venv/Scripts/python.exe
$P tools/ui_click.py $PID 707 292 --settle 600   # STORY
sleep 2; $P tools/ui_click.py $PID 0 0 --key 0x0D --mode sendinput
sleep 3; $P tools/ui_click.py $PID 662 293 --settle 600   # CONTINUE -> save dialog
sleep 2; Enter ; sleep 3; Enter ; sleep 3; Enter
```

Loading takes 2–3 minutes; in-world by roughly 150–175 s. The save dialog reads
SAVE 3 / CHAPTER 9 / DR. EARNHARDT'S MANSION / SURVIVOR. SELECT is at screen (1037,683),
CANCEL at (1162,681).

**Addendum — the dense scan hangs the game.** The follow-up run produced 1348 readbacks in
about 356 ms and then everything stopped for 178 seconds. The game was not merely quiet: two
screenshots three seconds apart were **byte-identical**, the process was `Responding=True`
but stopped accumulating CPU, and the NVIDIA overlay's own frame graph reported
`max: 240019.3 ms` — a single 240-second frame. **The render thread is hung, not idle.**
Ruled out first: the line budget (no `LOG BUDGET EXHAUSTED` line was written) and a full
disk (116 GB free) — though note `log()` discards write errors with `let _ =`, so a full
disk would have looked exactly like this.

Mechanism, stated as a hypothesis and not a verified fact: `readback_cb` issues `Map(READ)`
on a staging buffer from *inside* a `SetConstantBuffers` hook. That is a blocking sync issued
while the command list is still being recorded on the same thread. The GPU cannot finish work
the CPU has not finished submitting, and the CPU will not submit until the sync returns.

This also **revises the earlier diagnosis**: the likelier cause of the stalled
`frame_index()` is this hang, not an independent defect in the counter — `OFF_NXT` is only
moved by `advance_frame()` in Present, so a hung render loop stops it as a consequence. The
window-bound fix is still correct and necessary, but it does not address the hang and should
not be read as a fix for it.

**Course correction — the CPU-side camera is live.** Parsing every `taa: cam` line: 130/130
and 23/23 consecutive `camframe` samples across nearly eleven minutes of in-world
rendering, **zero gaps**, with `patch=ok` reaching 220,743. Gate 3 verified separately by
driving the game: idle holds position exactly while `pubframe` advances, W moves it
Δ=(−1.7,+4.7,0), S moves it Δ=(+2.0,−7.7,0) — opposite sign, and position returns to stable
after each. The premise that motivated CBREAD does not hold.

What this does **not** establish: consecutive frame stamps are not proof that the matrix
*values* belong to the right frames, and gate 4 (geometric correctness) is untouched. The
remaining aliasing is therefore more likely a *reconstruction quality* problem than a camera
problem — the opposite of the working assumption for most of the project.

### Session 38 — the camera never stopped working; gate 4 was vacuous

The first ~1030 resolves publish no camera at all, which reads like a permanent failure and
is not one: the camera is first consumed between resolve #900 and #1200, and before that
`subscribe()` returns `None`. After acquisition it holds **exactly** — `pubframe` advances
+300 per 300-resolve step across five consecutive samples, one increment per resolve, no
stalls, `valid` never flipping back.

**The `pubframe` vs `present` gap was two counters, not a bug.** `present #N` is
`FRAME_COUNT`, incremented on every Present from process start; `pubframe` and `nxt` both
read `OFF_NXT`, which only `advance_frame()` moves — and that call sits at the *end* of
`take_for_present()`, after the `subscribe()` early return. So the camera counter starts at
zero and only begins ticking at first acquisition. The code comment states the intent:
*"Advance only once the frame has been consumed, so a present that finds no camera does not
skip an index the patcher is still using."* Nothing to fix.

**CORRECTION — gate 4 was never verified.** `check_reproject.py` printed
`PASS: round-trip stable to 0.000e+00` having tested **nothing**: every accumulator starts
at `0.0`, and the loop body skips any payload under 156 floats (>624 bytes). The resources
used were 608 bytes and 128 bytes, so all were skipped and the loop never ran. **A vacuous
pass is worse than a failure**, and this one was reported as verification of a gate.

The resource the resolve names as the camera is 896 bytes and long enough to decode — but it
does not decode, and the reason is more interesting than truncation. Its 224 floats contain
only 21 nonzero values, and they are not a matrix: `1280`, `720`, `1/1280`, `1/720`, `4095`,
`-4094`. **That buffer is a viewport/resolution constant buffer, not a camera.** The fix:
`check_reproject.py` now counts what it tested and refuses to pass on zero payloads.

Gates 1–3 stand (they rest on `camframe` adjacency, the climbing `patch=ok`, and the
camera's orientation changing — none of which depends on that script). Gate 4 does not:
there is no dumped payload from that run containing a full camera matrix.

**Sky reprojection was implemented** on the strength of gates 1–3: `ReprojectSky()`
reprojects a sky pixel as a *direction* with `w = 0`, so the translation column contributes
nothing and only rotation moves it. New reason codes `R_SKYDIR` (white, accumulates) and
`R_SKYHIT` (orange, sky ray landing on geometry) split the old unconditional `R_SKY` so the
histogram keeps sky separable. Not validated in-world at the time.

**Session 38b — provenance diagnostic.** The dumped payloads cannot decode as a camera
(verified against the decoder's own guards: every one has `m00 = 0` and `pos = (0,0,0)`),
so the camera values the resolve publishes did not come from any payload in that log. The
dump is heavily sampled — 127 payload lines out of 12,233 `map` lines for that resource — so
the camera-bearing mapping was simply never captured. **The absence of evidence here is a
limitation of the dump, not proof of a defect.** Hence `FC3_TAA_CAMPROV=1`, rate-limited to
the `taa: cam` cadence, carrying `cb_vs_struct_maxdiff` (the mapped buffer read *back* and
compared against the struct that filled it — not the struct compared with itself, so it
covers the memcpy and the transpose), `invVxV_minus_I`, and `VP_at_pos`.

`check_reproject.py` also had its per-payload figures fixed (they were cumulative, so each
payload's printed line reported the running worst across all payloads so far) and its scope
narrowed in the docstring: it is partly self-consistent rather than independent, the sky
rotation test proves *sensitivity* not correctness, and jitter conventions are untested
because nothing calls `reproject_sky` with nonzero `jx`/`jy`.

**Session 38c — provenance CLOSED.** Across 59 samples: `cb_vs_struct_maxdiff` **0.000e0
59/59** (rules out a transpose, memcpy or ordering slip), `invVxV_minus_I` **1.192e-7 59/59**
(float32 epsilon), `VP_at_pos` `(0, 0, −0.100098, 0)` with x and y *exactly* zero (the
strongest single number here — rotation and translation are mutually consistent, which a
mismatched pair would not produce), `finite` true 59/59, `temporal` on 59/59, and a stable
`res`. **The chain `resource -> decode -> publish -> constant buffer` is intact and
lossless.**

**Not resolved:** whether those matrices are the ones the *game* rendered the frame with.
Provenance proves the pipeline is faithful; it cannot prove the source is the rendering
camera. Note `res=` differing between runs is ASLR across processes, not a different buffer —
the projection scalars are identical.

### Session 39 — Ghidra targeted RE of FC3_d3d11.dll

Full results, pseudocode and verified-vs-inferred marks are in `docs/GHIDRA_FINDINGS.md`;
this is the summary only. Ghidra 12.2 headless, full analysis ~32 min on 6 cores, then
phases E/F re-run against the saved program with `-noanalysis` (~12 s each).

**Method that worked:** PE imports → IAT xrefs → shader-parameter registry strings → manual
`.text`/`.rdata` byte-scan for the string addresses → block-base-global xrefs. Ghidra's
reference manager had **no** refs to the registry strings (custom engine pointer table), so
the manual byte-scan is what actually found the code.

- **Q1 — camera buffer (structural).** The camera matrices live in the
  `CViewportShaderParameterProvider` block. Registration maps names→offsets:
  `ViewProjectionMatrix`@0x090, `ViewRotProjectionMatrix`@0x220 (the proxy's P·R),
  `CameraRight/Up/Direction_FOVDeg`@0x370/390, `CameraNearPlaneSize`@0x410, and
  **`CullingViewProjectionMatrix`@0x740** — scene VP *and* culling VP in one block. The
  proxy's 896-byte CB is a packed upload subset (block offsets ≠ CB layout). The exact
  `Map`/`UpdateSubresource`/`VSSetConstantBuffers` site is **not statically traceable**.
- **Q2 — matrix construction: verified dead end statically.** The registration function
  builds only metadata; the per-frame fill function does not touch the block-base global.
  The imported D3DX matrix functions have **0 code callers**.
- **Q3 — jitter: settled, the game never jitters.** AA is spatial FXAA only; previous-frame
  matrices feed **motion-blur** velocity reprojection, not TAA; `WorldViewProjectionMatrix`
  belongs to a post-FX region-blur provider. No TAA/temporal/jitter parameter surface
  exists. **The proxy's `Unmap` patch is the only jitter source — no double-application
  risk.**
- **Q4 — depth: partially answered.** The provider carries `DepthVPSampler`@0x4d0 /
  `ResolvedDepthVPSampler`@0x4e0; the registry has `OffscreenDepthStencil`,
  `ReloadDepthStencil`, `gfx_useFastHiZStencilReload`. The creation/clear chain is not
  statically traceable.

Also corrected an address bug: the first raw scan reported **file offsets as RVAs**
(`.rdata` rva = file_off + 0x1a00); `tools/research/fix_rva.py` re-derives them from the
section table.

### Sessions 40–40b — the gated camera-selection experiment, and its design flaw

`FC3_TAA_CAMSEL` made `publish()` run only for resources the driver bound to a hooked
VS/PS constant-buffer stage, instead of every decode winning by arrival order. Jitter
already covered every decoded camera CB, so selection was the only open question.

**The bound filter did not discriminate — a design flaw, not a result.** Every resource
logged `bound=0` on decode #1 and `bound=1` on decode #2, because `CB_SEEN` is a
**lifetime** `HashSet` ("ever bound"), not a per-frame signal. The gate therefore filtered
exactly 4 events and published everything else; as built it cannot separate the three
projections. The fix is a per-resource **last-bind frame** stamp compared against
`frame_index()`, while `CB_SEEN` itself stays a lifetime set (six other call sites gate dump
budgets on that question).

**Rejects became attributable.** 5.15M rejects were spread over 315 resources with only
first-rejections logged, so the run could not say what was being rejected *during gameplay*
— and a buffer that decodes at scene init and starts failing in-world is precisely what a
first-only log hides. `REJECT_LOG_EVERY = 4096` re-logs each resource's rejection with its
current guard values.

**The lead this surfaced:** two 896-byte type=4 buffers *were* rejected during steady
gameplay carrying camera-shaped content — the same two projections as the decoded cameras —
but failing `why=pos_w` with `pos_w=1.0698775` where the accepted cameras have `1.0000299`.
If the in-world camera buffer trips that guard, the guard is wrong, not the buffer.

**Not verified — the gate's own path.** The smoketest never Unmaps a camera-shaped buffer, so
the bound-filter branch has never executed. Do not read a null result from this experiment
as evidence about camera selection until a run actually decodes.

### Session 41 — root cause of the stale camera: the `pos_w` guard

`decode()` opened with an **exact** float equality: `if f[POS_IDX + 3] != 1.0`. The
recurring reject log attributed 6.3M rejects to a single 896-byte buffer failing **only**
that test, while carrying exactly the scene camera's projection scalars.

**Proof that the field is not a `w` component.** Printing floats 152..156 shows
`-1925.7979, 2400.4487, 188.1833` — exactly the camera position — followed by `1.08590` and
`0.96807`. Floats 152–154 **are** the position. Float 155 is not a `w`: it *changes every
sample*, differing in the last mantissa bit, and the buffer that decoded during scene init
had it at exactly 1.0 **only by coincidence**. The guard was passing on a coincidence and
failing on the real camera. `pos_w_tol()` (`FC3_TAA_POSW`, default 0 = the original exact
test) replaces it.

**Verified, `FC3_TAA_POSW=0.25`, in-world, camera driven:** `decodes` went from 15,933 (one
burst, then nothing) to **1,464,711 and climbing**; `pubframe`/`nxt` from `45`/`6451` (4000
frames stale) to `6327`/`6328` (fresh every frame); the camera tracks the player for the
first time.

**Second bug, same root:** `camera_shape_hint()` carried the identical `== 1.0` test, so
`patch_jitter` logged `shape hint failed` **on the very buffer that decodes** and `patch=ok:0`
every run — the sub-pixel offset was never written to the camera at all.

**New, unexplained at the time:** camera upload was intermittent per run — one run uploaded
every frame, two others uploaded nothing at all, with rejects dominated by a buffer whose
position row is entirely zeros (`why=norms`, an unwritten CB). Same build, same env, same
in-world state, different outcome. So the `pos_w` fix removed one blocker and there was a
second, separate cause still unidentified. (Sessions 37–38 later disproved the "stops
working" premise outright.)

### Session 42 — the scene camera is identified

See "Verified facts" for the FOV table. **The projection that moves with the setting is the
one we publish**, and the ratio of measured to set FOV is constant to 0.04% — a convention
offset, not a coincidence.

Consequences: `docs/GHIDRA_FINDINGS.md` §6's leading explanation for the three-cameras
question is **wrong** and should not be used to justify FOV-based selection; the 65.0°
projection is a fixed-FOV camera (culling, shadow or reflection), not the player camera; and
**camera selection was never the problem.**

**Still open:** the orientation decode. The same driven camera reported `pitch=-79.4` in one
run while the screen showed a level horizon, and `pitch=+40.2` after a horizontal-only turn.
Rows 0/1 of this buffer are projection scales, so treating row 2 as the view axis is an
unverified assumption; if the orientation is wrong, reprojection is displaced off-centre and
grows with distance — which is the shape of the mountain artifact. **Unverified.**

### Session 43 — every observable gate passes, yet the jitter is not cancelled

With the session-41 fixes the mod has a visible effect for the first time: distant mountains
jitter and F9 toggles it. Five gates tested, all passing: resolve output reaches the screen
(`-Diag const` → magenta); depth rejection is not the blocker (`-Dt 100` → no visual
change); the depth SRV holds geometry (`SHOWDEPTH=2` green over all terrain, magenta only in
sky); reprojection does not discard geometry (`SHOWDEPTH=5`); and bindings are correct
(`n_srvs=3 wanted=(cur,hist,depth) bound=(1,1,1)`).

**Correction to an earlier claim in that session:** the `-Rb 1` readback showing identical
`in`/`resolved`/`back` only sampled frames 0, 1, 49 and 299 — all **menu** frames taken
before the in-world click sequence. It says nothing about gameplay and must not be read as
"the output equals the input".

**The `vp_prev` hypothesis is dead** (see dead ends). The jitter bookkeeping is correct.

**History does not feed — measured three ways.** The mode-3 pulse had never been measured at
a rate that could see it; a 55-captures/s loop against a ~85-resolves/s game resolved the
45-frame period rather than aliasing it. At `w=0.9` the pulse holds for ~1.5 frames where a
retained marker should hold ~28. At `w=1.0` the screen *is* history, yet it still showed the
live current view through a continuous pan — a feeding loop at `w=1.0` cannot do that; it
would freeze. Panning during capture at `w=0.9` produced no ghost and no trail, which
identical-UV history sampling at 0.9 would smear.

Ruled out by direct measurement: resource aliasing (a new `[ident]` line shows all four
textures distinct), SRV binding (`bound=(1,1,1)`, and `hist_srv` alternates between parity
slots frame to frame), double run per frame (`present #28560` vs `resolve #28500`, 1:1),
cbuffer layout, draw state, stale bytecode, and history weight.

Two surviving hypotheses: **A** — history never holds the previous frame, in which case the
scene would be visibly contaminated by stale/blank history at `w=0.9`; it is not. **B** —
`gResolve.x` does not reach the shader, in which case the resolve is a pure copy of the
current frame, matching the clean image, the single-frame pulse and the jitter with no
contradictions. **B is the better-supported one.**

### Session 44 — `FC3_TAA_HISTCOPY` role separation: did not work

History got its own texture with a single role: `BIND_SHADER_RESOURCE` only, never bound as
a render target, written once per frame by `CopyResource(histcopy <- render_tex)` after the
resolve draw. Rationale: the ping-pong textures are each written *and* read as the same
resource across frames, so if an RT-write→SRV-read transition were not resolved, the sample
would hand back the current frame.

**The fix did not change the behaviour.** Magenta reaches 99.4% coverage on the pulse and is
gone the next frame; the copy executes, the texture is created once, the SRV matches. So the
transition hypothesis is dead too. **Do not re-try role separation.**

Two real defects found while verifying: `CopyResource` returns `void`, not `HRESULT`, so
declaring it `-> HRESULT` read whatever the callee left in EAX and every copy logged a
pointer-shaped "failure" (`hr=0x2ea4d670`) that looked like a wall of errors and meant
nothing; and the `hist` readback read the wrong texture when the gate was on.

**The finding that matters most: `SHOWDEPTH=3` disables real TAA entirely.** The mode-3
branch returns before the reprojection and history logic. While it is set, the resolve is a
passthrough plus a magenta pulse; none of the real temporal machinery runs. Consequences:
mountains jittering during a `SHOWDEPTH=3` run is **expected, not a regression**; the pulse
test is still valid for *history feedback*; and **every run in sessions 42–44 used
`SHOWDEPTH=3`**, so the real TAA path had never been observed with the current build.

**Session 44b — two ABI/init defects fixed.** `ClearRenderTargetView` also returns `void`
(confirmed against `d3d11.h`; no practical effect, but the declaration and comment were
wrong). And `HIST_COPY_TEX` was undefined before its first sample — `ensure_history` clears
only the two ping-pong RTVs while `ensure_hist_copy` creates the SRV-only texture
afterwards, so the first resolve sampled whatever VRAM the allocation reused, and
`clear_history()` never reset it. Fixed with `seed_hist_copy()`, which copies the freshly
cleared ping-pong slot 0 into the copy texture; called at the end of `ensure_hist_copy` and
at the end of `clear_history`.

### Sessions 45–47 — the MAD argument, and its withdrawal

Session 45 ran with **`SHOWDEPTH` unset** so the real TAA path executed for the first time,
with camera acquisition solid (`decodes=1339089`, `pubframe` tracking `nxt` every frame). It
measured mean consecutive MAD over a mountains+sky region: **ON 0.388, OFF 0.045** — and
concluded the resolve was oscillating without cancelling the jitter.

**That argument is withdrawn** (session 47). The resolve costs about 10 fps, so consecutive
captures span a *different number of game frames* in each arm; MAD measures capture cadence
as much as image change. The regions also came from 1286×749 window captures against the
operator's 1280×720 pair, so the coordinates were not comparable.

Session 46 fixed three real temporal-accumulation defects — **none of them the cause of the
shimmer**, and MAD was unchanged within noise (0.3745 vs 0.388):

1. **Stale cameras accepted as current.** `take_for_present()` rebuilt `inv_view_cur` from
   the last published camera whether or not a new upload had arrived. Added a publication
   stamp so `PresentMatrices` carries `stale: bool`, and `upload_params` forces
   `resolve[0] = 0` for that frame. Verified live: `stale=no` throughout with
   `decodes=1043984`, so the guard is live and correctly not firing rather than
   silently always-true or always-false.
2. **Cleared history blended as valid.** `clear_history()` fills black and the shader blends
   it as soon as reprojection succeeds, so startup, resize and resume rendered at roughly
   `(1 - history_weight)` brightness. Added `HIST_VALID` with a `swap(true)` gate: the first
   resolve after any clear gets weight 0, the next uses the real weight. The ordering works
   out correctly rather than by luck — `upload_params` runs before the deferred clear.
3. **`clear_history()` leaked OM state.** It binds its own render targets and leaves the OM
   target null, and both call sites ran before `save_state()`, so the snapshot captured the
   nulled OM and `restore_state` put it back over the game's. Deferred the clear via
   `HIST_CLEAR_PENDING`, performed immediately after `save_state`.

**Session 47 — correction: TAA is applying.** The operator supplied a labelled
resolve-on/off pair at 1280×720 and measured gradient energy per region: ridge 5.26 vs 5.70,
grass right 2.72 vs 4.10, HUD text 44.2 vs 47.9, rock 1.83 vs 5.94 (framing outlier).
**ON is softer than OFF in every region — a pure passthrough cannot produce that.**

The behavioural check is what actually settles it: on a slow pan there is **no smearing on
the scene**, a little ghosting on the gun (the nearest, highest-contrast geometry), and
nothing else. Misaligned reprojection blurs *and* trails; there is no trail. Ghosting on
near high-contrast geometry is ordinary TAA behaviour. Read together: history is being read
(the blur proves it) and the reprojection is landing where it should (no trail).

The sessions 43–44 conclusion "history never feeds" rested on the mode-3 pulse, which samples
history at identical UVs and **bypasses reprojection** — it does not describe the real path,
which is demonstrably blending.

Two corrections carried forward: **F9 toggles the resolve pass, not the jitter** (resolve off
exposes the raw game render, resolve on applies ours — from the operator's seat that reads
as "F9 toggles the jitter"); and injected keypresses do not register, which is why the first
two measurements were both taken with the resolve on and the A/B only became valid once the
operator pressed it physically.

### Session 48 — DXVK removed; the mod runs on native Windows D3D11 (2026-12-09)

DXVK was never a requirement; it was assumed to be one at the start. In practice it made
things harder: its legacy `CreateSwapChain` path needed an API-level shim, its back buffers
report `bind=0`, and its strictness about `D3D11_FILTER` bits and NULL binds shaped code the
native chain does not need.

**Architecture.** The proxy resolves the native DLLs **by full path** — `system_dll_path()`
reads `SystemRoot` and appends `SysWOW64\d3d11.dll` / `SysWOW64\dxgi.dll`. Loading by name
would re-enter the proxy itself. The log line `resolved D3D11CreateDevice from …` is the
native 32-bit DLL: WOW64 reports SysWOW64 paths as System32 to 32-bit processes.

**Native strictness found and fixed** (verified against SDK headers and by a matrix probe
that loads native dxgi directly, no proxy): `DXGI_USAGE_RENDER_TARGET_OUTPUT` is `0x20`, not
`0x2`; `DXGI_MODE_DESC` puts Format fourth; `D3D11CreateDevice` DriverType `1` is HARDWARE.
The game's own desc carries `0x60` (RT_OUTPUT|BACK_BUFFER), which is why the game always
worked and the probe never did.

**Launch recipe** (the "game exits after 4 s" mystery was never native — it was launchers
plus a Ubisoft password gate): Steam running and logged in; Ubisoft Connect running and
logged in (if it asks to re-enter the password, the operator must type it — injected input
does not register); then `pwsh -NoProfile -File tools/launch_game.ps1`. The game sits at the
launcher/menu before D3D11 init, so `logs/proxy.log` only appears then.

**Runtime flags.** Two shared sections, easy to confuse: settings live in
`Local\FC3TAA_Cfg` (a FLAGS_A word at offset 4), the resolve pause in `Local\FC3TAA_Cam`.

**Game state in the camera section.** `taaproxy/src/gamestate.rs` reads the engine's five
lazily-registered state-class name objects in process and publishes `OFF_STATE`=132
(0 unknown, 1 main menu, 3 in-game) and `OFF_PAUSE_SEEN`=136. The discriminator is the
`CFCXGRStateEndOfGame` name object: null at the main menu, filled once the world flow has
run. `pause` is a **one-way latch** — it means "pause menu opened at least once", not
"paused now". Verified on two separate game processes. RE derivation:
`docs/GHIDRA_FINDINGS.md` §10; harness: `docs/INPUT_INVENTORY.md`.

**Verified.** Clean rebuild deployed identically to all copies, md5 differing from the
previous build; `SMOKE TEST PASS` against native; in-game run with native resolved, hooks
active, resolve running to `#1200+`, camera decode active, zero panics, ImGui HUD over the
rendered scene (`evidence/native_ingame_hud.png`).