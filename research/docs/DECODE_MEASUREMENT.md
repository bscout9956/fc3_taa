# Mid-gameplay camera decode: rejection measurement and root cause

Date: 2026-12-10. Scope: why the TAA resolve's camera decode ran once at scene init and then
froze for the rest of the run, and what the mid-gameplay 896-byte rejects actually were.
Driven with the harness (`launch_game.ps1 -Measure` -> `fc3_ctl.py enter` -> scripted WASD),
three runs, default in-world scenario.

## Symptom (the run that motivated this)

A confirmed in-world run decoded 20,328 times, but every decode happened in one 1.1 s burst
~41 s after launch (scene init), then never again through ~60 s of gameplay: `pubframe` froze
at 57 while `nxt` reached 4013, and the camera position never changed. The resolve therefore
reprojected against a ~4000-frame-old camera for ~98% of the run. The recurring reject log was
the instrument; the lead was two 896-byte buffers rejected mid-gameplay with camera-shaped
content failing `pos_w=1.0698775`.

## Root cause

`decode()` gated acceptance on float 155 — the word immediately after the position at
152..154 — being exactly `1.0`, on the assumption it was the position's homogeneous `w`.

Measurement disproved that assumption:

- Float 155 is a **dynamic field**, not the position's `w`. It drifts to ~1.20-1.27 during
  gameplay and is **shared across several buffers** — it identifies no particular camera.
- The real scene camera's float 155 sits at ~1.07 (the `pos_w=1.0698775` in the reject log),
  so the `== 1.0` gate rejected it.
- The gate admitted decodes during scene init, then began rejecting the live camera once
  gameplay moved float 155 off 1.0. That is the freeze: `pubframe` stops advancing, the
  published camera goes stale, and the resolve reprojects a ~4000-frame-old matrix.

The two mid-gameplay 896-byte rejects were the scene camera itself (896 bytes is the camera
buffer's size), failing only on the bogus `pos_w` gate.

## The fix

`taaproxy/src/camera.rs::decode_with` no longer gates on float 155. `pos_w_tol()` is retained
purely as a diagnostic — the reject log reports the deviation as `pwdev=` — but it does not
affect acceptance. The structural guards are what single out the camera; arbitrary buffers fail
them:

| guard | rejects when | meaning |
|---|---|---|
| `w_col` | `f[3] != 0 \|\| f[7] != 0 \|\| f[15] != 0` | P*R carries no translation, so the matrix w column must be empty except m23 |
| `norms` | row norms `<= 1e-4` / `n3 <= 1e-8` | includes the never-written (§11.0) all-zero buffers |
| `m22m23` | `\|m23\| >= 1.0` or `\|m22\| <= 1e-4` | m23 is a projection term (~-zn); larger is not this buffer |
| `identity` | `pos == (0,0,0)` | unwritten or identity buffer; world coords run into the thousands |
| `ortho_norm`/`ortho_dot` | decoded rows not orthonormal | arbitrary buffers |

## The instrumentation

Each `cam: reject` line now carries, per candidate:

- `tol` / `pwdev` — the (non-gating) pos_w tolerance and float 155's deviation from 1.0.
- `nz` — nonzero float count over the matrix head and position row. `nz=0` = mapped but never
  written (the §11.0 zero-position case); `nz>0` = written content a guard rejects.
- `wasdec` — how many times *this resource* decoded successfully before. `>0` is the
  "decoded at scene init, starts failing in gameplay" case a first-rejection-only log hides.
- `pubres` / `same` / `pubf` / `nxt` / `age` — which resource published the camera the resolve
  is stuck on, whether this reject *is* that resource, and how stale the published camera is.
- `pub=(m00,m11)` / `d=(dm00,dm11)` — the published camera's projection scalars and this
  candidate's deltas, so "is the rejected 896-byte buffer the scene camera or a different
  structure sharing its size" is answered per line.

## The three runs

| run | build | rejects by guard | pos_w | note |
|---|---|---|---|---|
| 1 (`proxy_s40.log`) | pre-fix | `pos_w=303`, `w_col=11`, `identity=1` | **303** | the freeze; camera-shaped buffers rejected on the bogus gate |
| 2 (`proxy_run2_measure.log`) | fixed | `w_col=2663`, `norms=1533`, `m22m23=13`, `identity=1` | **0** | camera decodes + tracks |
| 3 (`proxy.log`) | fixed | `w_col=613`, `norms=368`, `m22m23=4`, `identity=1` | **0** | camera decodes + tracks |

In runs 2-3 the decoded camera is live and moving: `pubframe` advances monotonically,
`camframe` tracks it, `stale=no`, and the position/orientation change under scripted movement
(`pos` shifting across `(-1910.4, 2388.5, 188.2) -> (2391.3, 187.4) -> (2395.3, 186.1)`, `yaw`
`-72.9 -> -97.6 -> -72.9`). The resolve reprojects a live camera, not a stale one.

## The §11.0 zero-position case

The `nz=0` rejects surface in both fixed runs (898 in run 2, 214 in run 3): buffers that are
mapped but never written, so every float is zero and they fail `norms` (row norms ~ 0). These
are **not** the scene camera — the camera buffer is written — so they are correctly rejected and
do not introduce per-run decode intermittency. `wasdec>0` is empty in both fixed runs, i.e. no
resource decodes successfully and then starts failing, which is the residual symptom the
instrumentation was built to catch. It does not occur.

## Verification

- Zero `pos_w` rejects in both fixed runs (303 -> 0).
- The camera decodes continuously and tracks movement (`pubframe` advancing, `stale=no`).
- No resource exhibits decode-then-reject (`wasdec>0` empty).
- Deployed to both loaded names: game-dir `d3d11.dll` and `dxgi.dll` are each md5
  `98bfa52b2913a9c7a4af6793892c4f13`, identical to `taaproxy.dll` (built 2026-12-10 14:38).
  Neither image is stale, so every instance loads the pos_w-gate-free build.

The `pos_w` gate was the single cause of the mid-gameplay freeze. Removing it restores
continuous, correct reprojection.

Note: a separate `0xc0000005` access-violation crash in `d3d11.dll` occurred at the end of run 3
(pid 26456, 17:47). It is **not** a regression from this fix — the fix removes a float
comparison and changes no memory access — and the proxy has crashed for days at several
different offsets (`0x27c6a`, `0x1e1d4`, pre-deploy) plus in `nvwgf2um.dll`/`dxgi.dll`/
`vulkan-1.dll`. Tracked as pre-existing instability for a dedicated stability pass.