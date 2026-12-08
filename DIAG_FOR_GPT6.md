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

**Read §3b before trusting anything in §3.** It retracts a verification claim this briefing
originally made.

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

**This is the sharpest open question in the project:** if the resource being published is a
viewport buffer, what is actually being decoded as the camera, and from where?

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

Gate 4:

```bash
cd tools && ../harness/.venv/Scripts/python.exe check_reproject.py ../logs/proxy.log <res> --limit 3
```

---

## 8. The question for the reviewer

The camera is no longer the prime suspect, so the remaining aliasing — the stair edges, the
41.2 % sky rejection, the weak 2×2 jitter pattern — is a **reconstruction quality** problem.
The proposed order, one independently measurable change at a time:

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
  confirmation and may not describe the current build.
- **Temporal stability is unmeasured.** "The whole image jitters slightly when TAA is enabled"
  has never been separated into (a) expected raw-frame sampling jitter, (b) correct temporal
  reconstruction, (c) genuine history-accumulation instability. A fixed-camera sequence compared
  frame-to-frame with TAA on and off would settle it.

**Deliberately not started:** all three items above. The go-ahead is the user's.