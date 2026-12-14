# Stage-1 investigation report — depth rewrite (REDESIGN_SPEC Rev. 4.3 §7 stage 1)

Date: 2026-12-14. Build under test: clean `tools/build.ps1 -DeployGame`, deployed
`d3d11.dll` md5 `44B201AF79114C4374BBF74B143FCA58`. Reference (stage 0): md5
`59AAD5F6ACF09E58173FA75E9E2482FF`, artifacts under `evidence/stage0_reference/`.
Stage-1 artifacts under `evidence/stage1_reference/`.

Evidence classes per spec §10: **[G]** documented D3D11 guarantee, **[S]** source fact,
**[E]** measured this stage, **[H]** unverified hypothesis.

Instrumentation added (observation-only, no behavior change): `taaproxy/src/depthsys.rs`
— `DeviceRegistry` (DeviceId at device creation, per-device state), the read-only V9
query, and the `[census]`/`[devreg]` hook-site census (site × context-pointer rows with
call counts and thread-id histograms, dumped every 1800 presents from `thunk_present`).
Wired at `hooks.rs:on_device_created`, the OM/clear/viewport/CB/Present/GetImmediateContext/
CreateDeferredContext thunks, and `taa::on_present` (resolve context).

## V1 / V8 — context identity and submission ordering (E1)

**Measured [E]:** in-world, every hooked context entry point fires on ONE context,
`0x8727da8`: census rows `omset_rt` (937,779 calls), `omset_rt_cap` (937,779),
`clear_dsv` (2), `set_viewports` (388,725), `update_subresource` (5), `ps_set_cb`
(4,602,291), `vs_set_cb` (4,621,292) — all `ctx=0x8727da8`, all `tid13160`.
The resolve's own context (`site=resolve`, 16,199 calls) is the same `0x8727da8`, and
`get_imm_ctx` maps device `0x854aabc` → `0x8727da8` on every one of its 16,201 calls.
`DeviceRegistry` device=1 is `dev=0x854aabc ctx=0x8727da8` — the hooked immediate context.
Other registered devices' contexts (`0x204594a0` device=3, `0x2404c208` device=11) never
appear at any hooked context entry point in-world.

**Conclusion for V1:** the OM-hook context IS the resolve context IS the hooked device's
immediate context — the G2/G3 ordering premises hold within that one context for this run.
**V8 remains INCONCLUSIVE [H]:** whether hooked-thread submissions are ordered relative
to the engine's own submissions on that context is not measurable from inside the proxy
(F7: the engine's primary submission path bypasses all hooks). No claim is made either way.

## V2 — deferred contexts (E6)

**Measured [E]:** `CreateDeferredContext` fired 9 times, all on device `0x854aabc`, all
on thread tid7316 (the device-creation thread), during startup: census row
`create_deferred ctx=0x854aabc calls=9 threads=[tid7316x9]`.
**Usage for depth work: unobserved [H].** No deferred context pointer ever appears at a
hooked entry point, and `ExecuteCommandList` is not hooked. Answer to the spec's open
question (§8 item 2): the engine DOES create deferred contexts; whether depth work uses
them is not established by this census.

## V3 — OM-hook threading reality (E3b)

**Measured [E]:** every in-world hooked context call is on ONE thread, tid13160
(OM hooks, viewport/CB binds, clear, present, resolve). The only other hooked-thread
activity is device-side setup on tid7316 (`get_imm_ctx` device-thread calls ×5 at load,
`create_deferred` ×9). The census found NO second thread entering OM hooks — the
multi-thread premise behind `MDPROBE_BUSY` (taa.rs:995-997) is not reproduced in this run,
and the single-render-thread assertion (taa.rs:566-570) is consistent with the observation.
**Caveat [H]:** absence of concurrent OM-hook execution is not evidence of immediate-context
exclusivity (spec §6.2 V10, E3 design): other threads may issue commands without entering
any hook.

## V5 — device census (E3/V5)

**Measured [E]:** 15 devices registered in one run (`[devreg] device=1..15`).
3 were created with a non-null immediate context (ids 1, 3, 11); 12 were created with
`ctx=0x0` (factory/swapchain paths reaching `on_device_created` without a context), and
for those the V9 query is reported `unavailable` by construction.
**Cross-device depth binds: unobserved [H]** — no census row pairs a hooked context with
a device other than `0x854aabc`/`0x8727da8`; whether depth resources ever cross devices
stays open.

## V9 — multithread protection state

**Measured [E]:** `GetMultithreadProtected()` = **FALSE** on all three devices where the
`ID3D11Multithread` QI succeeded (devices 1, 3, 11): `[devreg] … multithread_protected=FALSE`.
Matches the documented default (§6.1 G5b) — FALSE is the expected reading, not an anomaly.
**Branch consequence (spec §1.7):** protection off means the runtime does not serialize
immediate-context calls; whether FC3 serializes on its own, and whether hook-side issuance
at the OM point is safe under that serialization, is exactly what V10 must answer — and
V10 is inconclusive, so the issuance gate stays in force.

## V10 — issuance threads generally (E3c)

**Measured [E]:** all hooked context entry points in-world issue on tid13160; device-side
creation on tid7316. **Classification: INCONCLUSIVE.** Per the E3 design, serialization is
established only if (c) shows a single issuing thread across every observable entry point
AND the unhooked gap (F7) is bridged by other evidence. The first half holds for the
observable surface; the second half cannot be obtained from inside the proxy. The §1.7
issuance gate therefore stays in force permanently until new evidence exists. No
serialization proof is claimed.

## V11 — Contract R getter/policy coverage (static)

**Verified [S]/[G]:** `tools/probes/v11_getters/v11_probe.cpp` (compile-only, SDK
10.0.26100.0 `d3d11.h`) compiles clean: every policy-A capture need has a documented
getter — IA (`IAGetPrimitiveTopology`, `IAGetInputLayout`, `IAGetVertexBuffers`,
`IAGetIndexBuffer`), HS/GS/DS (`*GetShader/ConstantBuffers/Samplers/ShaderResources`),
VS/PS (`*GetShader/ConstantBuffers/ShaderResources/Samplers`), RS (`RSGetState`,
`RSGetViewports`, `RSGetScissorRects`), OM (`OMGetRenderTargets`, `OMGetBlendState`,
`OMGetDepthStencilState`), SO (`SOGetTargets`), predication (`GetPredication` +
`SetPredication`). Policy-B (UAVs) needs no getter: the diagnostic PS declares no UAV
outputs and R never calls `OMSetRenderTargetsAndUnorderedAccessViews` (§1.3.1 item 6).
**Consequence:** V11 no longer blocks Contract R; R remains gated by the stage-6
conditions (CB snapshot ordering contract, issuance gate, §1.3.1).

## Frame-time A/B (stage-1 acceptance)

Per-300-present window medians computed from the archived present heartbeats
(`taa: present #n` lines, `evidence/*/proxy_run*.log`):

| build | windows | median ms | p90 ms | max ms |
|---|---|---|---|---|
| stage 0 (`proxy_runB_hudtest.log`) | 467 | 9.42 | 12.15 | 23.99 |
| stage 1 (`proxy_runA_census.log`) | 54 | 9.34 | 10.00 | 20.87 |
| stage 1 (`proxy_runB_frametime.log`) | 79 | 9.34 | 10.50 | 30.69 |

Median frame time is identical within measurement noise (9.34 vs 9.42 ms, 0.9%); stage-1
p90 is slightly lower. **Zero frame-time delta** for the census instrumentation.
HUD Frame-time-ring averages (reference 18.55 ms vs stage-1 10.27 ms) are NOT used for the
acceptance: the ring holds only ~4 s of samples and averages over whatever window the
screenshot lands in (startup spikes dominate one sample); the log-window medians above are
the reproducible metric. Screenshots: `evidence/stage0_reference/runB_hud_frametime.png`,
`evidence/stage1_reference/runA_hud_frametime.png`.

## Process note — crash found and fixed during stage 1

The first stage-1 build AV'd at device creation (smoke test reproduced `0xC0000005`
without the game): the V9 query dereferenced the interface pointer as if it were the
vtable. Fixed by reading the vtable through `taa::vt`; smoke test passes, and all
artifacts above come from the clean post-fix build.

## Not addressed (out of stage-1 scope, per spec)

- V4/E5 slot-overwrite mechanism: user-run instrumented session, stop-and-ask item.
- E2 unbind-phase tension: experiment, not a stage-1 deliverable.
- V7 half-res staleness: experiment.
