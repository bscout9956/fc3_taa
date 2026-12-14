# Cyclic raw-frame ring — correctness audit (2026-12-13)

Audit of the cyclic accumulation ring in `taaproxy/src/taa.rs` performed before any
architectural change, per `research/docs/GOAL_CYCLIC_RING_AUDIT.md`. Line citations are
against the post-audit (instrumentation-free) tree; the tree at audit time is
`git stash`-free, i.e. what is deployed as `d3d11.dll` md5 `2C62B0891EE0D2C80E50424689D7A8A3`.

Evidence: `evidence/ring_audit/run6.log` (deterministic run, `FC3_TAA_RINGDIAG=1`,
cyclic armed at startup, entered game), plus `run4_full.log` / `run5_early.log` for the
earlier instrumentation iterations.

## 1. Resource hazards

**Statically verified — the destination ring texture is overwritten while still bound as
an SRV.** `bind_resolve_srvs` (`taaproxy/src/taa.rs:3657`) binds the ring SRVs to t3..t5
(`taaproxy/src/taa.rs:3777`), the resolve draws (`taaproxy/src/taa.rs:4281`), and then the
ring copy (`taaproxy/src/taa.rs:4288-4294`) `CopyResource`s into `RING_TEX[slot]` without
unbinding t3..t5 first; the game's bindings return only at `restore_state`
(`taaproxy/src/taa.rs:4311`). Per the D3D11 spec this is legal (no error, no undefined
pixels — the copy completes and the next bind resolves), so it is a state-hazard pattern
rather than a correctness bug.

**Draw/copy order verified.** The resolve draw and the ring copy are commands on the same
immediate context, issued in order (`draw_resolve` at `taaproxy/src/taa.rs:4281`, copy at
`taaproxy/src/taa.rs:4293`), so the draw that reads the ring completes before the copy
overwrites the destination slot. The copy is deliberately after the draw so the resolve
still reads k-1..k-3 while this frame's pixels are stored (`taaproxy/src/taa.rs:4284-4287`).

**Unverifiable — debug-layer hazard output.** The D3D11 debug layer is never enabled: the
proxy forwards the game's creation flags verbatim (`taaproxy/src/proxy.rs:103-116`), and no
debug-layer messages appear in any `logs/proxy.log` generation. Whether the driver's debug
layer would report a binding hazard for the copy-while-bound pattern is therefore neither
confirmed nor refuted; recorded as unverifiable with reason.

## 2. Initialization and lifecycle

Four defects were verified by code reading and by the deterministic run. All four are
fixed in the current tree (the fixes are production code and stay after instrumentation
removal):

1. **Uninitialized textures could be sampled as valid history.** No valid-history count
   existed; the shader's cyclic branch has no per-slot validity input. Fixed:
   `ring_valid_count()` (`taaproxy/src/taa.rs:666`) caps at three, and the enable flag is
   gated on it (`taaproxy/src/taa.rs:3355`), so the first resolves after any
   (re)creation or re-enable run the EMA path.
2. **Ring recreation left stale bookkeeping.** A resize or format change recreated the
   textures but left `FRAME_N` and `VP_HIST` declaring the fresh, uninitialized textures
   valid history. Fixed: `ensure_ring`'s recreate branch resets `FRAME_N` and `VP_HIST`
   together with the new textures (`taaproxy/src/taa.rs:2418-2421`).
3. **Re-enabling consumed stale history.** Toggling cyclic off and on again reused the old
   ring content. Fixed: `invalidate_ring()` (`taaproxy/src/taa.rs:673`) releases the ring
   and resets counter + VP history together; called from the resolve site whenever cyclic
   is disabled and a ring exists (`taaproxy/src/taa.rs:4202`).
4. **Camera-gap desync between pixel history and VP history.** A Present without a camera
   must not advance `FRAME_N` (that would pair slot n with no pushed matrix). Fixed:
   `RING_VP_PUSHED` (`taaproxy/src/taa.rs:658`) ties the copy to the push in the same
   Present (`taaproxy/src/taa.rs:4289`); the skip path leaves the ring untouched and logs
   capped (`taaproxy/src/taa.rs:4295-4308`).

Deterministic confirmation (`evidence/ring_audit/run6.log`): startup shows `valid=0..2,
gate=false` with invalid history excluded; the runtime toggle test (cyclic OFF at resolve
12, ON after three disabled resolves) and the resize simulation both log the counter and
VP history reset with the fresh textures (`after recreate FRAME_N=0 valid=0`); steady
state at resolve ~7200 / frame ~4915 shows `valid=3 gate=true ok=true`.

## 3. Frame/matrix correspondence — verified correct

At resolve k (before this Present's copy) slot j holds pixels stamped k-1-j, and
`VP_HIST[j]` is the push made at Present k-j. That push carries `vp_prev@k-j`, and the
camera contract defines `vp_prev@m` as the world->clip of frame m-1 — the frame history
was drawn with — with that frame's own jitter baked in (`taaproxy/src/camera.rs:763-766`,
`taaproxy/src/camera.rs:834-835`, `taaproxy/src/camera.rs:844-850`). Therefore slot j
(raw frame k-1-j) is paired with exactly VP(k-1-j), jitter included. The run's VP-push
lines confirm the adjacency (`cur=q prev=q-1` for every push, e.g. `cur=4900 prev=4899`),
and the shader consumes `gViewProjM2[j]` as frame j's own world->clip when reprojecting
the current world point into that ring frame's space (`tools/taa_resolve.hlsl:80-88`,
`tools/taa_resolve.hlsl:480-530`). Invariant A in the evidence proves the pairing holds
across startup, wraps (slot patterns `[2,1,0]→[0,2,1]→[1,0,2]`) and the toggle/resize
resets: stamps match `expect=[k-1,k-2,k-3]` newest-first and every sampled frame reports
`ok=true` for both the stamp check and the VP fingerprint check.

## 4. Deterministic verification

- **Invariant A (CPU bookkeeping): PASS.** Slot stamps newest-first equal expected frame
  ids at startup, steady state and after every wrap; `ok=true` on every sampled line.
- **Invariant B (GPU contents): PASS.** A dedicated 16x16 diagnostic ring copies a
  per-frame pattern with the production mechanism (SRV bound at t3..t5, `CopyResource`
  after the draw) and reads the pattern back through a staging texture: `sampled=3
  ok=true` from the fourth resolve on, `sampled=0/1/2` during startup with invalid history
  correctly excluded, zero `B FAIL` lines over ~7200 resolves.
- Environment note (not a code defect): this driver rejects `Map` with write access on
  textures (`E_INVALIDARG` for every map type), so the pattern source is written with
  `UpdateSubresource` (context slot 48, validated with `tools/input/vtslot.py` against the
  file's known anchors 8/14/47); read-side staging maps work, as the production readback
  path already proved.

## 5. Scope compliance

- EMA preserved: the cyclic branch is additive (`gCyclic.x` gate in
  `tools/taa_resolve.hlsl:492`); the EMA path is unchanged (`git status` shows only
  `taaproxy/src/taa.rs`, `taaproxy/src/cfg.rs`, `tools/launch_game.ps1` modified).
- No reprojection-algorithm or shader-math change: `tools/taa_resolve.hlsl` untouched.
- No texture-array rewrite, no unrelated refactoring.
- `data_win32/` and saves untouched.

## 6. Verified defects (all fixed) vs potential improvements

Verified defects (fixed, see section 2): missing valid-history count / uninitialized
sampling; stale `FRAME_N`+`VP_HIST` on ring recreation; stale-history consumption on
re-enable; camera-gap counter/VP desync.

Potential improvements (not defects, not done):

- Explicitly unbind t3..t5 before the ring `CopyResource` (`taaproxy/src/taa.rs:4293`),
  removing the state-hazard pattern even though the spec permits it.
- Per-slot validity weights in the shader so a partially valid ring can contribute
  instead of gating the whole resolve off (needs a shader change — out of audit scope).
- Debug-layer capture tooling to settle the hazard severity question of section 1.
- Texture-array rewrite of the ring (out of scope by contract).

## 7. Unverifiable items

- Debug-layer hazard output for the copy-while-bound pattern (debug layer never enabled;
  proxy forwards game flags verbatim, `taaproxy/src/proxy.rs:103-116`).
- A real OS resize event: only `ensure_ring`'s recreate branch was exercised, via a
  size-skew simulation; a real resize runs the same release/recreate/reset code path.
- Severity (visual impact) of the unbind hazard: no debug layer, and cyclic mode has no
  visual validation run in this audit (deterministic invariants only, per contract).
