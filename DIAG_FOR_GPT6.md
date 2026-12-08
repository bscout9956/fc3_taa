# FC3 TAA mod — briefing for an outside reviewer (Session 38)

Written 2026-12-08. Audience: a fresh reviewer with no access to this session's history.
Everything marked **VERIFIED** was measured or checked by a script in `tools/`.
Everything marked **ASSUMPTION** has not been tested. Do not treat an assumption as a finding.

This briefing **supersedes** `DIAG_FOR_GPT6_s35_archive.md`, whose headline — *"the camera the
TAA resolve reprojects against is a stale loading-screen camera"* — is now **disproved**. Read
that archive only for the negative results in §4 below, which still stand.

---

## 1. The headline

**The camera is live and correctly paired — gates 1–3 pass. Gate 4 does not, and its earlier
"PASS" was vacuous (§3b).** The blocker that consumed Sessions 35–37 — "acquisition stops
working after the loading phase" — does not exist. What actually happens is a **warm-up of
roughly 1030 frames** before the camera is first consumed, after which acquisition holds
indefinitely.

**And the provenance question that §3b called the sharpest open question is now CLOSED (§3c):**
the matrices the resolve shader consumes are byte-identical to the matrices the CPU-side decoder
produced — `cb_vs_struct_maxdiff = 0.000e0` across 68/68 samples over 20 100 frames. The
pipeline from resource → decode → publish → constant buffer is lossless.

**Read §3b before trusting anything in §3.** It retracts a verification claim this briefing
originally made.

**Keep one distinction alive.** Provenance proves the *pipeline is faithful*. It does **not**
prove the source matrices are the ones the game used to render the frame. Those are two claims
and only the first is established (§3c, "what this does not prove").

---

## 2. VERIFIED: acquisition has a warm-up, then holds

Run: game PID 7696, `-Taa 1 -Dump 1 -Cam 1 -Hw 0.9 -Jit 1 -Rb 0 -CbRead 0`.
Build md5 `b41d697c8d2ab1445bc56f2df8526850`, verified uniform across all five DLL paths
before launch. Evidence extract: `evidence/s38_camera_holds.txt`.

```
taa: cam #1    none (valid=0 decodes=0 rejects=0)     camframe=none/none patch=ok:0    skip=0
taa: cam #900  none (valid=0 decodes=0 rejects=20692) camframe=none/none patch=ok:0    skip=13
taa: cam #1200 cam res=0x2f0ae9e0 pubframe=167 nxt=168 ...  camframe=167/166 patch=ok:630  skip=8406
taa: cam #1500 cam res=0x2f0ae9e0 pubframe=467 nxt=468 ...  camframe=467/466 patch=ok:1824 skip=22017
taa: cam #1800 cam res=0x2f0ae9e0 pubframe=767 nxt=768 ...  camframe=767/766 patch=ok:3024 skip=34665
taa: cam #2100 cam res=0x2f0ae9e0 pubframe=1067 nxt=1068 ...
taa: cam #2400 cam res=0x2f0ae9e0 pubframe=1367 nxt=1368 ...
```

- `decodes=0` through the warm-up looks like permanent failure and is not. `subscribe()` returns
  `None` and `take_for_present()` returns early (`camera.rs:621`).
- `pubframe=167` at resolve #1200 places first acquisition near **resolve #1032**.
- Afterwards `pubframe` advances **exactly 1 per resolve** — 167 → 467 → 767 → 1067 → 1367, i.e.
  **+300 per 300-resolve step, five consecutive samples, no stalls**. `valid` never returns to 0.

### The `pubframe` vs `present` gap was a red herring

`pubframe=167` against `present #1200` looks like the publisher runs ~1000 frames behind.
It does not. They are **two unrelated counters**:

- `present #N` is `FRAME_COUNT`, an atomic incremented on every `Present` call (`lib.rs:2112`),
  running from process start.
- `pubframe`/`nxt` read `OFF_NXT` (`camera.rs:708`, `camera.rs:900`), which only `advance_frame()`
  moves — and that call sits at the **end** of `take_for_present()` (`camera.rs:649`), after the
  `subscribe()` early return. So it starts at zero and only ticks once a camera exists.

The code comment states the intent: *"Advance only once the frame has been consumed, so a present
that finds no camera does not skip an index the patcher is still using."* **Nothing to fix.**
Do not compare these two counters directly; it cost time.

---

## 3. VERIFIED: the four gates

| gate | claim | evidence |
|---|---|---|
| 1 | previous camera ↔ previous frame | `camframe=167/166`, `467/466`, `767/766` — differ by exactly 1 in every post-warm-up sample |
| 2 | current camera ↔ current frame | same lines; `patch=ok` climbs 630 → 1824 → 3024, so the patcher applies with the same index |
| 3 | the camera changes when it moves | `fwd=(-0.136,+0.717,-0.683)` → `(+0.073,+0.325,-0.943)`; yaw −101.3° → −85.6°; pitch −45.8° → −18.9° |
| 4 | reprojection is geometrically correct | **NOT ESTABLISHED — the PASS reported here was vacuous. See §3b.** |

### 3b. CORRECTION: gate 4 was never verified

An earlier draft of this briefing reported gate 4 as passing with
`PASS: round-trip stable to 0.000e+00`. **That pass tested nothing**, and the claim is retracted.

`tools/check_reproject.py` guards each payload with `if nf <= POS_IDX + 3: continue`
(`POS_IDX = 152`, so a payload needs more than 155 floats = 624 bytes). Measured sizes:

| resource | payload size | verdict |
|---|---|---|
| `0x2f0af4c0` | 608 bytes | skipped — too short |
| `0x2f0af690` | 128 bytes | skipped — too short |
| `0x2f0ae9e0` | 896 bytes | long enough, but not a camera matrix |

Every payload was skipped, the loop never ran, and every accumulator stayed at its `0.0`
initialiser — so the tool printed a PASS made entirely of zeros. **The tool has been fixed** to
count what it tested and refuse to pass on zero payloads.

`0x2f0ae9e0` is the resource the resolve *publishes as the camera* (`cam res=0x2f0ae9e0`). It is
long enough to decode but is not one. Its 224 floats hold only 21 nonzero values, and they are a
**viewport/resolution buffer**:

```
f[148] = 1280        f[149] = 720        f[150] = 0.00078125 (= 1/1280)
f[151] = 0.00138889 (= 1/720)           f[104] = 4095       f[105] = -4094
```

`check_vp.py:72` raises `ZeroDivisionError` on it (`n3 = 0`). That was previously read as
"not a camera, expected for a non-camera buffer" — the reading was correct, but the consequence
was missed: the resolve is naming a viewport buffer as its camera.

**What still stands:** gates 1–3, which rest on `camframe` adjacency, climbing `patch=ok`, and
the camera's orientation changing (`fwd` −0.136,+0.717,−0.683 → +0.073,+0.325,−0.943). None of
that depends on `check_reproject.py`. Camera *decodes* are still happening (`decodes` reaches
154 645), so the CPU-side path produces camera values — there is simply no offline payload from
this run containing a full camera matrix to test them against.

This *was* the sharpest open question in the project — if the resource being published is a
viewport buffer, what is actually being decoded as the camera, and from where? **It is answered
in §3c: nothing more was sampled from the dump; a purpose-built diagnostic read the mapped
constant buffer directly instead.**

The live self-check in `report()` also passes: `vp*pos=(1.22e-4, 0.00e0, -0.099854, 0.00e0)` and
`(-1.22e-4,-2.44e-4,-0.100067,0.00e0)` — x, y and w ≈ 0, z ≈ `m23`, exactly as `camera.rs:878`
predicts for a camera transformed by its own view-projection.

### The decisive argument for freshness, stated plainly

`camframe` adjacency is **largely structural** — `CAM_PREV` stores frame `k`, the next present
reads `prev_k` and `k`, and `advance_frame()` increments once per present. Adjacency alone would
prove nothing. This was correctly flagged in the s35 archive and still stands.

What *does* prove the matrix is fresh is that **the camera's orientation changes**:

- Wing-suit run (frozen): `pos` identical **and** `fwd` identical across 73 000 presents.
- This run (live): `pos` identical (the player had stopped moving) **but `fwd` changed**.

`fwd` is derived from `cam.r[2]`, read fresh by `subscribe()` every present. A frozen camera
cannot produce a changing `fwd`. That is the discriminator the earlier runs lacked.

### Honest limits on gate 4

`check_reproject.py` tests the **math**: with previous matrices equal to the current ones, a
pixel must reproject onto exactly itself. It does **not** test whether the two matrices belong
to two different adjacent frames. Freshness rests on §3's orientation argument, not on gate 4.

`0x2f0ae9e0` and `0x2f0af2f0` raise `ZeroDivisionError` in `check_vp.py:72` (`m22 = -sum(...)/n3`).
Those are not cameras. Expected for non-camera constant buffers, not a defect.

### 3c. VERIFIED: camera provenance is closed (`FC3_TAA_CAMPROV`)

Run: game PID 19748, `-Taa 1 -Dump 0 -Cam 1 -Hw 0.9 -Jit 1 -Rb 0`, `FC3_TAA_CAMPROV=1`.
Build md5 `8e649897aee3346e0ed0d3552d7c9037`, uniform across all five DLL paths before launch.
Evidence: `evidence/s38c_provenance.txt` — 68 samples, every 300 frames, `prov #0` → `#20100`.

Why this diagnostic instead of more dump sampling: the `-Dump` path records 127 payload lines out
of 12 233 `map` lines, so it never captured the camera-bearing mapping (§3b). `CAMPROV` instead
hooks the resolve's own constant buffer and reads it back.

```
taa: prov #15000 res=0xf05ac70 camframe=15000/14999 \
     m=(0.804380,1.430009,-1.000013,-0.100001) pos=(-1926.6,2391.2,188.9) \
     cb_vs_struct_maxdiff=0.000e0 invVxV_minus_I=1.192e-7 \
     VP_at_pos=(0.00e0,0.00e0,-0.100098,0.00e0) finite=true temporal=on
```

Every field is identical across all 68 samples except `camframe` (advancing 1 per resolve) and
`VP_at_pos.y` flipping between `0.00e0` and `3.05e-5` (float noise).

| field | value | what it proves |
|---|---|---|
| `cb_vs_struct_maxdiff` | `0.000e0`, 68/68 | **The load-bearing one.** Reads the *mapped* constant buffer back out and compares it against the struct that filled it, so it covers the transpose and the memcpy. Zero means what the GPU reads is byte-identical to what the decoder produced. |
| `invVxV_minus_I` | `1.192e-7` | inverse view × view = identity to float32 epsilon |
| `VP_at_pos` | `(0, 0, m23, 0)` | the camera transformed by its own view-projection lands exactly where `camera.rs:878` predicts |
| `finite` / `temporal` | `true` / `on` | no NaN, temporal resolve active in every sample |
| `res` | `0xf05ac70` | constant. `0x2f0ae9e0` in §2/§3b is the *same* buffer at a different address — ASLR across processes, not a different buffer. The projection scalars are identical. |

Camera re-checked live in the same run: holding W (`ui_click.py --key 0x57 --hold 1200`) moved
`pos` from `(-1926.6,2391.2,188.9)` to `(-1927.2,2393.8,189.0)`, so this is a real camera and not
a frozen one.

**What this does not prove.** Resource → decode → publish → CB is faithful; it says nothing about
whether the *source* of that resource is the view the renderer used for the frame. That remains
the one foundational gap, and it is a different question from everything in §3b.

**Gate 4 is still UNVERIFIED.** `check_reproject.py` has no payload that decodes to a camera, so
it still cannot test these matrices. It is now documented as a *unit test* of the reprojection
math, and must not be promoted to engine verification.

---

## 4. Negative results that still stand

Do not redo any of these.

- **Cheat Engine signatures do not exist in this build.** `FarCry3_Screenshooting.CT` targets
  `FC3_d3d11.dll` with `F3 0F 10 40 10 F3 0F 11 85 48` and `F3 0F 10 4F 28 F3 0F 10 46`.
  Neither matches. That lead is closed, not merely untried.
- **`UpdateSubresource` is not the camera's route** — hook fired, CB-sized candidates reached,
  zero camera decodes.
- **Width-unknown map skips are texture mappings**, not the camera CB (7.9 M skips, all `type=4`).
- **The dense bind-time CBREAD scan hangs the render thread.** `readback_cb` issues a blocking
  `Map(READ)` from *inside* a `SetConstantBuffers` hook — a sync issued while the command list is
  still being recorded on the same thread. Two screenshots 3 s apart were byte-identical and the
  overlay's own graph reported a single `max: 240019.3 ms` frame. **Unfixed.** Always pass
  `-CbRead 0`.
- **`SMOKE TEST PASS` does not prove the production shader correct** — the smoketest splits
  device/swapchain across the two DLL images and cannot exercise depth.

---

## 5. What is still good

- **Depth acquisition: solved.** The engine clears scene depth twice per frame; only the *second*
  clear's pre-state holds it. Persistent GPU texture (1280×720, `R24G8_TYPELESS`=44, samples=1,
  USAGE_DEFAULT, BIND_SHADER_RESOURCE) + SRV in `R24_UNORM_X8_TYPELESS`=46, filled by
  `CopyResource` inside the `ClearDepthStencilView` hook. Validated against ReShade's
  `DisplayDepth` via `SHOWDEPTH=4`.
- **Linearisation and reconstruction:** round-trip passes. Endpoints `|-m23/m22| = 0.1000003`
  (near), `|-m23/(1+m22)| = 7692` (far). Rounding matters only at the far endpoint since
  `m22+1 ~ 1.3e-5`.
- **Rejection classifier + `SHOWDEPTH=5` reason map + byte-exact histogram readback.**
  Last measured histogram: 57.8 % accepted, 41.2 % sky, 1.0 % depth discontinuity,
  0.03 % invalid previous clip W. **Caveat: that histogram was measured under the s35 stale-camera
  premise and should be re-measured now that the camera is known live.**
- **Jitter mechanics, traced:** `patch_jitter` (`camera.rs:743`) adds `A*R_row2[j]` to `row0[j]`,
  moving `clip.x` by `-A*w`, so the NDC shift is depth-independent — one uniform offset per frame,
  not per-pixel. `tools/jitter_check.py`: shipping sign reproj error `3.553e-15`, inverted
  `2.342e-03` (~3 px of smear at 1280 wide). Current jitter is **2×2 at ±0.25 px, not Halton**.
- **No double-patching:** the `Unmap` hook is installed in only one image.
- **Camera provenance: closed** — `cb_vs_struct_maxdiff = 0.000e0` over 68/68 samples (§3c). The
  GPU reads exactly what the decoder produced.
- **`patch_jitter` no longer writes into read-only mappings** — gated on a writable
  `D3D11_MAP` with `D3D11_MAP_FLAG_DO_NOT_WAIT` (0x100000) masked off first. The `skip=` counter
  above is that guard firing correctly, not a failure.

---

## 6. Constraints in force

- "TAA the real deal" — no blur, no "like-TAA".
- `data_win32/` and saves are read-only. **Never start a new game** (NEW GAME is visible on the
  CONTINUE menu — never click it).
- No `winapi` crate; FFI is hand-declared `extern "system"`.
- **No subagents** (llama.cpp KV-cache contention).
- The crate is a `cdylib`, so there is no test harness — verify with `tools/` and the smoketest.
- `WebSearch` is broken (403); `FetchURL` works.
- `F10` opens the dump gate only on a **real** keypress — `GetAsyncKeyState` does not see injected
  keypresses, so `ui_click.py --key` cannot open it.
- `WebSearch`/Ghidra: Ghidra is at `X:\Ghidra`, a stated last resort.

---

## 7. Reproducing any of this

```bash
cd /c/vibedev/fc3_taa/taaproxy && cargo clean && cargo build --release --target i686-pc-windows-msvc
./tools/compile_hlsl.exe tools/taa_resolve.hlsl tools/shaders   # only if the shader changed; .cso is include_bytes!
SRC=taaproxy/target/i686-pc-windows-msvc/release/taaproxy.dll
for d in smoketest_bin/d3d11.dll smoketest_bin/dxgi.dll \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll" \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"; do cp -f "$SRC" "$d"; done
md5sum "$SRC" smoketest_bin/d3d11.dll smoketest_bin/dxgi.dll \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll" \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"    # exactly ONE distinct hash
cd smoketest_bin && FC3_TAA=1 FC3_TAA_VERBOSE=1 ./smoketest.exe # expect SMOKE TEST PASS
```

`cargo clean` is **mandatory** — the `.cso` is embedded via `include_bytes!` and cargo does not
track it.

In-world: `tools/launch_game.ps1 -Taa 1 -Dump 1 -Cam 1 -Hw 0.9 -Jit 1 -Rb 0 -CbRead 0`, navigate
with `tools/ui_click.py` (needs `./harness/.venv/Scripts/python.exe`), capture with `tools/cap_rect.py`.
Load takes 2–3 min; the menu is flaky and sometimes needs a second press.

Camera status:

```bash
grep -a "taa: cam" logs/proxy.log | sed 's/.*taa: cam/taa: cam/' | cut -c1-140 | tail -8
```

Provenance (needs `FC3_TAA_CAMPROV=1` in the environment at launch):

```bash
grep -a "taa: prov" logs/proxy.log | sed 's/.*taa: prov/taa: prov/' | tail -3
```

`logs/proxy.log` **appends across runs** (~26 MB after two runs). Slice by timestamp or by the
`res=` value, not by whole-file greps, when only one run's data is wanted.

Gate 4:

```bash
cd tools && ../harness/.venv/Scripts/python.exe check_reproject.py ../logs/proxy.log <res> --limit 3
```

---

## 8. The question for the reviewer

The camera is no longer the prime suspect, and provenance is now closed (§3c), so the remaining
aliasing — the stair edges, the sky rejection, the weak 2×2 jitter pattern — is a **reconstruction
quality** problem. One independently measurable change at a time:

1. **Sky reprojection.** Reproject *directions*, not positions: reconstruct the current
   view-space direction, transform by the inverse current view rotation only, project with the
   previous projection. **Camera translation must not affect it.** Give it its own reason code so
   the histogram keeps sky separate. Recovers temporal coverage for the ~41 % of pixels that
   currently never accumulate history.
2. **8-position Halton(2,3)**, with the amplitude expressed **in pixels** (`FC3_TAA_JAMP`) and
   **measured**, not assumed. The conventional ±0.5 px range is not automatically optimal, and
   more jitter positions ≠ more accumulated samples — history rejection and decay govern whether
   samples survive.
3. **Previous-depth history buffer**, replacing the current local depth-gradient rejection with
   real temporal depth validation.

Two things worth the reviewer's attention before any of that:

- **Re-measure the rejection histogram.** The 57.8 %/41.2 % figures predate the live-camera
  confirmation and may not describe the current build. Do not read 41.2 % sky as proof that sky
  reprojection is the biggest remaining win — some of those pixels are disoccluded or otherwise
  unsuitable for history reuse.
- **Temporal stability is unmeasured.** "The whole image jitters slightly when TAA is enabled"
  has never been separated into (a) expected raw-frame sampling jitter, (b) correct temporal
  reconstruction, (c) genuine history-accumulation instability. A fixed-camera sequence compared
  frame-to-frame with TAA on and off would settle it.

### What §3c changed about the ordering

Provenance was the blocker sitting in front of all three items above, and it is now closed. That
leaves exactly one foundational question and one measurement outstanding:

1. **Is the source matrix the game's rendering camera?** The pipeline is faithful; the *origin* of
   the data is still asserted, not demonstrated. This is the last foundational gap, and it is a
   fresh investigation — it should be scoped, not assumed.
2. **Temporal stability**, above. It needs a game run with captures, so it is a user decision.

**Deliberately not started:** sky-reprojection validation in-world, the Halton change, and
previous-depth history. All three are parked behind items 1–2.

**Sky reprojection is implemented, built, and deliberately unvalidated.** `ReprojectSky()` in
`tools/taa_resolve.hlsl` reprojects a sky pixel as a *direction with `w = 0`*, so the translation
column contributes nothing and only rotation moves it. Two new reason codes split the old
unconditional `R_SKY`: `R_SKYDIR` (white — accumulates) and `R_SKYHIT` (orange — the sky ray
lands on geometry). `R_SKY` survives only in the `DEPTH_REJECTION == 0` permutation, and the
function is wrapped in `#if DEPTH_REJECTION == 1` because its body reads `gDepthTex`, which that
permutation does not declare. The decoder carries 9 entries (`taa.rs` `NAMES`/`COLORS`,
`counts = [0u64; 9]`), and the histogram print is generic over the arrays so it flows through
without further edits.

**Untested convention:** `reproject_sky()` accepts `jx`/`jy` but nothing currently calls it with
nonzero values, so "jitter accounted for exactly once" is unverified. Fixing translation-induced
sky smearing could otherwise introduce jitter-dependent ghosting.

---

## 9. VERIFIED: temporal stability — no global movement, but the comparison is confounded

Run: game PID 21564, `-Taa 1 -Jit 1 -Hw 0.9`, build md5 `24d90844805035aa6d2e02d1e078c9e9`.
Tool: `tools/stability.py`. Crop 460×270 at screen (690,390) — rock, grass and path, chosen for
static high-contrast edges and clear of the perf overlay, minimap and FPS counter.

### The tool was validated before its numbers were trusted

Two controls, both of which caught real bugs first:

- `--selftest` is now **exact to 0.0000 px** on ±0.25 and ±0.5 shifts, the amplitudes that matter.
  Getting there rejected three designs: an unwrapped parabolic fit read 0.25 px as **0.143**, a
  0.2 px-grid refit overshot it to **0.436** (the correlation peak is broad and asymmetric, not
  quadratic), and a padded-peak search was off by exactly (160, 90) because `ifftshift` had already
  re-centred the spectrum. Final method: zero-pad the cross-spectrum ×4, which sinc-interpolates
  the correlation to 1/4 px.
- **Sensitivity control on real content:** `mad` was 0.039 with the camera static and **2.12** the
  moment the camera moved — 54×. So the capture path is live and the metric responds.

A first positive control *failed* and the reason was worth knowing: an injected `W` never moved the
camera (`pos=(-1925.2,2395.2,188.9)` and `fwd` identical across cam #93600→#94500). The tool was
not blind; the control was invalid. A real glide gave `mad` 2.12.

### Result: the resolved image does not translate

| burst | condition | consecutive-pair `mad` | global shift |
|---|---|---|---|
| A | TAA on | 0.197 | **0.0000 px on 79/79 pairs** |
| B | TAA off (F9) | 0.246 | **0.0000 px on 79/79 pairs** |
| C | TAA on again (F9) | — | **0.0000 px on 59/59 pairs** |

**197/197 pairs, no measurable global translation in any condition.** The user's "the whole image
jitters slightly when TAA is enabled" is **not reproduced** at this crop, this capture rate, or in
either condition. Confidence was healthy (`conf` median 2170–2670), so this is not the estimator
losing lock.

### What this experiment cannot show

The on/off comparison is **confounded by scene drift**, and the numbers say so plainly:

| comparison | mean \|diff\| |
|---|---|
| A vs B — TAA on vs off, seconds apart | 8.28 |
| A vs C — **same condition**, minutes apart | **12.21** |

The same condition drifting over minutes differs *more* than the two conditions differ. FC3
animates grass, water and light, so a single burst per condition cannot isolate the resolve's
effect. High-frequency (Laplacian) energy is no better: 37.63 / 38.00 / 38.98 across A / B / C —
it varies 3.5 % between two *TAA-on* bursts.

So: **stability is established, "TAA changes the picture" is not isolated.** A design that could
answer it would interleave the toggle within seconds rather than running one long burst per
condition, or average over many toggles.

### The F9 runtime toggle

`17be45f`. Both directions verified in-world, with `taa: history buffers cleared` firing on resume.

- `RUNTIME_PAUSED` gates `enabled()` on top of the env flag; `ENABLED` stays a `OnceLock` so the
  startup log still reports how the run was launched rather than the current state.
- Resuming *requests* a history clear rather than performing one: the toggle arrives on the marker
  thread and `ID3D11DeviceContext` belongs to the render thread. `clear_history()` is now shared
  by `ensure_history` and the resolve, which consumes the request before reading history.
- Jitter follows the pause, so an off segment is the plain game image with no offset left in it.

Note for future runs: `mode=off` in the `taa: resolve` line is **not** "TAA disabled". It is
`diag_mode()` returning `"off"` for no *diagnostic isolation shader* — the real resolve. `mode=FULL`
is the `enabled()` log line. Reading `mode=off` as disabled briefly sent this work down a wrong path.
---

## 10. THE RESOLVE IS A VISUAL NO-OP — the headline finding, and it reframes everything after it

§9 ended by saying the on/off question needed an interleaved design. `tools/ab_probe.py` is that
design, and it produced the single most important result of this session: **turning the resolve on
and off produces no detectable change to the picture.**

Run: game PID 20420, `-Taa 1 -Dump 0 -Cam 1 -Hw 0.9 -Jit 1 -Rb 0 -CbRead 0`, build md5
`7bc9aa92bcfcb28d792e44b70af03e47`. 10 interleaved on/off cycles, crop 460×270 at (690,390).

### The measurement

| comparison | median \|diff\| | n |
|---|---|---|
| **same state** (on-vs-on, off-vs-off) | **6.4425** | 20 |
| **opposite state** (on-vs-off) | **5.9936** | 25 |

The difference *between* conditions is **smaller** than the drift *within* one condition. Ratio
0.93×. Mean luminance is identical to three decimal places: **ON 120.449, OFF 120.428**.
`systematic |ON-OFF|` (difference after removing per-pair drift) mean **1.5010**, max **73.4713**.

Read plainly: two frames from the same TAA state are *more* different from each other than a frame
from each state is. Whatever the resolve computes, it is not changing the image.

### The user confirmed it independently, without any tooling

> "I've pressed f9 a few times and saw no difference only a small hitch"

and earlier, on the previous build: *"toggling them I see absolutely no visual difference."*

Two instruments, one instrumented and one human, same conclusion. The only artefact is the "small
hitch" — the history clear requested on resume, which is expected.

### The toggle itself is verified working — do not reopen this

Everything above rests on the gate actually stopping the resolve, so it was tested three ways:

1. One F9 press → exactly **one** log line (`taa: runtime toggle -> TAA OFF (F9) [dxgi.dll]`) and
   one beep. Before `cc3d528` each press flipped two independent per-image flags; they now share
   `RUNTIME_PAUSED`.
2. `tools/taa_toggle.py get` reads and writes the section from outside; readback confirmed every
   write.
3. **The gate really stops the resolve**: the counter froze at `#16200` across 6 s while paused
   (`before: resolve #16200` / `after 6s: resolve #16200`), and the last resolve line was 77 s
   stale.

Point 3 matters because resolving numbers *kept advancing* during the ON cycles interleaved with
OFF ones, which looked like a bug and is not one — the resolve legitimately runs in the ON segments
and stops in the OFF segments.

### Capture-path caveat, answered

The capture is `mss` on the **desktop**, i.e. downstream of DXVK and DWM. It is the final presented
image, not an intermediate buffer, and no earlier tap exists without a GPU readback. The crop sits
clear of the DXVK overlay (top-left), the frametimes graph and the minimap (both bottom-left). The
numbers corroborate this: a crop containing the per-frame graph would show a large, jittery
`same-state` median; it shows 6.44.

### The leading hypothesis, and why it fits

**The jitter is not reaching the constant buffers the game actually draws with.** If every frame is
rasterised on the same pixel grid, accumulating N identical frames averages to the *same image* —
so TAA ON would be exactly TAA OFF, which is what is measured here to within 4 %.

The supporting evidence is `patch=ok:7422` from an earlier run. But "ok" has only ever meant *the
buffer matched the camera shape*, never *the game drew the scene with this buffer*. That is the same
"is this the rendering camera?" gap that has been open since the provenance work (§3c) — provenance
proved resource → decode → publish → CB is lossless, which is a claim about *our* pipeline, not about
which CB the renderer consumes.

This hypothesis fits the no-op result well. It fits the user's older "soft but still has jaggies"
observation **less** well, and that tension is unresolved rather than explained.

### The next experiment: separate "inert" from "nothing to add"

Two distinct failure modes, and they are separable:

- **Inert** — the resolve output never reaches the presented back buffer.
- **Nothing to add** — it runs, reprojects correctly, and the blend is a no-op because the history
  is the same frame or because there is no subpixel offset to average.

A working resolve with correct reprojection should produce **visible trailing or ghosting when the
camera moves**. None was measured. The user glided on the microlight and reported nothing unusual,
but that was never instrumented — and injected input does not move the camera in this game (an
injected `W` left `pos` and `fwd` identical across cam #93600→#94500), so the glide required the
user, not a script.

Concretely, the decisive check is on the jitter itself: dump the patched CB bytes on `Unmap` and
confirm the `row0[j] += jx*R_row2[j]` offset is present in the buffer that renders the scene, not
merely in a buffer that resembles the camera. Note that `patch_jitter` (`camera.rs:900`) runs on
`Unmap` inside the **d3d11.dll** image while the resolve runs in **dxgi.dll** — the two meet only
through the shared section, so a patch landing in one image says nothing about the other.

### Still parked, and correctly so

8-sample Halton(2,3) and previous-depth history stay parked. Sky reprojection (`ReprojectSky()` in
`tools/taa_resolve.hlsl`) is built but unvalidated. Reconstructing quality is not the problem any
more — there is nothing visible to reconstruct.
