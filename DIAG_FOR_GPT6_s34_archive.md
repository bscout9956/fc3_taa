# FC3 TAA mod — briefing for an outside reviewer

Written 2026-12-08. Audience: a fresh reviewer with no access to this session's history.
Everything marked **VERIFIED** was measured this session, computed from a shipped SDK header,
or checked by a script in `tools/`. Everything marked **ASSUMPTION** has not been tested.
Do not treat an assumption as a finding.

This report supersedes the previous one, whose central problem (obtaining scene depth) is
solved. It covers three things: what the reprojection actually does with its samples, whether
the temporal jitter is implemented the conventional way, and what is still unexplained.

---

## 1. The objective

Add real temporal anti-aliasing to *Far Cry 3* (DX11 executable) without touching the game
binaries, by injecting a D3D11/DXGI proxy DLL that runs a TAA resolve pass over the back
buffer before present.

```
Far Cry 3 (farcry3_d3d11.exe)
  -> our proxy, installed as bin\d3d11.dll + bin\dxgi.dll
  -> DXVK 3.2 (dxvk_d3d11.dll / dxvk_dxgi.dll, untouched)
  -> Vulkan -> NVIDIA driver
```

The proxy is one crate compiled to two identical DLLs. **Both copies load, and each has its
own copy of every `static`.** This matters when reading logs: a line emitted by one image
cannot see the other image's state, which caused a real bug (§3).

Operator constraint, stated repeatedly: **"TAA the real deal"** — no blur, no "like-TAA".
A blurred frame is a rejected deliverable, not a fallback.

Test environment: RTX 3060, driver 621.40, 1280x720, no MSAA, no alpha-to-coverage, ~120 FPS.

---

## 2. Where the implementation stands

The structural work is done and stable:

- `IDXGISwapChain::Present` is hooked; a full-screen resolve pass runs and is copied back
  over the back buffer. Tens of thousands of presents observed per run, no crash.
- The game's camera is decoded each frame from its per-frame upload buffer
  (`taaproxy/src/camera.rs`), and a world-space reprojection runs from it.
- Two history render targets ping-pong; the resolved output is the next frame's history.
- Scene depth is captured and bound during the resolve (§3).
- Sub-pixel projection jitter is injected into the game's camera buffer (§5).

Depth is no longer a suspect. It was the blocker for several sessions and is now measured
good against an independent implementation.

---

## 3. VERIFIED: depth acquisition

The engine clears the scene depth **twice per frame**, and only the *second* clear's
pre-state holds the scene. Every present-time probe read the post-clear state, which is why
all eight candidate depth resources looked uniform.

Measured before-clear (`FC3_TAA_CLEARDEPTH`, armed by the F10 key):

| capture point | 1280x720 D24S8 contents |
|---|---|
| before clear #1 | `(255,255,255,0)` — uniform, cleared |
| before clear #2 | `(160,166,245,82)`, non-zero stencil — structured scene depth |

Implementation: a persistent GPU-resident texture (1280x720, `R24G8_TYPELESS`=44,
`samples=1`, `USAGE_DEFAULT`, `BIND_SHADER_RESOURCE`) with an SRV in
`R24_UNORM_X8_TYPELESS`=46, filled by `CopyResource` **inside the `ClearDepthStencilView`
hook**, ordered ahead of the clear on the same immediate context. No mapping or readback on
the production path (`taa.rs:737 ensure_capture`, `taa.rs:795 capture_depth`,
`taa.rs:812 note_clear_dsv`).

The DSV arrives as the clear's own argument, so no binding hook is needed — there is no
`OMSetDepthStencilView` in D3D11, and `OMGetDepthStencilState` returns the state object,
not the view. Vtable slots were read from the local Windows SDK (10.0.26100.0) with
`tools/vtslot.py`, not guessed: `ClearDepthStencilView`=53, `ID3D11View::GetResource`=7,
`ID3D11Texture2D::GetDesc`=10.

**Validated against an independent implementation.** `SHOWDEPTH=4` renders linearised depth
and reproduces ReShade's `DisplayDepth` distribution: near weapon black, foliage and ground
mid-grey, sky white. That is a second implementation agreeing with ours, which is stronger
evidence than our own shader looking plausible.

**The two-image bug worth remembering.** The proxy loads as both `d3d11.dll` and `dxgi.dll`.
`CreateTexture2D` is hooked by both images, but the clear hook was installed only in the
image that saw `D3D11CreateDevice`. The other image compared every clear against
`BACK_W == 0` — set only in the image that hooks `Present` — and silently rejected every
clear. The only clue was two `hook CreateTexture2D` log lines carrying *different* `old=`
values. Fixed by calling `ensure_clear_hook` from `device_and_context` too, so both images
capture once each.

---

## 4. VERIFIED: the reprojection is not losing samples

The question put to this session was *where* the samples disappear, answered by measuring
rather than reasoning. `ClassifyReason` (`taa_resolve.hlsl:~190`) is now the single source of
truth: the production resolve path and the diagnostic map both call it, so a measurement
cannot drift from what is rendered. **No reprojection math was changed to produce it** —
jitter, history decay, the depth threshold and the camera matrices are untouched.

`SHOWDEPTH=5` paints every pixel with the colour of its **first** rejection reason, so the
buckets are mutually exclusive and must reconcile against the pixel count. The proxy reads
that map back byte-exactly and logs the histogram (`taa.rs:2176 readback_reason_hist`);
blending is disabled during the resolve, so a written pixel is exactly the colour the shader
returned and 8-bit rounding cannot merge two reasons.

Measured in-world at 1280x720, `HW=0.9`, stationary camera:

| reason | frame 4000 | frame 8000 |
|---|---|---|
| accept | 57.8% | 57.8% |
| sky (`depth >= 1`) | 41.2% | 41.2% |
| depth discontinuity | 1.0% | 1.0% |
| prev clip W (`<= 1e-5`) | 0.03% | 0.03% |
| prev UV out of bounds | 0% | 0% |
| reconstruction failure | 0% | 0% |
| history sample is sky | 0% | 0% |
| unmatched | 0 | 0 |

The buckets sum to exactly 921600 = 1280x720. Earlier frames (600, 1800) read 100% sky:
those were menu/loading presents where no scene depth had been written. **A histogram only
means something on a frame the camera is actually rendering the world** — check that before
interpreting one.

What this rules out, in the order the checks run:

- **Out-of-bounds and clip-W together are 0.03%.** Matrix pairing, multiply order and
  transpose conventions are not causing samples to vanish.
- **Camera frame adjacency confirmed.** The `cam #N` line now carries `camframe=cur/prev`;
  observed `11138/11137` and `6662/6661`. Current-frame depth is never paired with a stale
  camera, so that hypothesis is dead.
- **Reconstruction never fails** — no degenerate `depth + m22`, no non-finite view position.

So 58% of pixels carry valid history and accumulate. The remaining gaps are *coverage*, not
correctness:

- **Sky is 41% and never accumulates.** It is rejected outright, because reconstructing
  `depth == 1` puts the point at the far plane (~7692 units out) and the camera translation
  drags it across the screen. Every pixel reading `depth >= 1` keeps the raw frame forever,
  including geometry silhouetted against sky. This is the largest remaining source of
  visible aliasing.
- **The depth test is still not temporal.** `gDepthTex` is the *current* frame's depth, so
  `prevDepth` is the current depth at a displaced uv: the 1% is a local depth-gradient
  measure, not a current-vs-history comparison. Real rejection needs a previous-depth buffer
  ping-ponged alongside the colour history.

---

## 5. VERIFIED: the temporal jitter, traced end to end

The question: is the jitter a conventional projection offset, is it shared across the frame,
does it change per frame, is its amplitude scaled to pixels, and does the reprojection account
for both frames?

**Yes to all five, with one inference flagged.**

**(a) It jitters the camera projection, not individual pixels.**
`camera.rs:743 patch_jitter` adds an offset to the game's stored `P * R` buffer. The stored
buffer's row 3 head is `-R_row2`, so adding `A * R_row2[j]` to `row0[j]` moves `clip.x` by
`A * (R_row2 . (world - pos))` = `A * z_view` = `-A * w`. Since `ndc.x = clip.x / w`, the
shift in NDC is `-A`, **independent of depth** — one uniform offset for the whole image, not a
per-pixel or per-object pattern. Shipping uses `A = -jx`.

**(b) The sequence is deterministic, and it is a grid — not Halton.**
`camera.rs:642 jitter_px(k)` returns a 2x2 grid at ±0.25 px selected by `k % 4`:
`(-0.25,-0.25) (0.25,-0.25) (-0.25,0.25) (0.25,0.25)`. Conventional TAA usually uses more
samples over more frames (a Halton(2,3) or spiral sequence, 8-16 frames, ±0.5 px). Ours is
the classic minimal 2x2 pattern. **This is a design choice, not a bug** — but it is a weak
one, and §7 says why it matters.

**(c) Amplitude is correctly scaled to pixel dimensions.**
`camera.rs:684 jitter_ndc(k)` returns `(2*px/W, 2*py/H)`, with `W`/`H` published by the
resolve each present (`taa.rs:2587` calls `camera::set_size_shared`). Verified against the
log at 1280x720: `jx=-3.906e-4` = `2*(-0.25)/1280`, `jy=-6.944e-4` = `2*(-0.25)/720`. Both
match to the printed precision.

**(d) The sequence changes every frame.**
`frame_index()` (`camera.rs:658`) advances once per present (`advance_frame`, called at the
end of `take_for_present`). Observed progression: `camframe` goes 30074 → 30374 → 30674
across presents #32100 → #32400 → #32700, i.e. exactly one increment per present, so `k % 4`
cycles through all four offsets.

The camera resource is also genuinely re-uploaded rather than written once: the decode
counter for `res=0x2e8110b8` reaches **#6000**, so `patch_jitter` is re-entered on it every
frame rather than patching a single startup upload.

> **ASSUMPTION, flagged:** "applied on every frame" is inferred from the frame-index
> progression plus that decode count, **not** directly counted. `PATCH_OK`/`PATCH_SKIP`
> counters exist (`camera.rs:706`, exposed by `patch_stats` at `:711`) but are never logged,
> and the "jitter patch applied" line is one-shot by design (`PATCH_FIRST_LOGGED`). Counting
> them per present would turn this inference into a measurement. It is the one link in the
> chain that is not directly observed.

**(e) Both frames' jitter is accounted for, and the signs check out.**

- *Current frame* — removed in `ReconstructView` (`taa_resolve.hlsl:144`, jitter term at
  `:162`): `jxNdc = gJitterCur.x * gInvRes.x * 2.0` converts the pixel offset back to NDC and
  subtracts it, so the unprojection inverts the jitter instead of folding it into the view
  position. Left in, every reprojected pixel sits off by the jitter — a whole texel of smear
  at half a pixel.
- *Previous frame* — baked into `vp_prev` at `camera.rs:492 build_vp`, via `P[0][2] = -jx`.
  That contributes exactly `+jx * w` to `clip.x` and nothing depth-dependent. Each stored
  matrix already carries the offset its own frame used, which is what keeps the history chain
  consistent.
- `gJitterPrev` is zero and **unused** in the depth path; the previous offset travels inside
  `vp_prev` instead. Not a bug, but it is a dead parameter and the `TAA_JITTER_DELTA_IN_UV`
  macro that reads it only serves the no-depth fallback.

`tools/jitter_check.py` verifies the signs numerically rather than asserting them, because the
derivation is easy to get backwards. Current result:

```
A=-jx (shipping)   ndc shift +3.906e-04 (want +3.906e-04)  reproj err 3.553e-15
A=+jx (inverted)   ndc shift -3.906e-04 (want +3.906e-04)  reproj err 2.342e-03
vp_prev ndc shift matches the same +jx : True
JITTER CHECK PASS
```

The inverted sign is off by 2.3e-3 in NDC — about 1.5 pixels at 1280 wide, i.e. the kind of
error that would read as smear. The shipping sign round-trips to 3.6e-15.

> **ASSUMPTION:** the game resets the camera buffer to its un-jittered contents before each
> re-upload. If it did not, offsets would accumulate and the image would warp. It does not
> warp, which is indirect evidence, and the per-frame dedup keyed on `(resource, frame)`
> (`camera.rs:697 patched_frames`) guarantees at most one patch per resource per frame.

---

## 6. Two corrections to earlier claims in this project

Both were carried in `TAA_MOD_NOTES.md` and are now fixed there.

**(a) The `0.05` near-plane figure is not a rounding artifact.** A rounding explanation was
offered for the near plane coming out at `0.05` instead of `0.1`. It cannot be one: `0.05` is
what the `2*depth - 1` formula *itself* evaluates to at `depth = 0` — a different mapping
formula, not a precision loss. With `z_view = -m23 / (depth + m22)` the endpoints are
`|-m23/m22| = 0.1000003` (near) and `|-m23/(1+m22)| = 7692` (far). Rounding does matter for
this matrix, but only at the **far** endpoint, where `m22 + 1 ~ 1.3e-5` sits in a denominator
— which is why `zf ~ 7993` is a fragile number and `zn ~ 0.1` is solid.

The `[0,1]` convention stands: `depth = 0.5` reconstructing to `z_view = -0.2` is correct,
because depth is non-linear — at `zn = 0.1` half the 24-bit range covers only a few percent of
world distance. The `2d-1` variant maps `depth = 0` to `-0.05`, *in front of* the near plane,
which is geometry that cannot exist.

**(b) `decodes` / `rejects` are not pixel counters.** They are camera-buffer counters:
`OFF_DECODES` increments once per successful `decode()` of a mapped buffer in the Unmap watch,
`OFF_REJECTS` once per buffer a guard rejected. Roughly twenty buffers per frame pass through
that path. The earlier argument "the decode rate is only 22% in a scene that is mostly
geometry" compared a buffer-decode ratio to a screen-coverage estimate — two unrelated
quantities. It was the only positive evidence for the `2d-1` theory, and it is void.

---

## 7. The open question: soft but still aliased

The operator's read of the current build (`HW=0.9`, `Jit=1`):

- **Static geometry does not blur.** House edges, porch, steps stay crisp. A systematic
  reprojection offset would soften exactly these, and §4 and §5 together argue there isn't one.
- **Animated foliage softens.** Expected and unavoidable with camera-only reprojection: a leaf
  that moved between frames has no matching history. No amount of correct camera math fixes
  it; that needs motion vectors or a reactive mask.
- **Jaggies persist**, most visible on thin diagonals such as the stair edges.

A control run with `Jit=0` (no projection patch — the log confirms none was applied) and
`HW=0.9` came out hard-edged, jaggies included. That is the **correct** result and not a
regression: without sub-pixel offsets there is nothing to supersample. It is not a TAA test.

**The leading explanation, and it is a hypothesis:** the sample pattern is too weak for the
detail being resolved. Four samples at ±0.25 px is a 2x2 supersample box whose samples sit
half a pixel apart. That legitimately removes some aliasing, but it cannot resolve
one-pixel-wide diagonals — precisely the stair edges. Conventional TAA uses ±0.5 px over 8-16
frames (Halton or spiral) to get 8-16 samples per pixel area. With `HW=0.9` the effective
accumulation window is ~10 frames, so each pixel receives only ~2-3 samples per phase.

**ASSUMPTION — untested.** No measurement in this session distinguishes "the 2x2 pattern is
too weak" from "the temporal path is silently under-accumulating on those pixels". The
histogram in §4 says 58% of pixels are accepted, but it was measured at a different camera
position and does not speak to the stair region specifically.

### What would settle it, in order of cheapness

1. **Count the jitter patches.** Log `patch_stats()` (`PATCH_OK`/`PATCH_SKIP`) on the same
   cadence as the `cam #N` line. Turns the one inference in §5 into a measurement, and would
   immediately show a patch that fires once instead of every frame.
2. **Widen the sample pattern.** An 8-sample spiral or Halton(2,3) at ±0.5 px over 8 frames
   is the standard fix and is a small, contained change to `jitter_px` plus the `k % 4`
   modulus. Predicted effect: thin diagonals clean up noticeably, softness roughly unchanged.
3. **Reproject sky as a direction** (inverse view rotation, no translation) so the 41% can
   accumulate. Predicted effect: aliasing and dither noise along sky-facing silhouettes goes.
4. **Previous-depth history buffer** so the depth test becomes a real current-vs-history
   comparison instead of a local gradient.

Items 2 and 3 are independent and both are coverage fixes; neither touches the reprojection
math that §4 and §5 have now cleared.

---

## 8. Reproducing any of this

```bash
# shader (always before the build: the .cso is embedded with include_bytes! and cargo
# does not track it, so a shader change without a clean rebuild silently ships old code)
./tools/compile_hlsl.exe tools/taa_resolve.hlsl tools/shaders

cd taaproxy && cargo clean && cargo build --release --target i686-pc-windows-msvc

# deploy to all four names; both copies of the DLL load, so both must be overwritten
cp -f target/i686-pc-windows-msvc/release/taaproxy.dll smoketest_bin/d3d11.dll
cp -f target/i686-pc-windows-msvc/release/taaproxy.dll smoketest_bin/dxgi.dll
cp -f target/i686-pc-windows-msvc/release/taaproxy.dll "<game>/bin/d3d11.dll"
cp -f target/i686-pc-windows-msvc/release/taaproxy.dll "<game>/bin/dxgi.dll"
md5sum  # all four must match, and differ from the previous build
```

Offline gate: `cd smoketest_bin && FC3_TAA=1 FC3_TAA_VERBOSE=1 ./smoketest.exe` →
`SMOKE TEST PASS`. **The smoketest cannot exercise depth** — it splits device and swapchain
across the two images, so the `dxgi.dll` image never sees `CreateTexture2D`. Anything
depth-dependent is in-game only.

In-world: launch through `tools/launch_game.ps1 -Taa 1 -Cam 1 -Jit 1 -Hw 0.9 -Rb 1` with
`FC3_TAA_SHOWDEPTH` and `FC3_TAA_RBFRAMES` set in the environment (the script does not touch
either). `FC3_TAA_SHOWDEPTH`: 0 off, 1 depth grayscale, 2 validity mask, 3 history feedback
pulse, 4 linearised depth, 5 rejection reason map. **F10 is only needed for the pre-clear
depth burst** (`FC3_TAA_CLEARDEPTH`), which solved §3; nothing else needs it.

Useful greps, all of which must be guarded — a grep that matches nothing exits 1 and fails
the whole command:

```
grep -o "\[hist\].*" logs/proxy.log
grep -o "cam #[0-9]*.*camframe=[0-9]*" logs/proxy.log
grep -o "depth reprojection AVAILABLE.*" logs/proxy.log
```