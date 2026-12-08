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

The TAA resolve runs, its camera plumbing is provably lossless, and **it changes nothing on
screen**. The most likely reason is that the sub-pixel projection jitter is being written into a
constant buffer the renderer does not draw the scene with — which would make every frame land on
the same pixel grid, so accumulating N identical frames is arithmetically the same image.
That question cannot be answered by watching buffer contents any further. It needs the game's own
code: which buffer holds the camera, which passes consume it, and whether anything jitters it.

---

## 2. The blocker, precisely

Two distinct symptoms, and the second one is new and unresolved.

### 2a. The resolve is a visual no-op (verified, two instruments)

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

> **2026-12-08 Ghidra update:** the static RE explains all three — the viewport provider holds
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

Current build md5: `be76f2b8f010504b278906e14ccd07aa`. HEAD `f61341f`.

**Always build clean, never trust a binary's age, verify the md5 differs from the previous build,
and deploy to every name the DLL is loaded as.**

### Launch

```bash
cd /c/vibedev/fc3_taa && export FC3_TAA_VERBOSE=1
pwsh -NoProfile -File tools/launch_game.ps1 -Taa 1 -Cam 1 -Hw 0.9 -Jit 1 -Dump 0 -Rb 0 -CbRead 0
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

1. **Resolve §2b first.** Is camera acquisition flaky-per-run, or did something regress? Run once
   more and check whether `decodes` stays 0. This gates everything else — the Ghidra findings
   (GHIDRA_FINDINGS.md) cannot be validated against a runtime that publishes no camera.
2. **Apply the camera-selection fix from GHIDRA_FINDINGS.md §6.** The static RE shows the engine
   uploads scene VP + culling VP (+ Direct/water variants) by design, and the widest runtime FOV
   (102.4°) is the culling camera. Either jitter **every** decoded camera CB (harmless for culling/
   reflection) or select by gameplay FOV (~65°) and exclude the widest. This is the leading
   candidate explanation for §2a (jitter landing on a non-scene CB).
3. **Re-test §2a end-to-end** once §2b publishes a camera and the selection fix is in: does the
   resolve stop being a visual no-op?
4. Only once camera identity is settled: revisit sky reprojection and the Halton sequence. Both
   are parked.

> Ghidra Q1–Q4 are answered in **GHIDRA_FINDINGS.md** (§5). Q2 (matrix construction) and Q4
> (depth creation/clear chain) are **not statically traceable** — all D3D11 calls are COM vtable
> invocations and the fill function is reached via the provider object, not the block global — so
> the runtime proxy remains the instrument for those. Do not re-attempt static xref tracing of the
> upload/fill path; it is a verified dead end (§4 of GHIDRA_FINDINGS.md).