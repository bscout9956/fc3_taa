# FC3 TAA mod — briefing for an outside reviewer (Session 35)

Written 2026-12-08. Audience: a fresh reviewer with no access to this session's history.
Everything marked **VERIFIED** was measured this session or checked by a script in `tools/`.
Everything marked **ASSUMPTION** has not been tested. Do not treat an assumption as a finding.

The previous briefing (`DIAG_FOR_GPT6_s34_archive.md`) recommended sky reprojection next.
**That recommendation is void.** Its premise — that depth acquisition and reprojection were
working and only sample coverage remained — is false. This briefing supersedes it.

---

## 1. The headline

**The camera the TAA resolve reprojects against is a stale loading-screen camera. It has
never updated once during gameplay.**

The reviewer's own step 1 ("log PATCH_OK and PATCH_SKIP alongside the camera frame
information — this closes the last unverified link") found this. The link did not close.
It broke.

---

## 2. VERIFIED: the camera stops decoding at present ~2280

Four independent in-world runs. Two counters froze permanently:

| counter | run A | run B | run C | run D |
|---|---|---|---|---|
| `decodes` (camera publishes) | 131432 | 102275 | 137268 | 127105 |
| `patch=ok` (jitter applied) | 1923 | 1316 | 2085 | 1898 |
| `rejects` | climbing | climbing | climbing | climbing |

- `decodes` increments only inside `publish()` (`taaproxy/src/camera.rs:226`), which runs
  when a mapped buffer successfully decodes as a camera.
- Every camera decode milestone in the log lands at **present <= 2280** (~19 s in, the
  menu/loading phase). Nothing after that, across up to 95,000 presents.
- `rejects` keeps climbing at ~400–600 per present throughout, so the hook path is alive
  and buffers are flowing through it. 309 distinct resources appear in the reject log, with
  new ones right up to present 90,600.

### This is not a static-camera artifact

The player walked out of the container and took the wing suit high over the ocean — a large
amount of camera motion. The published camera did not move at all:

```
pos=(-1925.5,2396.4,188.9) fwd=(-0.272,+0.962,-0.007) yaw=-178.5 pitch=-74.2
```

Identical at present 8400 and present 81300, while the captured frame showed a completely
different view (`logs/afterW/moved.png` in the session log).

### Consequence

Every quality judgement made before this session was produced with a stale view-projection
matrix:

- the 57.8% acceptance / 41.2% sky rejection histogram,
- "soft but still aliased" images,
- "the whole image jitters slightly when TAA is enabled".

None of those measure what the previous briefing claimed they measured.

---

## 3. Two corrections to claims made in the previous briefing

1. **"Camera frame adjacency confirmed, stale-matrix pairing ruled out" was WRONG.**
   `cam_frame` is a local present counter — `frame_index()` at `camera.rs:592`, advanced by
   `advance_frame()` once per present. It is not an upload counter. Its adjacency (`prev ==
   cur - 1`) was true by construction and proved nothing about buffer freshness.

2. **The rejection histogram does not certify reprojection.** It was measured with a camera
   that was neither moving nor matching the scene. Low failure rates under a stale camera
   are meaningless.

---

## 4. VERIFIED: what the three probes ruled out

Three narrow, budget-limited probes were added to `taaproxy/src/lib.rs`. Each one logs that
it actually ran, so the negatives are real rather than silent.

### (a) UpdateSubresource — RULED OUT

Hooked at `lib.rs:1397`. Filtered to CB-sized sources (624–4096 bytes) whose destination is
in `cb_seen()` (bound to a shader stage via `PSSetConstantBuffers`/`VSSetConstantBuffers`).

The filter is reached — `probe: usr candidate res=... bound=Some(768) row=4422` lines appear.
**Zero camera decodes resulted.** The camera does not arrive via UpdateSubresource.

### (b) Width-unknown map skips — RULED OUT

`res_byte_width()` returns `None` only when the QueryInterface for `ID3D11_BUFFER` fails,
i.e. the resource is a texture. Counting them instead of budgeting them (the first twelve
had all landed before the first present, which would have hidden every in-world skip):

```
probe: unmap res=0x4af08758 type=4 skipped, width unknown, skip #7924000
```

7.9 million skips, all `type=4` (WRITE_DISCARD). These are texture mappings, not the camera CB.

### (c) Persistent-mapped buffers — CLOSEST, BUT STILL NEGATIVE

`probe_persistent()` scans `map_info()` every 20,000 unmaps. It found the camera resource
itself (`cam res=0x28815230`) surviving in the map table, with a **different data pointer on
every scan**:

```
probe: persistent res=0x28815230 len=896 type=4 data=0x2d66ec00 ...
probe: persistent res=0x28815230 len=896 type=4 data=0x2d970c00 ...
probe: persistent res=0x28815230 len=896 type=4 data=0x2d6c3c00 ...
```

So **`Map` fires repeatedly in-world**. But 511 of 517 scans returned `ERR pos_w`; the six
`OK` results are all at present 2040–2280, the menu. `camera::explain()` was added to report
the rejecting guard, because `note()` logs a rejection only once per resource and a resource
that already has one on file is otherwise silent.

### Net state

`Map` fires in-world. `Unmap` — the only trigger `note()` hangs off — does not. And by the
time anything reads the mapped pointer, the contents are no longer a camera.

---

## 5. The unresolved question

**Where does the live camera go?** Three CPU-side upload paths are now excluded:
`Map`/`Unmap` (fires early only), `UpdateSubresource` (fired, no camera), texture map skips
(wrong resource class).

ASSUMPTION, not verified: that the camera reaches the GPU at all through a D3D11 constant
buffer we can observe. It may be baked into vertex data, or written through a path the hook
set does not cover.

---

## 6. An open lead: the Cheat Engine table

`FarCry3_Screenshooting.CT` contains an Auto-Assembler script whose scan targets are
**`FC3_d3d11.dll`** — the game's own DX11 wrapper in `bin/`, not the exe:

```
aobscanmodule(INJECT,FC3_d3d11.dll,F3 0F 10 40 10 F3 0F 11 85 48)
aobscanmodule(FOV,FC3_d3d11.dll,F3 0F 10 4F 28 F3 0F 10 46)
```

`INJECT` captures the camera object in `eax` (`mov [pCamera],eax`, then `movss xmm0,[eax+10]`).
`FOV` captures it in `edi` and reads `[edi+0x28]`.

The `pCamera`/`fov` entries in the table are registered symbols from that script, not
concrete addresses, so the table cannot be used directly — but the two signatures can.

**The caveat that matters:** this is a *screenshooting* table. If those hook sites live in
code that only runs when a screenshot is taken, they are useless for a per-frame read. That
has not been checked and is the first thing worth checking.

Ghidra is at `X:\Ghidra` and is a stated last resort, but scanning `FC3_d3d11.dll` for these
two signatures is far cheaper than that.

---

## 7. What is still good

Do not redo any of this:

- **Depth acquisition: solved.** The engine clears scene depth twice per frame; only the
  *second* clear's pre-state holds it. Persistent GPU texture (1280x720, `R24G8_TYPELESS`=44,
  samples=1, USAGE_DEFAULT, BIND_SHADER_RESOURCE) + SRV in `R24_UNORM_X8_TYPELESS`=46, filled
  by `CopyResource` inside the `ClearDepthStencilView` hook. Validated against ReShade's
  `DisplayDepth` via `SHOWDEPTH=4`.
- **Linearisation and depth reconstruction:** the round-trip test passes. Endpoints are
  `|-m23/m22| = 0.1000003` (near) and `|-m23/(1+m22)| = 7692` (far). Rounding matters only at
  the far endpoint because `m22+1 ~ 1.3e-5`.
- **Rejection classifier + `SHOWDEPTH=5` reason map + byte-exact histogram readback.**
- **Jitter mechanics, traced:** `patch_jitter` (`camera.rs:743`) adds `A*R_row2[j]` to
  `row0[j]`, moving `clip.x` by `-A*w`, so the NDC shift is depth-independent — one uniform
  offset per frame, not per-pixel. `tools/jitter_check.py` passes: shipping sign gives reproj
  error `3.553e-15`; inverted gives `2.342e-03`.
  Current jitter is 2x2 at +/-0.25 px, **not Halton**.
- **No double-patching:** `hook Unmap` is installed in only one image, so jitter is applied
  exactly once.

---

## 8. Constraints in force

- "TAA the real deal" — no blur, no "like-TAA".
- `data_win32/` and saves are read-only. Never start a new game.
- No `winapi` crate; FFI is hand-declared `extern "system"`.
- **No subagents** (llama.cpp KV-cache contention).
- The crate is a `cdylib`, so there is no test harness — verify with `tools/` scripts and
  the smoketest.
- `WebSearch` is broken (403); `FetchURL` works.
- `SMOKE TEST PASS` does **not** prove the production shader correct — the smoketest cannot
  exercise depth (it splits device/swapchain across the two DLL images).
- The reviewer's standing instruction to stop adding diagnostic machinery unless it answers
  a specific question was followed: all three probes were budget-limited and each logged that
  it fired.

---

## 9. Reproducing any of this

```bash
cd /c/vibedev/fc3_taa/taaproxy && cargo build --target i686-pc-windows-msvc   # syntax check
./tools/compile_hlsl.exe tools/taa_resolve.hlsl tools/shaders                 # only if shader changed
cargo clean && cargo build --release --target i686-pc-windows-msvc            # clean: .cso is include_bytes!
SRC=taaproxy/target/i686-pc-windows-msvc/release/taaproxy.dll
cp -f "$SRC" smoketest_bin/d3d11.dll && cp -f "$SRC" smoketest_bin/dxgi.dll
cp -f "$SRC" "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll"
cp -f "$SRC" "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"
md5sum "$SRC" smoketest_bin/d3d11.dll smoketest_bin/dxgi.dll \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/d3d11.dll" \
  "/y/SteamLibrary/steamapps/common/Far Cry 3/bin/dxgi.dll"   # four identical, and new
cd smoketest_bin && FC3_TAA=1 FC3_TAA_VERBOSE=1 ./smoketest.exe  # expect SMOKE TEST PASS
```

In-world: `tools/launch_game.ps1 -Taa 1 -Cam 1 -Hw 0.9 -Jit 1 -Rb 0`, navigate with
`tools/ui_click.py`, capture with `tools/cap_rect.py` (needs `./harness/.venv/Scripts/python.exe`).
Read the counters with:

```bash
grep -o "cam #[0-9]* .*decodes=[0-9]* .*patch=ok:[0-9]* skip=[0-9]*" logs/proxy.log | tail -5
```

Key log files: `logs/proxy_s1_jitter.log` (run A), `logs/proxy_s1_camfreeze.log` (run B, with
the wing-suit motion), `logs/proxy_probe4_skiprate.log` (skip-rate probe).

---

## 10. The question for the reviewer

Given that three CPU-side upload paths are excluded, which is worth the next build cycle:

1. **Scan `FC3_d3d11.dll` for the two Cheat Engine signatures** and determine whether those
   sites run per-frame or only on screenshot. Cheap and decisive; dead end if screenshot-only.
2. **Keep hunting the constant buffer** — e.g. that `Unmap` is missed on some context, or the
   CB is read through a path the hook set does not cover. More probing of the area that just
   failed three times.
3. **Stop reading the camera from the CPU entirely** — reconstruct it from data already
   captured, or read it back at draw time with the existing CBREAD machinery. Bigger change,
   but sidesteps the unknown.

Note that sky reprojection and the 8-sample Halton sequence are both blocked behind this.
Tuning either against a stale matrix produces measurements that mean nothing.