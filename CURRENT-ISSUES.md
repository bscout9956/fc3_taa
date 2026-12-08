# CURRENT-ISSUES — state of the FC3 TAA mod, and what to ask Ghidra

Written 2026-12-08. Purpose: give a fresh session enough context to run a **targeted**
reverse-engineering session in Ghidra without re-deriving anything already established, and
without re-opening leads that are closed.

Read `DIAG_FOR_GPT6.md` for the full experimental history. This file is the *current* picture
only, and it supersedes older conclusions where they disagree.

> **2026-12-08 update — Ghidra session COMPLETE.** Targeted RE of `FC3_d3d11.dll`
> finished (Ghidra 12.2 headless, project `C:\vibedev\ghidra_fc3\fc3`; phases A–F).
> Full results, verified-vs-inferred marks, and the Q1–Q4 answers are in
> **`GHIDRA_FINDINGS.md`**. Headlines:
> - **Q3 settled — the game never jitters.** AA is spatial FXAA only
>   (`CAARendererParameterProvider`); previous-frame matrices feed **motion blur**,
>   not TAA; no temporal/jitter parameter surface exists. The proxy's `Unmap` patch
>   is the only jitter source — no double-application risk.
> - **Q1 largely settled — the camera CB is the `CViewportShaderParameterProvider`
>   block** (constructor `FUN_11a20f80`, registration `FUN_101aa240`), which holds
>   `ViewProjectionMatrix`@0x090, `ViewRotProjectionMatrix`@0x220, the camera basis
>   vectors, **and `CullingViewProjectionMatrix`@0x740** in one ~2 KB block. The
>   proxy's 896-byte CB is a packed upload subset. The exact `Map`/`UpdateSubresource`/
>   `VSSetConstantBuffers` site is **not statically traceable** (all D3D11 calls are
>   COM vtable invocations; the only direct imports are `D3D11CreateDevice` +
>   `CreateDXGIFactory1`).
> - **Q2/Q4 construction & depth-clear chains are not xref-traceable** for the same
>   reason; the runtime proxy is the instrument for those.
> - **Three-cameras (§4) explained:** scene VP + culling VP (+ a Direct variant and a
>   water/reflection provider) exist by design. The widest runtime FOV (102.4°) is
>   almost certainly the **culling** camera, not the scene camera. See
>   `GHIDRA_FINDINGS.md` §6 for the proxy recommendation (jitter every decoded
>   camera CB, or pick by gameplay FOV and exclude the widest).

---

## 1. The one-sentence version

**Temporal accumulation is not happening.** The resolve runs every frame, its camera is fresh, its
jitter patch lands, and its draw reaches the screen — but the history sample returns the *current*
frame, so the output is the current frame verbatim and the jitter it injected is never cancelled.
Everything upstream of that one link is verified working (see §2d); the history feedback loop is
the single remaining break.

### 2d. History does not feed (session 43, three independent measurements)

The mode-3 history-feedback pulse (`FC3_TAA_SHOWDEPTH=3`) was measured properly this time, with a
single-process capture loop running faster than the pulse period. Results are unambiguous:

| measurement | result |
|---|---|
| 220 captures in 4.0 s, `w=0.9` | pulses at captures 2/31/60/88/118/147/175/204 — every 45 game frames, exactly `PULSE_PERIOD`. **Every other frame is pure scene, zero magenta residue.** No decay. |
| same, `w=1.0` | output *is* history (`lerp(cur,hist,1)=hist`). Screen still shows the **live current view** during a pan. If history fed, `w=1.0` is a pure feedback loop and would freeze. |
| hard pan during capture, `w=0.9` | no ghosting, no trail. With identical-UV history sampling at `w=0.9` a feeding history would smear the whole frame. |

At `w=0.9` a pulse would leave `0.1*cur + 0.9*magenta` next frame; magenta should persist ~45 frames
(~0.5 s, ~28 captures at 55 captures/s). It persists **~1.5 frames**.

`-Rb 1` with `FC3_TAA_RBFRAMES` spread over the in-world window confirms it at the byte level: on
the pulse frame `resolved` reads `(255,0,255)` while `hist` reads the scene, and on every other
sampled frame `in` == `resolved` == `hist` == `back` with identical means *and* maxima.

**Ruled out by direct measurement, do not re-investigate:**

- Resource aliasing — `[ident] render_tex != hist_tex`, `hist_tex != src_tex`, all four distinct.
- SRV binding — `[trace] PS slots after bind … bound=(1,1,1)`, and `hist_srv` alternates between
  the two parity slots frame to frame, so the ping-pong binding is live.
- Ping-pong parity — `HIST_INDEX` advances once per resolve; presents and resolves are 1:1
  (`present #28560` vs `resolve #28500`), so the pass is not running twice per frame.
- Cbuffer layout — `TaaParams` matches the HLSL member order exactly, and `gResolve.z` demonstrably
  lands (all SHOWDEPTH modes render), so `gResolve.x` cannot be landing alone as zero.
- Draw state — `state readback … rt=(matches)`, shaders/vp/scissor all match, `Draw(3,0)` returns.
- Stale bytecode — `.cso` (11:51) predates the deployed DLL (17:06), so `include_bytes!` embedded
  the current shader.
- `history_weight` — the log prints `history_w=0.9`/`1` from the same variable assigned to
  `p.resolve[0]`.

**Still unknown:** why the history texture's contents equal the current frame. Two candidates remain,
and they are *not* distinguishable by any existing instrument:

1. `ClearRenderTargetView` (`CTX_CLEAR_RT`, slot 50) has never been verified. `clear_history()`
   logging "history buffers cleared" only proves the function ran past its null-`CTX` guard, not
   that the clear happened. If the history textures were never cleared, DXVK may be handing back
   VRAM that aliases memory the game previously rendered into — which would read as the current
   frame and is self-consistent forever.
2. An RT-write → SRV-read transition the driver is not resolving, so the sample returns stale data.

**Next instrument, and it is the only one worth building:** a difference visualisation —
`SHOWDEPTH=6` returning `abs(cur.rgb - hist.rgb)` amplified. Black means the two are byte-identical;
structure means they differ and localises where. Pair it with a verified `ClearRenderTargetView`
(so the history is provably zeroed at startup) and re-run the pulse test: a correctly cleared
history plus a feeding loop makes `w=1.0` freeze the screen, which is impossible to miss.

---

## 2. The blocker, precisely

Two distinct symptoms, and the second one is new and unresolved.

### 2a. OBSOLETE — the mod now has a visible effect (session 42)

> **Superseded.** The A/B probe below found *no* difference between on and off, and the user
> confirmed it by eye. That measurement is no longer true. With the session-41 fixes in place —
> `patch=ok` was **0 in every previous run** (the jitter never reached the camera CB because
> `camera_shape_hint` carried the same exact-equality bug) and the camera was stale — the user now
> sees **distant mountains jitter, and F9 toggles that jitter**. So the jitter patch is live and
> the resolve is *not* cancelling it.
>
> **The question this replaces:** why does the resolve fail to cancel a jitter it is itself
> applying? Leading hypothesis: depth rejection (`FC3_TAA_DT`, default 0.2) rejects every sample,
> so the resolve falls back to the current frame — which is rendered with our jittered projection,
> i.e. exactly the raw jitter being seen. Second hypothesis: the reprojection is misplaced.
> Single-variable test: `-Dt 100` disables rejection; jitter→smear means the reprojection runs and
> was being blocked, jitter→unchanged means the resolve is not contributing at all.

### 2a (historical). The resolve was a visual no-op (verified, two instruments)

`tools/ab_probe.py`, 10 interleaved on/off cycles, crop 460×270 at (690,390):

| comparison | median \|diff\| | n |
|---|---|---|
| same state (on-vs-on, off-vs-off) | **6.4425** | 20 |
| opposite state (on-vs-off) | **5.9936** | 25 |

The difference *between* conditions is smaller than the drift *within* one condition. Mean
luminance matches to three decimals (ON 120.449 / OFF 120.428). The user confirmed it by eye
across several F9 presses: *"no difference only a small hitch"*.

The toggle is **verified working** — the resolve counter froze at `#16200` across 6 s while
paused. Do not re-test the toggle.

### 2b. Camera acquisition did not start at all in the latest run (NEW, unresolved)

Latest run, game PID 6440, build `be76f2b8f010504b278906e14ccd07aa`, log `logs/proxy.log`:

```
taa: cam #45000 none (watch=true section=ok valid=0 decodes=0 rejects=24941214)
     camframe=none/none (cur/prev) patch=ok:0 skip=181
```

* The game **is** in-world — confirmed visually: HUD, minimap, 120 FPS, 720 draw calls, 57
  render passes (`evidence/game_now.png`).
* `decodes=0` and `valid=0` for the **entire** run. No camera was ever published.
* `patch=ok:0` — the jitter patch never found a camera-shaped buffer either.
* This contradicts earlier runs where the camera was live over 20 100 frames.

**So the very first thing a fresh session must establish is whether camera acquisition is
flaky-per-run, or whether something regressed.** It is not known which. The two hypotheses have
different implications and should not be merged.

### 2c. A live lead inside 2b

946 rejects on **896-byte** buffers. 896 bytes *is* the camera buffer size (see §4). Seven of them
share a suspicious signature:

```
len=896 type=4 why=pos_w pos_w=1.0006787 f3=0 f7=0 f15=1 f11=-7.384571  m00=0.017510
len=896 type=4 why=pos_w pos_w=1.0006787 f3=0 f7=0 f15=1 f11=-21.997692 m00=0.052434
len=896 type=4 why=pos_w pos_w=1.0006787 f3=0 f7=0 f15=1 f11=-1.367599  m00=0.004380
```

They fail the guard on two counts: `pos_w` is **1.0006787, not exactly 1.0**, and **`f15 == 1`,
not 0**. If those bytes are in fact camera data, the strict equality checks in `decode()` are
wrong for this pass.

**But do not assume that.** The decoded `m00` values (0.004380, 0.017510, 0.052434) are an order
of magnitude smaller than the real camera's (0.804 / 1.303 / 1.569), which is evidence *against*
these being the scene camera. The `f15=1` and tiny `m00` may well mean a genuinely different
structure that merely shares a size. Recorded as a lead, not a finding.

---

## 3. Verified vs. assumed — do not blur this line

| claim | status |
|---|---|
| Camera buffer is 896 bytes; floats 0..15 are `P*R`, floats 152..155 are position | **verified** (decode works, orthonormality passes) |
| Resource → decode → publish → constant buffer is lossless | **verified** (`cb_vs_struct_maxdiff = 0.000e0`, 68/68 samples, `FC3_TAA_CAMPROV=1`, `evidence/s38c_provenance.txt`) |
| The decoded camera responds to player orientation | **strong** (frozen-camera control vs. live run: `pos` constant, `fwd` changing) |
| Camera matrices are correctly paired with adjacent frames | **structural caveat** — adjacency holds, provenance of *source* does not |
| The published camera **is** the camera the scene is rendered with | **NOT established** — this is the open question |
| The jitter reaches the CB the game draws with | **NOT established** — leading hypothesis for 2a |
| Reprojection is geometrically correct in production | **NOT established** |
| The resolved image does not translate | **verified** (0.0000 px on 197/197 pairs, `tools/stability.py`) |
| The user's "whole image jitters with TAA on" | **not reproduced** |
| `check_reproject.py` validates the engine camera | **NO** — unit test only; its earlier PASS was vacuous and retracted |
| Sky reprojection works | **unvalidated**, deliberately parked |

---

## 4. The camera buffer layout (the key Ghidra-relevant artifact)

Everything the proxy knows about the camera comes from this. Ghidra work should be judged
against whether it confirms, refutes, or extends it.

Source: `taaproxy/src/camera.rs` header comment and `decode()`.

* **Size 896 bytes.** `MIN_LEN = (POS_IDX + 4) * 4 = 624`, so 896-byte buffers are accepted.
* **Floats 0..15 = `P * R` with no translation in the matrix.** The w column is empty except `m23`.
* **Floats 152..155 = camera position as a point, `w = 1`.**
* Because floats 0..15 are `P*R`, the projection's own entries are read off the data, not
  hardcoded:
  * `row0.head = m00 * R_row0` → `m00 = |row0.head|`
  * `row1.head = m11 * R_row1` → `|m11| = |row1.head|`
  * `row2.head = m22 * R_row2` → `m22 = -(row2.head · row3.head)/|row3.head|²`
  * `row3.head = -R_row2` → `R_row2 = -row3.head`
  * `float 11 = m23` (≈ `-zn` for a distant far plane)
* `m00`/`m11` are row **norms**, so they identify projection scale and are **unchanged by
  rotation**. This is why they are used as a camera identity signature.
* With `zn = 0.1`, `zf = m22*zn/(m22+1)` measures ≈ **7993**. The far plane is finite; `m22`
  only rounds to −1.
* **View axis settled, not guessed:** probing points at ±10 along each decoded row shows rows 0
  and 1 give `w = 0` (image plane), and only row2 at `d = -10` lands inside the frustum. Forward
  is `-R_row2`.
* `decode()` guards: `pos_w == 1.0` exactly, `f[3] == f[7] == f[15] == 0.0`, `|f[11]| < 1.0`,
  plus an orthonormality check.

### The camera-selection problem

One run published **three distinct projections at an identical position**:

```
m00=0.804380  m11=1.430009
m00=1.303225  m11=2.316845
m00=1.569685  m11=2.790552
```

All share `m22=-1.000013`, `m23=-0.100001` and identical `pos`, differing only in `m00`/`m11` —
different FOV or aspect, so **genuinely different cameras**, not one camera measured three ways.
Which one wins is decided by **arrival order**, not by any policy.

This is directly relevant to 2a: the jitter patch offsets whatever `Unmap` hands it, and the
resolve reprojects against whichever camera was published. **If those are two different cameras
out of these three, neither can work**, and no amount of shader fixing helps.

> **2026-12-08 SESSION 42 — CLOSED by experiment, and the Ghidra reading was wrong.** Changing
> `GamerProfile.xml` `FOVScaleFactor` from 100.1 to 0.9975 (73.15) moved one projection from
> `m00=0.804380/m11=1.430009` (fov_x 102.4°) to `m00=1.307650/m11=2.324711` (fov_x 74.8°) — a
> constant 1.023 ratio — while `1.569685/2.790552` (65.0°) did not move. **The projection that
> tracks the FOV setting is the scene camera, and it is the one the proxy already publishes.** The
> 102.4° figure was the user's own FOV setting, not a culling camera. Do **not** select by FOV;
> there is nothing to select. Selection is settled.
>
> **2026-12-08 Ghidra update (superseded above):** the static RE explains all three — the viewport provider holds
> scene VP + culling VP by design (plus a Direct variant and a water/reflection provider), and the
> widest runtime FOV (102.4°) is almost certainly the **culling** camera, not the scene camera.
> See `GHIDRA_FINDINGS.md` §6 for the discrimination and the proxy recommendation (jitter every
> decoded camera CB, or pick by gameplay FOV and exclude the widest).

---

## 5. What the proxy currently does, and its two-image split

Windows loads `d3d11.dll`/`dxgi.dll` from the app directory first, so the single `cdylib` deployed
under **both** names runs **twice, with separate statics**. The split follows the export surface,
not a design choice:

| hook installed by | in image | used for |
|---|---|---|
| `D3D11CreateDevice` (`lib.rs:2548`) → context hooks incl. `Unmap` (slot 15) | **d3d11.dll** | jitter patching (`patch_jitter`, `camera.rs:938`) |
| `CreateDXGIFactory1/2` (`lib.rs:2639`) → `CreateSwapChain` (10), `Present` (8) | **dxgi.dll** | camera acquisition + the resolve |

**The two images meet only through the shared section.** Confirmed in logs: jitter lines are
tagged `[d3d11.dll]`, resolve/camera lines `[dxgi.dll]`. So a successful patch in one image says
*nothing* about the other — this is why `patch=ok:7422` never proved the jitter reached the render.

### Jitter mechanics

* `jitter_px(k)` (`camera.rs`): a hardcoded **2×2 grid at ±0.25 px** — `k % 4` selects one of
  four offsets. **There is no env override for the amplitude.** If a fresh session wants to crank
  it as an experiment, that constant has to be edited.
* The patch writes `row0[j] -= jx * r2[j]`, `row1[j] -= jy * r2[j]`, where `r2 = -R_row2`.
  Sign is **settled, not arbitrary**: `tools/jitter_check.py` measures `-jx` reprojecting to
  3.6e-15 and `+jx` to 2.3e-3 (≈ three pixels of smear at 1280 wide).
* The resolve receives `jitter_cur` from `PresentMatrices`. **`gJitterPrev` stays zero** — the
  shader assumes the offset is already baked into the projection (`taa_resolve.hlsl:218`). So if
  the bake never happens, the shader is compensating for jitter that is not in the image.
* `patch_jitter` gates on a **writable** map type only (`D3D11_MAP_FLAG_DO_NOT_WAIT = 0x100000`
  is OR'd into the type and must be masked off before the check).
* `patch_jitter` is **per-resource, not per-winner**: every camera-shaped writable buffer that
  Unmaps gets the offset, so all three decoded projections are jittered regardless of which one
  `publish()` elects. The winner only decides what the *resolve* reprojects against.

### Camera-selection env gate (`FC3_TAA_CAMSEL`, default off)

`publish()` was last-Unmap-wins, so with three distinct projections at one position the winner was
decided by arrival order. With `FC3_TAA_CAMSEL=1`, `note()` publishes **only** resources the driver
bound to a hooked shader stage (`crate::res_bound_at_stage`, backed by the `CB_SEEN` set filled
from the VSSet/PSSetConstantBuffers hooks). Off (unset or `0`) the behaviour is exactly as before.
Log lines added: `cam: camsel skip res=… (never bound to a hooked stage)` — one per distinct
unbound buffer — and `cam: camsel frame N decoded M camera(s), published none — the scene camera
may not be bound to a hooked stage`, at most three times per run.

### One piece of evidence that jitter *does* reach rendering buffers

With an older, looser guard (floats 12..14 merely non-zero), the user observed **shadows
flickering** and geometry stretching into slivers. Tightening the guard to the full camera decode
made it stop. So `Unmap` on this path *does* carry matrices that affect rendering — including
shadow passes. What is unproven is whether the **scene** camera is among them.

---

## 6. Closed leads — do not redo these

Each of these cost real effort and returned a negative. Re-deriving them is the main way to lose
a session.

* **CPU-side camera recovery via buffer-content scanning.** Multiple investigations excluded
  the suspected upload paths. Do not scan more engine resources.
* **Searching for a full view matrix structurally.** The game never stores one — that is *why*
  every structural search missed it. It stores `P*R` plus a position.
* **Signature hunting as a first tactic.** Earlier byte-signature searches failed. Start from
  imports and cross-references instead. (The two Cheat Engine signatures are a *separate*, cheap
  lead — see §8.)
* **Tuning the resolve shader.** No sky reprojection, no Halton, no rejection thresholds, no
  sharpening until the camera identity is settled. There is nothing visible to reconstruct.
* **Adding diagnostic machinery** that does not answer a specific question. The infrastructure is
  already large: two DLL images, many hooks, shared camera state, GPU history, depth capture,
  diagnostic readbacks, a custom HLSL compile step, a custom deploy process.
* **`mode=off` in the `taa: resolve` line does NOT mean TAA is disabled.** It is `diag_mode()`
  (`taa.rs:1119`) returning `"off"` for no *diagnostic isolation shader* — the real resolve runs.
  `mode=FULL` is the `enabled()` log line. This has already sent work down a wrong path once.
* **Injected keyboard input does not move the camera.** An injected `W` left `pos` and `fwd`
  identical across cam #93600→#94500. Camera motion for testing requires a human.

---

## 7. The four Ghidra questions

Do not try to understand Dunia. Answer these four and stop.

| # | question | evidence that closes it |
|---|---|---|
| **Q1** | Which buffer holds the camera matrices, and which shader stages consume it? | The upload call site, the buffer identity, and the `VSSetConstantBuffers`/`PSSetConstantBuffers` binding that follows it |
| **Q2** | Where is the main camera matrix constructed? | Function and call chain from camera state to the uploaded bytes |
| **Q3** | Is projection jitter applied anywhere in the game, and where? | Exact code location — **or proof that it is not applied at all** |
| **Q4** | Which resource is main scene depth, and when is it cleared? | Creation, binding, and the clear call chain |

**Start with Q1, the constant-buffer upload.** Not the projection matrix, not depth. If Q1 lands,
camera selection (the three-cameras problem in §4), the candidate heuristics, and the jitter
injection point may all resolve at once.

**Q3 is the one that would most directly kill or confirm hypothesis 2a.** If the game applies no
jitter itself, then the proxy's `Unmap` patch is the only source of subpixel offset, and the
question becomes purely "did it land on the scene CB". If the game *does* jitter, the proxy may be
double-applying or fighting it.

### Method — structural, not signature-based

1. Identify imported D3D11 functions and their callers.
2. Find buffer creation and upload paths (`Map`/`Unmap`, `UpdateSubresource`).
3. Trace callers backwards into engine code.
4. Identify matrix operations and camera-like data structures.
5. **Confirm each static finding against the running proxy.**

Record per finding: module, RVA, Ghidra label, relevant pseudocode, **verified vs. inferred**, and
how to test it in the existing proxy.

### Explicitly out of scope

Reverse-engineering all of Dunia; reconstructing every camera type; hunting the game's original
TAA implementation if one exists; rewriting the proxy around a guessed engine interface;
abandoning the D3D11 instrumentation.

**The two approaches complement each other.** Ghidra says what the game *intends*; the proxy says
what *actually* happens at runtime (real matrices, bindings, depth contents, frame timing). The
proxy is an excellent instrument for validating Ghidra findings — use it.

### Tools and targets

* Ghidra: `X:\Ghidra\ghidra_12.2_PUBLIC_20261016\ghidra_12.2_PUBLIC`
* Modules in `Y:\SteamLibrary\steamapps\common\Far Cry 3\bin`:

| module | size | note |
|---|---|---|
| `FC3.dll` | 40.7 MB | engine — camera state, matrix math |
| `FC3_d3d11.dll` | 40.8 MB | **the game's DX11 wrapper — most likely home of the CB upload** |
| `farcry3_d3d11.exe` | 204 KB | the DX11 launcher exe |
| `farcry3.exe` | 204 KB | the DX9 launcher exe (game supports DX9 and DX11) |
| `d3d11.dll`, `dxgi.dll` | 412 KB each | **ours** — the proxy (`taaproxy.dll`, i686) |
| `dxvk_d3d11.dll`, `dxvk_dxgi.dll` | 8.4 / 6.1 MB | DXVK. **Never touch.** |

All are **32-bit**; the proxy targets `i686-pc-windows-msvc`.

---

## 8. One cheap lead that is not Ghidra

Two Cheat Engine signatures for Far Cry 3 were found by someone who investigated this exact game,
and they reportedly capture a camera object directly inside `FC3_d3d11.dll`:

```
F3 0F 10 40 10 F3 0F 11 85 48
F3 0F 10 4F 28 F3 0F 10 46
```

Cheap to validate, and a much better lead than another buffer scan:

1. Scan `FC3_d3d11.dll`; confirm both match, that each is unique or all matches are documented,
   that addresses are in executable sections, and that surrounding disassembly matches.
2. **Establish execution frequency** — menu, gameplay, sustained camera movement. Do they run
   continuously, or only when a screenshot is requested? This is the important experiment.
3. If they execute during gameplay, inspect the captured pointer and its fields. Move the camera
   substantially and check the values change appropriately. A pointer is not automatically a
   usable view matrix.
4. Even if it yields position and FOV only, that is a concrete object to work with.

Note this overlaps Q1/Q2 — the signatures may point straight at the same upload site.

---

## 9. Repro recipes

### Build (mandatory `cargo clean` — the `.cso` is `include_bytes!`)

```bash
cd /c/vibedev/fc3_taa/taaproxy && cargo clean && cargo build --release --target i686-pc-windows-msvc
cd /c/vibedev/fc3_taa && SRC=taaproxy/target/i686-pc-windows-msvc/release/taaproxy.dll
for d in smoketest_bin/d3d11.dll smoketest_bin/dxgi.dll \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll" \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"; do cp -f "$SRC" "$d"; done
md5sum <all five> | awk '{print $1}' | sort -u    # exactly ONE hash, and it must DIFFER from the last build
cd smoketest_bin && FC3_TAA=1 FC3_TAA_VERBOSE=1 ./smoketest.exe   # expect SMOKE TEST PASS
```

Current build md5: `85281b4283808bb7dbe05eb121469e24` (session 40, all four copies). HEAD `2652bf9`
plus uncommitted session-40 changes (`camera.rs`, `CURRENT-ISSUES.md`, `TAA_MOD_NOTES.md`,
`tools/launch_game.ps1`).

**Always build clean, never trust a binary's age, verify the md5 differs from the previous build,
and deploy to every name the DLL is loaded as.**

### Launch

```bash
cd /c/vibedev/fc3_taa && export FC3_TAA_VERBOSE=1
pwsh -NoProfile -File tools/launch_game.ps1 -Taa 1 -Cam 1 -Hw 0.9 -Jit 1 -Dump 0 -Rb 0 -CbRead 0
# camera-selection experiment (session 40): add -Camsel 1, rotate the log first
mv logs/proxy.log logs/proxy_sNN.log     # proxy.log appends across runs
pwsh -NoProfile -File tools/launch_game.ps1 -Taa 1 -Cam 1 -Camsel 1 -Hw 0.9 -Jit 1
```

### Navigate into the world (works unattended, ~90 s after launch)

```bash
./harness/.venv/Scripts/python.exe tools/ui_click.py <PID> 707 292 --settle 600          # STORY
./harness/.venv/Scripts/python.exe tools/ui_click.py <PID> 0 0 --key 0x0D --mode sendinput --settle 800   # Enter, twice
```

The menu is flaky — press twice. `Enter` works if the window is focused. Then wait ~170 s.
Desktop scaling is **100%**, so screen px == render px (1280×720).

`logs/proxy.log` **appends across runs** — rotate with `mv logs/proxy.log logs/proxy_sNN.log`
before launching.

---

## 10. Constraints in force

* `data_win32/` and saves are **read-only**. **Never start a new game** — NEW GAME is visible on
  the CONTINUE menu.
* No `winapi` crate — hand-declared `extern "system"`.
* The crate is a `cdylib` with **no test harness**. Verify via `tools/` + smoketest.
* `WebSearch` is broken (403). `FetchURL` works.
* No `objdump`, `dumpbin`, `strings`, or `bc` available.
* **Never `rm -rf`** — trips the user's harness.
* Never touch `dxvk_d3d11.dll` / `dxvk_dxgi.dll`.
* Leave operator files alone: `tools/src.zip`, `diag_for_gemini.zip`, `bin_backup_*.dll`.
* `evidence/` and `logs/` are gitignored by design.
* Keep disk bounded — the user warned against writing tens of GB to the NVMe.
* **No subagents** (llama.cpp KV-cache contention).
* `F10` needs a real keypress (`GetAsyncKeyState` ignores injected ones). The **F9** toggle is
  scriptable via `tools/taa_toggle.py`, so that limitation does not apply to it.

---

## 11. Immediate next steps, in order

0. **ROOT CAUSE OF THE STALE CAMERA — FOUND AND FIXED (session 41).** `decode()` required
   `f[155] != 1.0` *exactly*. That float is **not** a `w` component: floats 152..154 are the
   camera position (verified against the decoded `pos` to the decimal) and 155 is a field that
   changes every sample (~1.0859). The exact test rejected the real per-frame camera 6.3M times
   and passed only when that field coincidentally equalled 1.0. `FC3_TAA_POSW` (default `0` =
   unchanged) relaxes it; at `0.25`, `decodes` went 15,933 → 1,464,711 and `pubframe` tracked `nxt`
   every frame, with the camera following the driven player. `camera_shape_hint()` had the same
   exact test, so the jitter patch never applied to the camera either (`patch=ok:0`) — fixed to
   match, **not yet runtime-verified**. **Still open:** camera upload is intermittent per run —
   one run uploaded every frame, two others uploaded nothing (`decodes=0`, rejects dominated by an
   unwritten zero-position buffer). A second cause exists and is unidentified.
1. **§2b is answered, and the answer is worse than "flaky".** A confirmed in-world run (walked
   around, F9 pressed) produced `decodes=20328` — acquisition works — but **every decode happened
   in a single 1.1 s burst ~41 s after launch, at scene init, and never again** through ~60 s of
   gameplay, while `rejects` climbed to 5.15M. `pubframe=57` stayed frozen while `nxt` reached
   4013, and the camera `pos` never changed once in the whole log: the resolve reprojected against
   a 4000-frame-old camera for ~98% of the run. **That alone explains §2a's no-op**, whatever the
   camera's identity is. Next run must answer *why in-world uploads stop decoding*: the recurring
   reject log (session 40b) is the instrument, and the lead it targets is two 896-byte buffers
   rejected mid-gameplay with camera-shaped content failing `pos_w=1.0698775`.
2. **CLOSED — camera selection is settled, do not run this.** The `FOVScaleFactor` experiment
   (session 42) showed the projection the proxy already publishes moves 1:1 with the user's FOV
   setting, so it *is* the main scene camera; §6's "widest FOV = culling camera" was wrong. Note
   `patch_jitter` patches **four** camera-shaped buffers per frame (measured: 1200 patches per 300
   resolves, identical in five separate runs), so the resolve reprojects against one of four that
   all moved — worth revisiting only if the history fix does not resolve the jitter.
2b. **Run the gated camera-selection experiment (`FC3_TAA_CAMSEL=1`, built 2026-12-08).** The
   static RE shows the engine uploads scene VP + culling VP (+ Direct/water variants) by design,
   and the widest runtime FOV (102.4°) is the culling camera. Jitter already covers *every*
   decoded camera CB (`patch_jitter` is per-resource, not per-winner), so the only open question is
   **which camera the resolve reprojects against**. `FC3_TAA_CAMSEL=1` restricts `publish()` to
   cameras the driver actually bound to a hooked shader stage (`res_bound_at_stage`, i.e. the
   `CB_SEEN` set from the VSSet/PSSetConstantBuffers hooks) instead of last-Unmap-wins, logs one
   skip line per distinct never-bound buffer, counts decodes per resource, and warns if a frame
   decoded cameras but published none. **Default off; unset = previous behaviour unchanged.**
   Not runtime-verified — it is gated behind §2b (`decodes>0`) and the scene camera may not be in
   `CB_SEEN` at all, which the warning is there to catch. Do not add a "highest decode count"
   tiebreak until the log shows more than one bound candidate.
3. **CURRENT PRIORITY — the history feedback loop (§2d).** Everything else is verified working;
   this is the one link that is not. Build `SHOWDEPTH=6` (`abs(cur-hist)` amplified), verify that
   `ClearRenderTargetView` really clears, then re-run the mode-3 pulse: with a provably cleared
   history and a feeding loop, `w=1.0` freezes the screen and there is no way to miss it. Do not
   add any other diagnostic until that answers.
4. Only once camera identity is settled: revisit sky reprojection and the Halton sequence. Both
   are parked.

> Ghidra Q1–Q4 are answered in **GHIDRA_FINDINGS.md** (§5). Q2 (matrix construction) and Q4
> (depth creation/clear chain) are **not statically traceable** — all D3D11 calls are COM vtable
> invocations and the fill function is reached via the provider object, not the block global — so
> the runtime proxy remains the instrument for those. Do not re-attempt static xref tracing of the
> upload/fill path; it is a verified dead end (§4 of GHIDRA_FINDINGS.md).
---

## 12. Session 44 — the history role-separation fix failed, and `SHOWDEPTH=3` was hiding the real path

**`FC3_TAA_HISTCOPY` did not work.** Built (`9bf0e8b3`), deployed, run in-world at `w=0.9`,
`SHOWDEPTH=3`. The pulse reached 99.4% magenta coverage and vanished on the very next capture
(magenta at grabs 80, 81, then 159 only). At `w=0.9` a retained marker must decay as `0.9^n` and stay
visible ~20–45 frames. It held ~1. The copy executes, the texture is created once, the SRV matches —
so **the RT-write/SRV-read transition hypothesis is dead. Do not re-try role separation.**

**The most consequential finding: `SHOWDEPTH=3` disables real TAA.** `taa_resolve.hlsl:424` returns
from the mode-3 branch *before* the reprojection and history logic at line 462+. While that env var is
set, the resolve is a passthrough plus a magenta pulse every 45 frames — none of the temporal
machinery runs.

- **Mountains jittering during a `SHOWDEPTH=3` run is expected.** There is no TAA there to cancel it.
  Do not read it as a regression.
- **Sessions 42–44 all ran with `SHOWDEPTH=3`. The real TAA path has never been observed with the
  current build.** This is the first thing to change.

**Instrumentation defects fixed** (build `11288c10`, deployed, smoketested):

- `CopyResource` returns **`void`**. Declared `-> HRESULT` it logged pointer-shaped "failures"
  (`hr=0x2ea4d670`) on every call — looks like errors, means nothing. Reverted to `()`.
  `ClearRenderTargetView` does return `HRESULT` and is unchanged.
- The `hist` readback read `HIST_TEX[other]` while the shader sampled `HIST_COPY_TEX`. Now follows
  the gate.

**Two hypotheses survive, and the clean image favours the second:**

| | prediction | consistent with what we see? |
|---|---|---|
| A — history never holds the previous frame | scene contaminated by stale/blank history at `w=0.9` | **no** — the frame is a clean normal render |
| B — `gResolve.x` never reaches the shader | resolve is a pure copy of the current frame | **yes** — clean image, single-frame pulse, jitter, all of it |

`gResolve.x` is assigned `history_weight` at `taa.rs:2726` and the log prints 0.9 — but the log
prints the *Rust variable*, not the buffer contents, so it cannot distinguish the two.

Cheapest discriminator, **not yet run**: `w=1.0` with `SHOWDEPTH=3`. A working feedback loop outputs
the previous frame and the image freezes; a pure copy stays live.

**Next run: drop `FC3_TAA_SHOWDEPTH` entirely** so the real path at line 462+ executes, and capture
the scene at `w=0.9` with no pulse. If the mountains stop jittering there, the "TAA is a no-op"
premise was an artifact of the diagnostic mode all along.

### 12b. ABI/init review corrections (build `ec831b8a`)

- `ClearRenderTargetView` returns **`void`**, not `HRESULT` — same as `CopyResource`. Verified
  against `d3d11.h` lines 6398 and 6415. Both proxy fn types now return `()`. The old comment
  asserting otherwise was wrong.
- `HIST_COPY_TEX` is now seeded from the cleared ping-pong texture via `seed_hist_copy()`, both on
  creation and on `clear_history()`, so it is never sampled undefined and cannot retain stale
  history across a pause/reset.

These are correctness fixes to the gate, not a new hypothesis. §12's conclusion stands: the
role-separation route did not fix the missing feedback, and `SHOWDEPTH=3` must be dropped for the
next run so the real TAA path executes.

### 13. Session 46 — three accumulation defects fixed; symptom unchanged (build `e96b4a50`)

Stale-camera detection (`cam_pub_stamp()` + `PresentMatrices.stale`, forcing weight 0), a
`HIST_VALID` gate so cleared black is never blended as history, and the history clear deferred past
`save_state` so the ordinary restore repairs the OM state. All three verified live: `stale=no` with
a genuinely fresh camera, the clear firing exactly once after the snapshot, and no dark/dimmed frame.

**Jitter MAD 0.3745 vs 0.388 before — unchanged.** These were real defects and are not the cause of
the shimmer. §12's finding is now the primary question: resolve ON changes the image ~8x more than
the game's own render does, so the resolve is not averaging the jitter it is given. Next run:
`JITTER=0` with the resolve on, to separate "injection is the source" from "resolve oscillates alone".

### 14. Session 47 — TAA is applying; the MAD A/B is withdrawn

Operator-supplied labelled pair (1280x720, on vs off) shows ON softer than OFF in every region
(ridge/HUD -8%, grass -34%). A passthrough cannot do that. A slow pan shows **no scene smearing**,
only minor ghosting on the near gun — so reprojection is landing correctly, not misaligned.

The session-45 MAD comparison (0.3745 vs 0.045) is **withdrawn**: the resolve costs ~10 fps, so the
two arms captured a different number of game frames per sample, and the region coordinates were not
comparable to the operator's captures. Do not reuse it as an A/B without equalising frame rate and
capture geometry.

The "history never feeds" conclusion (sessions 43-44) came from the mode-3 pulse, which bypasses
reprojection; it does not describe the real path, which is demonstrably blending.
