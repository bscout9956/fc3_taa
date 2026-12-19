# Depth candidate & capture system — full architectural review

> **Staleness notice (added 2026-12-19).** This review describes the architecture *as it
> stood before the rewrite*. Stage 7 has since landed: `publish_depth_source` and the
> `DEPTH_TEX`/`DEPTH_SRV`/`DEPTH_MODE` statics are deleted, and `depthsys.rs` is the sole
> depth authority (see `AGENTS.md` and `STAGE7_REPORT.md`). Consequently:
>
> - Every `file:line` citation in **§1–§3** predates the rewrite and no longer resolves —
>   `taa.rs` is now 3,599 lines (this review cites 4,523) and `reshade_depth.rs` is 576
>   (cited as 1,019). Read those sections as the *pre-rewrite* picture, not as a map of
>   the current tree.
> - **§4 (F1–F13 established facts, A1–A11 assumptions) and §5 (ranked problems) are the
>   live evidence base** — they are what `REDESIGN_SPEC.md`'s K1/K2/K3 hard requirements
>   rest on, and they still hold.
> - **§6 and §7 were superseded** by `REDESIGN_SPEC.md` (the proposed architecture, as
>   built) and by `STAGE1_INVESTIGATION.md`–`STAGE7_REPORT.md` (what each stage actually
>   did). §6.2's two honest caveats — the observability gap is not architectural, and async
>   validation needs its own correctness discipline — are still the right reading.

Date: 2026-12-14. Method: static analysis only (no game runs, no builds, no code changes).
Every factual claim cites `file:line` in the current working tree. Experimental facts are
cited to the repo's own evidence documents (`docs/CURRENT-ISSUES.md`, `docs/PERF_REGRESSION_VERDICT.md`,
`docs/PERFORMANCE_ANALYSIS.md`) and the code comments that record the measurements.

Primary sources:

- `taaproxy/src/taa.rs` (4,523 lines) — resolve pass, capture slots, content gate, readback, marker logic.
- `taaproxy/src/reshade_depth.rs` (1,019 lines) — ReShade-ported depth-stencil tracker (the "sole depth path" per AGENTS.md).
- `taaproxy/src/thunks.rs` — the D3D11 vtable thunks that feed both systems.
- `taaproxy/src/hooks.rs` — hook installation (device, context, chained observer, clear hook).
- `taaproxy/src/lib.rs` — shared statics (`DEVICE`, `CTX`, `LAST_DSV`, `RES_MAP_CAP`/`cap_clear`).

---

## 1. Lifecycle diagram: candidate discovery → resolve sampling

Two independent acquisition systems run side by side and share one publication slot
(`DEPTH_TEX`/`DEPTH_SRV`). Both are fed by the same hooks.

```
 GAME (renderer, submits geometry via register-indirect calls — invisible to hooks)
  │
  ├─ ID3D11Device::CreateTexture2D (slot 5)            thunks.rs:871
  │    ├─ single-sample D/S bind?  → reshape desc: typeless + SRV bind flag
  │    │     reshade_depth::rewrite_texture_desc       reshade_depth.rs:417
  │    │     reshade_depth::note_texture  → tracker `resources` registry
  │    │                                          (cap 64, half-evict)  reshade_depth.rs:434
  │    └─ D/S bind flag (non-rewritten path) →
  │          taa::note_depth_texture → DEPTH_ALL registry (cap 32, drain-oldest)
  │                                   + DEPTH_TEX/DEPTH_SRV "held" candidate
  │                                   + DEPTH_MODE=0 reset               taa.rs:1685
  │
  ├─ ID3D11Device::CreateDepthStencilView (slot 10)    thunks.rs:1154
  │    ├─ thunks::note_dsv_tex   → DSV_TEX view→tex map (cap 64)  thunks.rs:1345
  │    └─ reshade_depth::note_dsv → dsv_to_resource map (uncapped) reshade_depth.rs:488
  │
  ├─ ID3D11DeviceContext::OMSetRenderTargets (slot 33, chained rt→cap→native)
  │    hooks.rs:211, hooks.rs:244 (chain_capture_observer)
  │    thunk_omset_rt                                  thunks.rs:539
  │    ├─ LAST_DSV = incoming DSV (single global)     lib.rs:338, thunks.rs:548
  │    ├─ if changed: taa::snapshot_dsv(outgoing)     thunks.rs:555 → taa.rs:1263
  │    ├─ taa::bind_snapshot(incoming)  ["omi"]       thunks.rs:560 → taa.rs:1290
  │    ├─ camera::publish_dsv (shared section)        thunks.rs:564
  │    └─ reshade_depth::on_bind (per-ctx binds++)    thunks.rs:566 → reshade_depth.rs:505
  │    thunk_omset_rt_cap (inner chained callback)
  │    └─ taa::omic_probe  [marker-gated, back-buffer-sized only]
  │                                                   thunks.rs:613 → taa.rs:1314
  │    thunk_omset_rt_uav (slot 34) — same unbind snapshot path
  │                                                   thunks.rs:640
  │
  ├─ ClearDepthStencilView (slot 53)                   thunks.rs:1133
  │    ├─ taa::note_clear_dsv → unconditional capture if
  │    │     1-sample + FMT_R24G8_TYPELESS + back-buffer-sized   taa.rs:1626, gate 1669
  │    └─ reshade_depth::on_clear → backup CopyResource before clear
  │                                                      reshade_depth.rs:615
  │
  ├─ PSSetShaderResources (slot 8)                     thunks.rs:1263
  │    └─ taa::psr_snapshot per SRV → srv_texture → is_depth_candidate → snapshot_tex "psr"
  │                                                        taa.rs:1395 (fired 0 times in-world, s68)
  │
  ├─ Draw hooks (slots 12/13/20/21/38/39/40) → reshade_depth::on_draw
  │                                                      reshade_depth.rs:547 (~0 calls in-world)
  │
  └─ IDXGISwapChain::Present (slot 8)                  thunks.rs:823
       └─ taa::on_present                              taa.rs:4076
            ├─ BACK_W/BACK_H = back-buffer size       taa.rs:4130
            ├─ reshade_depth::run: commit stats → select → SRV →
            │     publish_depth_source → DEPTH_TEX/DEPTH_SRV/DEPTH_MODE=2
            │                                             taa.rs:4134, reshade_depth.rs:700, 952
            ├─ CAPTURED = 0 (per-frame clear)         taa.rs:4138
            ├─ [marker] capstats/livedepth readbacks  taa.rs:4144-4179
            ├─ tracker_depth = (DEPTH_MODE == 2)      taa.rs:4205
            ├─ normal_depth = fresh_capture_srv() (stamp < 240 frames)
            │                                             taa.rs:4216, 3618
            ├─ use_depth = tracker_depth && (marker || normal_depth != null)
            │                                             taa.rs:4221
            ├─ bind_resolve_srvs: t2 = marker ? (capture/capture_full/DEPTH_SRV)
            │                                   : normal_depth          taa.rs:3657
            └─ draw resolve → copy back → restore state

 CAPTURE PATH (feeds the resolve's t2 slot):
   snapshot_dsv/bind_snapshot → snapshot_tex               taa.rs:1414
     ├─ [marker + src=="om" + back-buffer-sized + candidate]
     │     unconditional capture_depth + stamp, early return (NO verdict)
     │                                                      taa.rs:1434-1450
     ├─ depth_verdict: cache (120-frame window) / attempt limiter /
     │     synchronous readback_stats                      taa.rs:1121
     ├─ [marker + src=="om" + back-buffer-sized] fresh mdprobe
     │     (budget 4000, 2-frame spacing, MDPROBE_BUSY)   taa.rs:1470-1529
     ├─ take rule: Some(false)→never; None→only if nothing proven;
     │     Some(true)→ marker: screen-shaped; normal: screen-shaped || rank>best
     │                                                      taa.rs:1532-1557
     └─ capture_depth → CopyResource into CAPTURES[(w,h)] slot (GPU→GPU,
          queued on the hook's context, ahead of any later clear)
                                                  taa.rs:871; ensure_capture 807
   note_clear_dsv → capture_depth (production path, no verdict)  taa.rs:1674
   omic_probe → capture_depth on good verdict               taa.rs:1375
```

---

## 2. State map: every candidate-related state and its owner

### 2.1 `taa.rs` statics

| State | Def | Kind | Written by | Read by | Notes |
|---|---|---|---|---|---|
| `DEPTH_TEX` / `DEPTH_SRV` / `DEPTH_W/H/FMT` | taa.rs:700-712 | AtomicPtr/U32 | `note_depth_texture` (1775-1780), `publish_depth_source` (1794-1798) | resolve binding (marker: 3678), `present_depth_probe` (4165-4176), HUD `depth_mode` | Single "held" candidate + tracker publication share these slots — two writers, one storage |
| `DEPTH_MODE` | taa.rs:702 | AtomicU32 (0/1/2) | `note_depth_texture` resets to 0 (1782); `publish_depth_source` sets 2 (1799) | `on_present` gate `tracker_depth` (4205), HUD | Never set to 1 anywhere in current code |
| `BACK_W/BACK_H` | taa.rs:717-718 | AtomicU32 | `on_present` (4130) | shape checks, `note_clear_dsv` gate, `omic_probe`, marker branches | Refreshed every present |
| `DEPTH_ALL` | taa.rs:735-737 | `Mutex<Vec<DepthCand>>` cap 32 | `note_depth_texture` (1726-1751) | `is_depth_candidate` (1406), `present_depth_probe` (1058) | Registry: (ptr, held ref, fmt, w, h); drain-oldest on full |
| `DEPTH_SEEN` | taa.rs:721-722 | `Mutex<Vec<usize>>` cap 64 | `note_depth_texture` (1754-1765) | log dedup only | Cleared wholesale at cap |
| `DEPTH_VERDICT` | taa.rs:969-970 | `Mutex<HashMap<usize,(bool,u32)>>` | `depth_verdict` (1180-1187) | `depth_verdict` cache (1131-1139) | Keyed by raw texture pointer; freshness window `DEPTH_PROBE_SPACING=120` resolves (965) |
| `PROBE_ATTEMPT` | taa.rs:977 | `Mutex<HashMap<usize,u32>>` | `depth_verdict` (1144-1154) | same | Rate limiter: one attempt/texture/window regardless of outcome |
| `CAPTURE_TEX/SRV/W/H` | taa.rs:755-758 | AtomicPtr/U32 | `ensure_capture` (860-863), `capture_depth` (901, 916-918) | `fresh_capture_srv` (3619-3624), marker bind (3687), capstats (4147-4155) | Borrowed aliases of the most-recently-captured `CAPTURES` slot |
| `CAPTURE_SRC` | taa.rs:759 | AtomicU64 | `capture_depth` (919) | `[ndbind]` log (3766) | Source pointer of last capture |
| `CAPTURES` | taa.rs:771-776 | `Mutex<HashMap<(w,h),CaptureSlot>>` | `ensure_capture` (854-858) | `capture_depth` (890-896), marker bind `capture_full` (3707-3712) | Persistent per-size GPU capture textures + SRVs; process lifetime |
| `CAPTURED` | taa.rs:784 | AtomicU32 | set 1 in `capture_depth` (942); cleared in `on_present` (4138) | **never read** | Write-only flag (verified by grep: 3 sites, no load) |
| `CAPTURE_GOOD_RANK` | taa.rs:1101 | AtomicU64 | `snapshot_tex` (1598-1600) | `snapshot_tex` take rule (1531, 1554) | `capture_rank`: screen-shaped bit `1<<40` | px (1107-1114) |
| `CAP_WRITTEN_FRAME` | taa.rs:1021-1022 | `Mutex<HashMap<(w,h),u32>>` cap-16-insert | `snapshot_tex` (1604-1612, verdict-gated), marker branch (1440-1446, **unconditional**), `omic_probe` (1376-1382) | `fresh_capture_srv` (3626-3629), marker `full_fresh` (3702-3705), `[ndbind]` (3756) | Freshness stamp; window `CAP_FRESH_FRAMES=240` (1025) |
| `MDPROBE_CAP/USED` | taa.rs:993-994 | const/AtomicU32 (4000) | `snapshot_tex` mdprobe branch (1491) | same | Marker-gated fresh-probe budget |
| `MDPROBE_BUSY` | taa.rs:998 | AtomicU32 | swap 1/0 in `snapshot_tex` (1477, 1528) and `omic_probe` (1349, 1385) | same | Serialises probes sharing one staging texture |
| `MDPROBE_FRAME_SPACING/LAST` | taa.rs:1005-1007 | const 2 / `Mutex<HashMap<usize,u32>>` | `snapshot_tex` (1480-1490) | same | One fresh probe per texture per 2 resolves |
| `OMIC_CAP/USED/FRAME_SPACING/LAST` | taa.rs:1011-1017 | AtomicU32/`Mutex` | `omic_probe` (1333, 1340-1352) | same | Marker-gated chained-observer probe budget (4000) |
| `MDPRES_CAP/USED` | taa.rs:1030-1031 | const 120 / AtomicU32 | `present_depth_probe` (1054, 1071) | same | Marker-gated Present-time probe budget; spacing 30 (1034) |
| `RESOLVE_OM_ACTIVE` | taa.rs:1236 | AtomicBool | `ResolveOmGuard` (1240-1253) | `snapshot_dsv` (1270) | Suppresses self-observation during the resolve's own OM setup |
| `MDSNAP/MDCAP/MDVERDICT_TICK`, log counters (`DEPTH_PROBE_LOGGED`, `DGATE_SKIP_LOGGED`, `SNAP_LOGGED`, `CAPTURE_LOGGED`, `CAP_SRC_LAST`, …) | taa.rs:945, 978-987, 760-763 | AtomicU32/U64 | various | log budgeting only | No functional effect |

### 2.2 `reshade_depth.rs` state (one global `Mutex<DeviceData>`, reshade_depth.rs:347-369)

| Field | Meaning | Bounded? |
|---|---|---|
| `resources: HashMap<usize, DepthStencilResource>` | Every single-sample D/S texture, with desc, per-frame stats, owned ref (`held`) | Cap 64, evict half (449-458) |
| `order: Vec<usize>` | Insertion order for eviction | — |
| `dsv_to_resource: HashMap<usize,usize>` | DSV → resource | **Uncapped** |
| `contexts: HashMap<usize, StateTracking>` | Per-context bound DSV + per-resource frame stats | Grows with context count (16 observed) |
| `agg: HashMap<...>` | Persistent per-frame merge buffer | Reused in place (fix 2026-12-13) |
| `backups: Vec<Backup>` | Per-selected-resource backup texture | One per selected resource ever (885-898) |
| `selected`, `selected_srv/sample/w/h/fmt` | Current selection + published SRV refs | — |

### 2.3 Shared statics (`lib.rs`)

| State | Def | Note |
|---|---|---|
| `DEVICE`, `CTX` | lib.rs:335-336 | Stored once, paired with the first hooked context (hooks.rs:347-353); `device_and_context` can overwrite `DEVICE` from the swapchain path (taa.rs:4414-4432) |
| `LAST_DSV` | lib.rs:338 | **One global** for all hooked contexts; written by `thunk_omset_rt` (thunks.rs:548) and `thunk_omset_rt_uav` (thunks.rs:636) |
| `RES_MAP_CAP=8192` + `cap_clear` | lib.rs:351-358 | Cap-and-clear policy for pointer-keyed maps; applied to `DEPTH_VERDICT`, `PROBE_ATTEMPT`, `MDPROBE_LAST`, `OMIC_LAST`, `CAP_WRITTEN_FRAME` (via `crate::cap_clear` at taa.rs:1149, 1185, 1340, 1484) — **not** to `DEPTH_ALL`/`DEPTH_SEEN`/`CAPTURES` (they have their own caps) |

### 2.4 View/resource maps (`thunks.rs`)

| Map | Def | Cap | Filled by |
|---|---|---|---|
| `DSV_TEX` (view→tex) | thunks.rs:1343 | 64 (1350) | `note_dsv_tex` from CreateDepthStencilView (thunks.rs:1185) |
| `SRV_TEX` (srv→tex) | thunks.rs:1355 | 512 (1362) | `note_srv_tex` from CreateShaderResourceView (thunks.rs:1257) |

Ownership summary: nothing is owned by a "depth system" object. `taa.rs` owns the capture
slots and registries as free statics; `reshade_depth.rs` owns one mutex-guarded struct;
`thunks.rs` owns the view maps. The only cross-system handoff is
`publish_depth_source` (reshade_depth.rs:952 → taa.rs:1793) writing into `taa.rs`'s
`DEPTH_TEX`/`DEPTH_SRV`/`DEPTH_MODE`.

---

## 3. Current architecture, area by area

### 3.1 Candidate discovery

**Where candidates originate.** Three registries, filled at different hook points:

1. `taa.rs` `DEPTH_ALL` — filled from `note_depth_texture` (taa.rs:1685), called by the
   `CreateTexture2D` thunk when the creation descriptor carries `BIND_DEPTH_STENCIL`
   (thunks.rs:904-905). This is the registry `is_depth_candidate` (taa.rs:1406-1411) checks.
2. `reshade_depth.rs` `resources` — filled from `note_texture` (reshade_depth.rs:434) on the
   *rewritten* path: any single-sample depth-stencil texture gets its descriptor rewritten to
   typeless + `BIND_SHADER_RESOURCE` before creation (thunks.rs:885-898,
   reshade_depth.rs:417-425). Note the rewrite path returns early (thunks.rs:897), so a
   rewritten texture does **not** also reach `note_depth_texture` — the two registries see
   disjoint sets of the game's depth textures except that `note_depth_texture` still fires
   for D/S textures on devices where… (in practice the rewrite covers all single-sample D/S
   textures, so `DEPTH_ALL` receives only what the rewrite declined: MSAA depth, or
   non-typeless-able formats).
3. The view maps `DSV_TEX`/`SRV_TEX` and `reshade` `dsv_to_resource` map views to textures.

**Which hooks observe them.** `CreateTexture2D` (device slot 5, hooks.rs:379-385),
`CreateDepthStencilView` (slot 10, hooks.rs:391), `CreateShaderResourceView` (slot 7,
hooks.rs:400), `GetImmediateContext` (slot 40) and `CreateDeferredContext` (slot 27) so
every context gets observation hooks (hooks.rs:192-230, 1297, 1321). Observation hooks:
`OMSetRenderTargets` (33, chained with the capture observer, hooks.rs:210-211),
`OMSetRTUAV` (34), `ClearDepthStencilView` (53), draw slots, `PSSetShaderResources` (8),
`ExecuteCommandList` (58).

**How identity is determined.** Raw COM pointer (`usize`) everywhere: `DEPTH_ALL` keys,
`DEPTH_VERDICT` keys (taa.rs:968 comment: "keyed by texture pointer, which is stable for
the lifetime of the resource"), `MDPROBE_LAST`, `OMIC_LAST`, `PROBE_ATTEMPT`, tracker
`resources`, `DSV_TEX`, `dsv_to_resource`. Dimensions and format are carried as metadata
but never form identity.

**Destruction, reuse, address recycling.** Partially handled:

- Registries hold an owned `QueryInterface(ID3D11Resource)` reference per entry
  (taa.rs:731-734 comment documents a real access violation from copying a freed resource;
  reshade_depth.rs:438-441), so a *registered* texture cannot be freed under the registry.
- Eviction releases those references: `DEPTH_ALL` drains the whole list at cap 32
  (taa.rs:1729-1741), tracker evicts half at cap 64 (reshade_depth.rs:449-458). After
  eviction the address may be recycled by a new texture; stale verdict/attempt entries
  keyed by that pointer survive until `cap_clear` or the 120-frame spacing expires —
  a recycled address can inherit a previous texture's verdict.
- `cap_clear` (lib.rs:354-358) wipes verdict/attempt maps wholesale at 8192 entries:
  verdicts for still-live resources are lost and re-probed (the comment at lib.rs:348-350
  claims "never correctness", which is true for verdict *correctness* but not for the
  probe-storm cost it was added to control).
- The tracker has no Release hook in normal mode (reshade_depth.rs:450-452 comment);
  destruction is unobservable, so eviction is age-based only.

**Multiple resources sharing dimensions.** Yes, measured: one in-world run created **nine**
1280x720 single-sample D24S8 textures (taa.rs:726-730 comment; s72 evidence lists five
1280x720 candidates plus more). Dimensions are not identity and the system knows this.

**Multiple contexts observing the same resource.** Yes: 16 contexts hooked, one issues all
OM events in-world (CURRENT-ISSUES s68/s69). `LAST_DSV` is a single global shared across
contexts (lib.rs:338), so an unbind snapshot uses whichever DSV the last *any* context
bound — cross-context binds are indistinguishable. The tracker keeps per-context state
(reshade_depth.rs:296-301, 516) and merges on `ExecuteCommandList` (reshade_depth.rs:671).

**Registry vs inference.** Real registries exist (`DEPTH_ALL`, tracker `resources`), but
observation paths only partially consult them: `snapshot_dsv`/`bind_snapshot` resolve the
texture through `DSV_TEX` (cap 64, thunks.rs:1377-1385) with **no** candidate check — any
DSV whose texture is in the map goes through `snapshot_tex`, which then calls
`depth_verdict`/readback on it (taa.rs:1414-1454). Only `psr_snapshot` and the marker
branches check `is_depth_candidate` (taa.rs:1400, 1437, 1475). So the unbind/bind paths
effectively *infer* candidates from bind events, with the registry as a side effect.

**Discovery lifecycle** is the diagram in §1, top section: create → rewrite/record →
DSV pairing → bind observation → verdict/capture; selection at Present.

### 3.2 Capture mechanism

**What `capture_depth()` does** (taa.rs:871-943):

1. Loads `DEVICE`; bails if null (872-880).
2. `ensure_capture(dev, w, h)` (807-866): creates, once per `(w,h)`, a proxy-owned
   `USAGE_DEFAULT` texture, format `FMT_R24G8_TYPELESS` (44), bind `BIND_SHADER_RESOURCE`,
   plus an SRV in `FMT_R24_UNORM_X8_TYPELESS` (46). Stored in the persistent `CAPTURES`
   map (775-776); the map owns the references for the process lifetime.
3. `CopyResource(slot_tex ← src_tex)` on the passed context (897-900) — GPU-to-GPU,
   async, no map/readback, no events.
4. Updates the borrowed aliases `CAPTURE_TEX/SRV/W/H` and `CAPTURE_SRC`, rate-limited
   provenance log, sets `CAPTURED=1` (942).

**Where captured images are stored / persistence.** Per-size slots in `CAPTURES`,
proxy-owned, persistent for the process. `CAPTURE_TEX/SRV` are aliases of the most recent
slot (769-770 comment explains why: a single capture texture was thrashed on every size
change).

**Which context the copies are issued on.** Whatever context the hook fired on — the OM
hook's `this` (thunks.rs:555/640), the clear hook's `this` (thunks.rs:1140), or the
chained observer's (thunks.rs:613). In practice all OM events come from one context
(CURRENT-ISSUES s68: one context issues ~336k OM events; all others silent), and the
resolve runs on the Present context. Whether the OM context and the resolve context are
the *same object* is never verified in code; the ordering argument ("a copy issued here is
ordered ahead of the clear", taa.rs:796-798, thunks.rs:1128-1130) holds only if they are.

**Synchronization.** None. No events, no fences, no `Flush`. The only ordering guarantee
is same-context command order (copy queued before the game's subsequent clear). Cross-context
ordering between a capture copy and the resolve's sample of `CAPTURE_SRV` is **assumed**,
not established.

**How captures become available to the resolve.** `CAPTURE_SRV` (alias) or the
`CAPTURES[(bw,bh)]` slot SRV (`capture_full`, taa.rs:3707-3712) is bound at PS slot t2 in
`bind_resolve_srvs` (taa.rs:3657-3785). Normal mode gates on `fresh_capture_srv()`
(taa.rs:3618-3635): the slot's `(w,h)` must carry a `CAP_WRITTEN_FRAME` stamp younger than
`CAP_FRESH_FRAMES=240` resolves.

**Freshness tracking.** Two mechanisms: (a) the `CAP_WRITTEN_FRAME` stamp map, written
only on verdict-`true` captures in normal mode (taa.rs:1604-1612) but **unconditionally**
in the marker branch (taa.rs:1440-1446) and in `omic_probe` (1376-1382); (b) `CAPTURED`,
which is set and cleared per frame but never read (verified: only taa.rs:784, 942, 4138).

**Can candidates overwrite one another?** Within a size: yes, last capture wins (the slot
is per-`(w,h)`, not per-source; `CAPTURE_SRC` records who wrote last). Across sizes: no —
separate slots. But the *aliases* (`CAPTURE_TEX/SRV/W/H`) follow the most recent capture of
any size, so a half-res capture can shadow a full-res one in anything that reads the aliases
rather than the map (e.g. `fresh_capture_srv` checks the alias's `(w,h)` stamp).

**Source↔destination relationship.** One direction only: game attachment → proxy slot.
The slot never feeds back. The tracker has its own parallel copy path: `backups` per
selected resource, copied before every depth-affecting clear with workload
(reshade_depth.rs:615-663) and a present-time fallback copy (reshade_depth.rs:910-915).
So the process keeps **two independent copies** of scene depth (capture slots + tracker
backups) with different fill rules and different consumers.

### 3.3 Validation and readback (`readback_stats`)

**Implementation trace** (taa.rs:2566-2854):

1. `ensure_staging(dev, w, h, fmt)` (2444-2498): one global `STAGING_TEX` (691-694),
   `USAGE_STAGING` + `CPU_ACCESS_READ` (with a fallback retry at cpu=0, 2470-2482).
   Recreated whenever size/format changes — release + create, no ring, no reuse across
   sizes. Measured churn: 377 recreations in 6.5 minutes, cycling up to 2560x1440
   (14.7 MB each) (CURRENT-ISSUES, 2026-12-12 crash entry).
2. `CopyResource(staging ← tex)` on `ctx` (2583-2584) — same context the caller holds.
3. `Map(MAP_READ)`, falling back to `MAP_READ_WRITE` (2612-2640). **This is the stall**:
   `Map` on a staging resource waits for all prior GPU work on that context to complete.
   Measured cost: a 2560x1440 re-probe stalls the render thread ~200-260 ms plus an
   ~85 ms follow-up (PERF_REGRESSION_VERDICT.md).
4. `region_readable` VAD guard before touching the mapping (2668-2682; added after the
   dump-17792 AV scanning an uncommitted region).
5. Full CPU scan of every pixel (`stride = w*4`, per-row chunks, 2715-2780): per-lane
   sums/maxes, non-zero count, bounding box, quadrant counts; every **5th** pixel is
   histogrammed into `hist` (word-keyed) and an 8-region `reg_hist`, both capped at
   `PROBE_HIST_CAP=16384` entries (2556, 2727, 2742) — the cap turns `distinct` into a
   lower bound and is verdict-safe by construction (2546-2555 comment).
6. `Unmap` (2781), then logging and `ProbeVerdict { sampled, dominant, distinct, nz, total }`.

**Sampling**: the *walk* covers the complete image; the *histogram* samples every 5th
pixel. `writes_depth()` (2533-2539) is true when `sampled > 0 && distinct >= 32`
(`DEPTH_MIN_DISTINCT`, 2544) and the off-mode share `(sampled - dominant)/sampled >= 0.02`.
Calibrated once in-world: real 1280x720 scene depth read 70,648 distinct / 46% off-mode;
cleared attachments read 1-2 distinct (2528-2530 comment).

**Who can block the render thread**: `Map` (GPU wait), the pixel scan (CPU, up to ~3.7 MB
of bytes at 1440p), `ensure_staging` recreation, and the per-probe logging. Callers:
`depth_verdict` (normal mode, every 120 frames per stale attachment — the measured stutter
source), `snapshot_tex` mdprobe branch (marker, budget 4000), `omic_probe` (marker,
budget 4000), `present_depth_probe` (marker, budget 120), `on_present` capstats/livedepth
(marker, every 120 frames — **not** guarded by `MDPROBE_BUSY`), `readback_reason_hist`
(SHOWDEPTH=5).

**Concurrency control.** `MDPROBE_BUSY` (taa.rs:995-998) serialises the OM-thread probes
against each other because they share one staging texture; a busy caller falls back to the
cached verdict. The Present-thread probes (capstats/livedepth, taa.rs:4149/4167) do **not**
consult it — if an OM probe were in flight on another thread, both would drive the same
`STAGING_TEX` through copy/map/unmap concurrently. Whether OM hooks ever run off the
Present thread is asserted by the comment but never verified in code.

**Async validation opportunities** (evaluation, not a design): D3D11 offers
`ID3D11Query` (EVENT) + a ring of staging textures + `GetData` after signal. The
constraints the current code shows why this is not automatically correct:

- *Context ownership*: the copy must be issued on a context whose subsequent execution
  the query belongs to; `GetData` blocks only until that point, and the query must be
  issued on the same context (D3D11 rule; not currently exercised anywhere in this code).
- *Command ordering*: the capture copy is queued at unbind time; a validation query queued
  at the same moment validates the state *at queue time* only if nothing between the queue
  point and the query mutates the source. The measured behavior (sync probes read cleared
  because the stall changes what the engine has submitted — CURRENT-ISSUES s73) shows
  observation timing itself is part of the experiment.
- *Resource lifetime*: the source attachment may be freed between queue and result; the
  registries' owned references cover registered resources but not evicted ones.
- *Result association*: verdicts are keyed by pointer today; an async result must carry
  the identity + frame of the probe it came from, or a late result will be attributed to
  the wrong frame's state (the `DEPTH_VERDICT` freshness window exists precisely because
  verdicts go stale).

### 3.4 Candidate selection

**The complete decision process**, from observation to resolve binding:

1. **Observation** → `snapshot_tex(ctx, tex, src)` with `src ∈ {om, omi, psr}`
   (taa.rs:1263-1404). Marker branch may early-return with an unconditional capture.
2. **Verdict** → `depth_verdict` (taa.rs:1121-1204): fresh cache hit returns it; else the
   attempt limiter allows one synchronous readback per texture per 120 resolves; result
   cached as `(good, frame)`. Marker mode may override `good` with a fresh mdprobe verdict
   (taa.rs:1506-1523).
3. **Take rule** (taa.rs:1532-1557):
   - `Some(false)` → never capture (proven cleared).
   - `None` (undecided) → capture only while `CAPTURE_GOOD_RANK == 0` (nothing proven yet).
   - `Some(true)` → marker: any screen-shaped attachment takes (no rank gate — comment:
     the rank gate "froze the display on whichever screen attachment was proven first");
     normal: `screen_shaped || rank > best`.
4. **Capture + rank update** (taa.rs:1597-1600): `capture_depth`, then
   `CAPTURE_GOOD_RANK = max(rank)` when `good == Some(true) && rank > best`.
5. **Stamp** (taa.rs:1604-1612): `CAP_WRITTEN_FRAME[(w,h)] = frame` on any `Some(true)`.
6. **Tracker selection** (independent): `reshade_depth::run` at Present picks by binds/
   workload heuristic with aspect filter (reshade_depth.rs:792-833), creates an SRV on the
   backup-or-live resource, and calls `publish_depth_source` → `DEPTH_TEX/DEPTH_SRV`,
   `DEPTH_MODE=2` (reshade_depth.rs:952, taa.rs:1793-1801).
7. **Resolve binding** (taa.rs:4205-4222, 3657-3785):
   - `tracker_depth = DEPTH_MODE == 2` gates everything.
   - Normal mode: `normal_depth = fresh_capture_srv()` — the alias slot's `(w,h)` stamp
     must be < 240 frames old; `use_depth = tracker_depth && normal_depth != null`.
   - Marker mode: prefer `DEPTH_SRV`, overridden by `CAPTURE_SRV` at any size, further
     overridden by the `CAPTURES[(bw,bh)]` slot when its stamp is fresh (`capture_full`).

**Duplicated responsibilities.** Two selection systems (verdict/rank in `taa.rs`, binds/
workload in `reshade_depth.rs`) choose depth by different criteria, and both write into
the same `DEPTH_TEX/DEPTH_SRV` slot (`note_depth_texture` vs `publish_depth_source`).
`DEPTH_MODE` is a tracker-only concept but gates the capture-path binding in normal mode
(taa.rs:4216) — the capture can be perfectly fresh while the resolve runs depth-less
because the tracker hasn't published, and vice versa.

**Conflicting state.**

- `CAPTURE_GOOD_RANK` is monotonic per run but never reset on resize/recreation; after a
  resolution change the old rank can block a same-size-class takeover via the `None` rule.
- `CAP_WRITTEN_FRAME` is keyed by `(w,h)`, not by source pointer: a *different* attachment
  of the same size inherits the freshness stamp of the previous one.
- The marker branch stamps freshness **without a verdict** (taa.rs:1440-1446), so during
  menu/load a cleared full-res capture is stamped fresh — the accepted s74 corner case
  (CURRENT-ISSUES: "the unconditional stamp keeps `full_fresh=true`, so SHOWDEPTH binds
  the cleared 720p field there").
- `DEPTH_VERDICT`/`PROBE_ATTEMPT`/`MDPROBE_LAST`/`OMIC_LAST` are keyed by raw pointer with
  no generation: recycled addresses inherit stale entries.
- `CAPTURED` is dead (write-only).

**Assumptions not guaranteed by D3D11.**

- Pointer stability for the lifetime of a resource — true only while an owned reference is
  held; eviction and `cap_clear` break it (taa.rs:967-968 comment assumes otherwise).
- Same-context ordering between capture copies and the resolve's sample.
- That the verdict measured at observation time describes the content at resolve time —
  the 120-frame spacing is a heuristic bound, and the s75/s76 evidence shows a capture can
  be byte-correct at capture time and still be overwritten or mis-sampled before the draw.

### 3.5 Marker-specific behavior

`marker_depth_mode()` (taa.rs:3008-3011): `SHOWDEPTH ∈ (0.5, 2.5) || > 3.5` — modes 1
(grayscale), 2 (validity mask), 4 (linearised), 5 (reason map). Mode 3 (pulse) excluded.

Where marker mode diverges from normal operation:

| Branch | Normal | Marker | Citation |
|---|---|---|---|
| `snapshot_tex` back-buffer-sized unbind | verdict → rank-gated capture | **unconditional capture, no verdict, no probe, no sync; early return** | taa.rs:1434-1450 |
| Fresh content probe (mdprobe) | none | budgeted fresh readback overriding the cached verdict | taa.rs:1470-1529 |
| Take rule for `Some(true)` | `screen_shaped \|\| rank > best` | `screen_shaped` only (rank gate removed; squares never capture) | taa.rs:1550-1556 |
| `CAP_WRITTEN_FRAME` stamp | verdict-gated | unconditional (marker branch), verdict-gated (mdprobe/omic paths) | taa.rs:1440-1446 vs 1604-1612 |
| `omic_probe` (chained inner observer) | off | on (back-buffer-sized, budget 4000, 2-frame spacing) | taa.rs:1314-1316 |
| `present_depth_probe` (mdpres) | off | on (budget 120, 30-frame spacing) | taa.rs:1041-1044 |
| Resolve t2 binding | `fresh_capture_srv()` only | `DEPTH_SRV` → `CAPTURE_SRV` (any size) → `capture_full` if fresh | taa.rs:3678-3722 |
| Present-time readbacks (capstats/livedepth) | off | on, every 120 frames | taa.rs:4144-4179 |
| History ping-pong | advances | index frozen (marker must not seed history) | taa.rs:4326-4328 |

**Is marker mode a second implementation?** Functionally, yes. The marker branch at
taa.rs:1434-1450 is a capture mechanism with different rules from the production path:
different trigger policy (unconditional vs verdict-gated), different validation (none vs
readback), different stamp semantics (unconditional vs verdict-gated), and a different
consumer binding preference (§3.5 table, last rows). The normal-mode path and the
marker path share `capture_depth` and the `CAPTURES` slots, but they disagree about *what
makes a capture eligible*, which is the part that decides behavior. The s74/s75 evidence
(CURRENT-ISSUES) shows the two semantics producing different on-screen results from the
same machinery — the diagnostic is not merely observing the production mechanism.

### 3.6 Threading and lifetime

**Threading model.** The code asserts a single render thread: "Present is only ever called
from the game's render thread, so the atomics are there for the compiler's sake, not for
real contention" (taa.rs:568-570). But `MDPROBE_BUSY` exists because "OM hooks can fire on
several threads" (taa.rs:995-997). Both claims cannot be fully true at once; which hooks
run off-thread is not established anywhere in the code or the evidence docs. The
`[mdprobe]` log prints `imm={}` comparing the hook's ctx to `crate::CTX` (taa.rs:1513),
which suggests multi-context awareness but not multi-thread proof.

**Mutex usage.** Every registry is a `std::sync::Mutex` with `.lock().unwrap()`:
`DEPTH_VERDICT`, `PROBE_ATTEMPT`, `DEPTH_ALL`, `DEPTH_SEEN`, `CAPTURES`,
`CAP_WRITTEN_FRAME`, `MDPROBE_LAST`, `OMIC_LAST`, `DSV_TEX`, `SRV_TEX`, the tracker's
single `DEVICE` mutex. A panic while any of these is held poisons the mutex and every
subsequent `.unwrap()` panics the render thread — the `omic_probe` doc comment explicitly
lists poisoning as a panic path (taa.rs:1312-1313). The tracker deliberately does its
device calls outside the lock because the hooked `CreateTexture2D`/`CreateSRV` re-enter
and take the same lock (reshade_depth.rs:882-884) — the only place re-entrancy is handled.

**Atomic ordering.** Every atomic in the depth path uses `Ordering::Relaxed`
(verified across taa.rs: no `Acquire`/`Release`/`SeqCst` in the capture/verdict/capture-slot
statics). There is no formal synchronization between a capture copy issued on an OM-hook
thread and the resolve reading `CAPTURE_SRV` on the Present thread; correctness rests
entirely on the single-thread assumption plus same-context GPU ordering.

**Context ownership.** `DEVICE`/`CTX` are stored once from the first hooked context
(hooks.rs:347-353) and can be replaced by `device_and_context` from the swapchain path
(taa.rs:4414-4448). FC3 creates several devices (hooks.rs:342-346 documents a freed-device
vtable crash from overwriting `DEVICE`); the registries are global across devices, and a
resource from device A can be copied through a context of device B with no check — D3D11
does not allow cross-device resource use, so this is an assumption of one device, unguarded.

**Resource lifetime.** Owned references: registries (`DEPTH_ALL`, tracker `resources`,
`DEPTH_TEX`, `CAPTURES`, tracker `backups`, `selected_srv/sample`), `OwnedRef` guards in
`note_clear_dsv` (taa.rs:1640-1648), `SyncPtr` wrapper for statics (taa.rs:1976-1983).
Gaps: evicted registry entries release their references (pointer recycling, §3.1); the
`DSV_TEX`/`SRV_TEX` maps store raw `usize` with no references — `dsv_texture()` hands back
a pointer whose liveness depends on the game still holding the texture (bounded windows
only); `snapshot_tex` dereferences `tex` via `GetDesc` (taa.rs:1418-1420) without any
liveness guarantee beyond "the DSV was bound recently".

**Map access.** Staging `Map`/`Unmap` on the caller's context; the constant-buffer `Map`
in `upload_params` (taa.rs:3295-3305) is on the Present context. The shared staging texture
is the single point where two probe paths can collide (`MDPROBE_BUSY`), with the
Present-thread readbacks unguarded (§3.3).

**Races between capture, validation, resolve.** Under the single-thread model there are
none; the model itself is unverified. Under a multi-thread model: (a) staging-texture
collision (Present probes vs OM probes); (b) `CAPTURES` slot read in `bind_resolve_srvs`
(taa.rs:3707-3712) while `ensure_capture` may be creating/replacing a slot — the map lock
covers the lookup but the returned SRV is used after the lock is dropped; (c) alias
toggling (`CAPTURE_TEX/SRV/W/H` stored non-atomically as a group, taa.rs:901-918) — a
reader can see a new texture with an old `(w,h)`.

**Device/resource recreation.** `note_depth_texture` resets `DEPTH_MODE=0` and the probe
attempts on a new held candidate (taa.rs:1781-1783) — handled. The tracker's registries
survive recreation by design (age-based eviction). `CAPTURES` slots are never invalidated
on resize: old-size slots persist (harmless memory, but the aliases can point at a stale
size until the next capture). Nothing handles device removal (`DXGI_ERROR_DEVICE_REMOVED`
was observed, CURRENT-ISSUES 2026-12-12 run 2) — after removal every registry entry is a
dangling pointer and the next probe dereferences it.

**Assumptions requiring explicit guarantees.**

1. One render thread for Present + all OM/clear hooks (taa.rs:568-570 vs 995-997).
2. One D3D11 device for the process lifetime (registries are device-global).
3. The OM-hook context and the resolve context are the same object (copy ordering).
4. Texture pointers in `DSV_TEX`/`SRV_TEX` are live when dereferenced (no refs held).
5. A verdict at observation time bounds the content at resolve time (spacing heuristics).
6. No device removal occurs mid-run.
---

## 4. Experimentally established facts vs. implementation assumptions

This section separates what the project has *measured* from what the code *believes*.
The distinction matters because the redesign has to preserve the first column and is
free to discard the second.

### 4.1 Experimentally established facts

| # | Fact | Evidence |
|---|------|----------|
| F1 | Multiple depth-stencil candidates exist at different resolutions; a single in-world run created nine 1280x720 single-sample D24S8 textures. | `taaproxy/src/taa.rs:726-730` (comment recording the count); CURRENT-ISSUES registry observations |
| F2 | The 1280x720 attachment **is** the main scene depth — ReShade's Generic Depth addon credits it with 493 draws / 802k verts — yet it reads cleared at *every observable moment* at steady framerate: bind moment 0/1240 (session 66), unbind 2/2466 (session 67), Present 0/120 (session 68). | `evidence/` sessions s66–s68; CURRENT-ISSUES 2026-12-12 |
| F3 | The 640x360 half-res field is written continuously in-world and never cleared (ReShade observed no clears on it) — so it can hold stale content indefinitely. | CURRENT-ISSUES (ReShade cross-check entries) |
| F4 | 512x512 and 256x256 attachments are shadow/atlas class — written, but not scene depth. | CURRENT-ISSUES resolution-classification entries |
| F5 | An **asynchronous GPU-to-GPU CopyResource issued at the OM unbind moment preserves written depth**: from ~frame 1980 onward it yields 77k+ distinct values continuously; integrated build shows `origin=capture_full full_fresh=true` in 39/40 samples. | Evidence sessions s73, s74; CURRENT-ISSUES 2026-12-12 |
| F6 | Synchronous probes read *cleared* content because the Map/Flush stall changes the engine's submission timing — the measurement perturbs the thing measured. | s73; `docs/PERF_REGRESSION_VERDICT.md` |
| F7 | Geometry draws, per-frame clears, and `ExecuteCommandList` never traverse hooked contexts (register-indirect calls; OM slot 53 fires only 2x per whole run; ECL=0; DRAWS_SEEN=2). | s68/s69 census; Ghidra findings (`docs/GHIDRA_FINDINGS.md`) |
| F8 | The periodic stutter is caused by commit `cf979a3`'s `depth_verdict` re-probe every `DEPTH_PROBE_SPACING=120` frames: a synchronous readback up to 2560x1440 stalls the render thread ~200–260 ms, plus ~85 ms follow-up; signature is ~10 spike frames per 600-frame window (~2 s period). | `docs/PERF_REGRESSION_VERDICT.md`; `taaproxy/src/taa.rs:965` |
| F9 | `resolve depth=true` proves only that the resolve path is active. The tracker's pick at steady state (cleared 2560x1440, distinct=2) is not valid scene depth. | CURRENT-ISSUES 2026-12-12 check 5 |
| F10 | A successful capture is **not** proof of correct resolve sampling: the capture slot was byte-identical to the source at capture time, yet the shader sampled ≥1.0 everywhere at resolve time — suspected post-capture overwrite of the slot (sessions s75/s76). | CURRENT-ISSUES s75/s76 entries |
| F11 | `writes_depth()` calibration: a real 1280x720 depth read 70,648 distinct values with 46% off-mode; cleared attachments read 1–2 distinct values. | `taaproxy/src/taa.rs:2526-2531` (comment records the measurement) |
| F12 | OM unbind events are the reliable capture moment; OM hooks fire on *several threads* in this engine. | s73; `taaproxy/src/taa.rs:995-997` (`MDPROBE_BUSY` comment) |
| F13 | Historical crash classes, all fixed: pointer-map OOM (capped at 8192), uncommitted-map access violation (guarded), probe storm ~84/s (rate-limited by `PROBE_ATTEMPT`). | `taaproxy/src/lib.rs:340-358`; `taaproxy/src/taa.rs` `PROBE_ATTEMPT` limiter; CURRENT-ISSUES history |

### 4.2 Implementation assumptions (unverified or contradicted)

| # | Assumption | Where made | Why it is shaky |
|---|-----------|------------|-----------------|
| A1 | Texture pointers are stable for the lifetime of the resource ("keyed by texture pointer, which is stable for the lifetime of the resource"). | `taaproxy/src/taa.rs:967-968` | Broken in practice by registry eviction (`DEPTH_ALL` drains at cap 32, `taaproxy/src/taa.rs:1729-1741`; tracker half-evicts at 64) and by `cap_clear` wipes — a recycled address inherits a stale verdict. No generation counter exists anywhere. |
| A2 | Same-context ordering: a copy queued at observation precedes the next clear. | Capture path (`capture_depth`, `taaproxy/src/taa.rs:900`) | Holds only if the OM-hook context and the resolve context are the same object; never verified. F7 shows the engine bypasses hooked contexts for most work. |
| A3 | One render thread for Present and all OM/clear hooks ("Present is only ever called from the game's render thread... no real contention"). | `taaproxy/src/taa.rs:568-570` | Contradicted by `taaproxy/src/taa.rs:995-997`: `MDPROBE_BUSY` exists *because* OM hooks fire on several threads. Two comments in the same file assert opposite threading models. |
| A4 | One D3D11 device for the process lifetime; registries are device-global. | `DEPTH_ALL`, `DEPTH_VERDICT`, capture slots | FC3 creates several devices (`taaproxy/src/hooks.rs:342-346`); cross-device resource use is unguarded — a pointer from device B dereferenced against device A's context is undefined. |
| A5 | A verdict at observation time bounds the content at resolve time (spacing heuristics). | `DEPTH_PROBE_SPACING` / `CAP_WRITTEN_FRAME` freshness | F2 shows content alternates by rendering phase; F10 shows the slot itself can change after capture. Freshness of the *verdict* says nothing about the captured image at resolve time. |
| A6 | `DSV_TEX` / `SRV_TEX` hold live pointers (no COM references). | `taaproxy/src/thunks.rs:1343` (cap 64), `thunks.rs:1355` (cap 512) | Raw `usize` keys with liveness assumed; after resource release the maps keep dangling addresses until evicted. |
| A7 | The ReShade tracker's OM-bind count is a valid workload proxy for this game. | `taaproxy/src/reshade_depth.rs:44-49, 186-193` | F7: FC3 geometry never traverses hooked contexts, so ReShade's draw counters stay at zero; only the OM-state-change signal survives. The `better_than` heuristic runs on a degraded input — yet its pick is the cleared 2560x1440 buffer (F9). |
| A8 | `writes_depth()` thresholds (≥32 distinct, ≥2% off-mode) generalize. | `taaproxy/src/taa.rs:2533-2544`, `DEPTH_MIN_DISTINCT` at 2543 | Calibrated once on one 1280x720 sample (F11). A 98%-sky depth buffer passes distinct but barely clears the off-mode floor — the comment admits this (`taa.rs:2526-2528`). |
| A9 | Single immediate context for all copies and readbacks. | `capture_depth`, `readback_stats` | Deferred contexts, if the engine has any, would break command ordering relative to OM hooks (see A2). Not observed, but not excluded either. |
| A10 | `CAPTURED` gates resolve on a fresh capture. | `taaproxy/src/taa.rs:784` (comment says the resolve would "quietly consume the previous frame's depth") | **The static is write-only**: set at `taa.rs:942`, cleared at `taa.rs:4138`, never read. The guard the comment describes does not exist. |
| A11 | `DEPTH_MODE == 1` (marker-specific resolve mode) is reachable. | `taaproxy/src/taa.rs:4216` (`tracker_depth` branch) | `DEPTH_MODE` is never set to 1 anywhere in source; dead branch state. |

---

## 5. Architectural problems and performance implications

Ranked by measured impact first, then structural risk.

1. **Synchronous readback validation on the render thread.** `readback_stats()` does
   CopyResource → Map(STAGING) → Flush → full-image CPU scan → Unmap inline with the
   hook that triggered it. Measured: ~200–260 ms stalls with ~85 ms follow-up, ten times
   per ~2 s (F8). This is the stutter the redesign exists to remove. Every blocking
   operation — CopyResource to a staging texture, `Map` with `D3D11_MAP_READ`, `Flush` —
   waits on the GPU inside a hook that the engine's own threads call.

2. **One shared staging texture, recreated per size/format change.** `STAGING_TEX`
   measured 377 recreations in 6.5 minutes, up to 14.7 MB per instance at 1440p. Beyond
   allocation churn, 32-bit address-space pressure from repeated large allocations is a
   known crash vector class in this build (F13 history). It also serialises all probes:
   `MDPROBE_BUSY` (`taa.rs:993-997`) exists only because probes share this one buffer.

3. **Per-call hot-path cost in OM and PSR hooks.** `bind_snapshot` runs on *every*
   `OMSetRenderTargets` (thousands per second): DSV_TEX mutex lock + a `GetDesc` COM call
   + two verdict-mutex locks per call (`docs/PERFORMANCE_ANALYSIS.md` finding 2).
   `psr_snapshot` runs per SRV bind with a mutex plus a linear scan of `DEPTH_ALL`
   (finding 3) — it fired 0 times in-world, yet the cost is paid on every bind.

4. **Two parallel capture systems with different fill rules.** The taa `CAPTURES` slots
   (`capture_depth`/`ensure_capture`) and the ReShade port's `backups`
   (`taaproxy/src/reshade_depth.rs`) both capture depth, on different triggers, with
   different freshness semantics. The ReShade port additionally issues a full-screen
   backup copy on *every clear* of a tracked buffer (upstream behavior kept intact) —
   an extra GPU copy per frame that the proxy's consumers never read
   (`docs/PERFORMANCE_ANALYSIS.md` finding 4).

5. **Conflicting, overlapping selection state.** `DEPTH_TEX`/`DEPTH_SRV` are written by
   both `note_depth_texture` and `publish_depth_source`; `DEPTH_MODE` gates the
   capture-path binding (`taa.rs:4216`); `CAPTURE_GOOD_RANK` is never reset on resize;
   `CAP_WRITTEN_FRAME` is keyed by (width, height) rather than by source resource — a
   same-size attachment inherits another resource's freshness stamp (`taa.rs:1440-1446`).
   Six independent stamps (`DEPTH_VERDICT`, `PROBE_ATTEMPT`, `CAPTURE_GOOD_RANK`,
   `CAP_WRITTEN_FRAME`, `MDPROBE_LAST`, `MDPROBE_USED/BUSY`) encode overlapping notions
   of "this candidate is good" with no single owner.

6. **Marker mode is a second implementation of the capture mechanism.** With
   `marker_depth_mode()`, capture becomes unconditional, validation is bypassed,
   freshness is stamped *without a verdict* (`taa.rs:1440-1446`), and bind preference
   changes (DEPTH_SRV → CAPTURE_SRV → capture_full). The diagnostic therefore changes
   the mechanism it observes: F5's corner case (cleared full-res bound during
   menu/load, accepted with `full_fresh=true`) is an artifact of this divergence, not
   a property of production behavior. The stated goal — diagnostics observe the
   production mechanism — is currently impossible.

7. **Pointer identity with no generations.** Verdicts, ranks, and freshness live in
   maps keyed by raw pointer (`taa.rs:967-968`, `1729-1741`, `1440-1446`). Eviction and
   `cap_clear` remove entries; the allocator recycles addresses; a new resource at a
   recycled address silently inherits (or misses) an old verdict. The comment asserting
   pointer stability (A1) is exactly what eviction invalidates.

8. **Threading model is internally contradictory and unsynchronized in detail.**
   A3 shows the file asserts both "one render thread" and "hooks fire on several
   threads". All atomics are `Relaxed` with no ordering guarantees between the
   `CAPTURE_TEX`/`CAPTURE_SRV`/`CAPTURE_W`/`CAPTURE_H`/`CAPTURE_SRC` alias group, which
   is updated non-atomically (`taa.rs:901-918`) — a reader can pair a new texture with
   an old SRV or size. Present-thread readbacks (`taa.rs:4149`, `4167`) touch the shared
   staging texture while respecting neither `MDPROBE_BUSY` nor any other lock.

9. **No device-removal or recreation handling.** After `DXGI_ERROR_DEVICE_REMOVED`
   (observed, dump 10380) every registry entry is a dangling pointer and the next probe
   dereferences it. Device creation (A4) and removal are both unhandled lifecycle events.

10. **Uncapped tracker map.** `dsv_to_resource` in `taaproxy/src/reshade_depth.rs:352`
    has no capacity bound (the port deliberately kept upstream semantics), so it grows
    without limit on long runs with churning resources.

11. **Full-image CPU scan while mapped.** Each probe scans the entire mapped surface
    (~3.7 MB at 1440p per probe) to build a histogram, while the mapping keeps the
    staging buffer locked. The distinct/off-mode statistic could be computed from a
    sparse sample — the calibration in F11 shows 70k+ distinct values in the full image,
    far above any sampling threshold.

12. **Dead state that misleads.** `CAPTURED` (A10) and `DEPTH_MODE==1` (A11) are
    referenced in comments that describe behavior the code does not implement. Anyone
    reasoning from the comments — including future maintainers and this review's own
    predecessors — draws wrong conclusions.

---

## 6. Proposed clean architecture

### 6.1 Responsibility separation

The current system collapses four roles into overlapping code paths. The redesign
separates them:

```
┌─────────────┐   ┌─────────────┐   ┌──────────────┐   ┌─────────────┐
│ DISCOVERY   │→→ │ ACQUISITION │→→ │ VALIDATION   │→→ │ PRESENTATION│
│ (registry)  │   │ (async copy)│   │ (async stat) │   │ (selector + │
│             │   │             │   │              │   │  resolve)   │
└─────────────┘   └─────────────┘   └──────────────┘   └─────────────┘
  owns: candidate   owns: slots,      owns: queries,     owns: one
  records,          copy issue        staging ring,      deterministic
  generations        timing            result ingest      choice
```

- **Discovery** — one registry of depth-stencil candidates, populated from the
  `CreateTexture2D` thunk and DSV-bind observations. Each record: `{generation,
  ptr, format, w, h, device_id, first_seen_frame, last_worked_frame}`. The registry
  holds an *owned* COM reference (killing the A6 dangling-pointer class) and hands out
  `(generation, ptr)` pairs; every other subsystem keys on generation, never on a bare
  pointer. Eviction increments a global generation epoch so a recycled address can
  never match a stale record (fixes A1/§5.7).
- **Acquisition** — exactly one mechanism: an asynchronous GPU-to-GPU
  `CopyResource` into a per-candidate slot, issued at the OM-unbind moment. That is the
  only capture moment with experimental proof (F5), it is non-blocking, and it is
  already implemented (`capture_depth` today). Both normal mode and marker mode use it;
  the marker mode's unconditional-capture divergence disappears (§5.6). Slots are
  allocated once per candidate at a fixed size and never resized (kills §5.2 churn).
- **Validation** — fully decoupled from acquisition and from the render thread. At
  capture-issue time, enqueue an `ID3D11Query` EVENT plus a copy into a *ring* of
  staging buffers (one slot per in-flight validation, no shared `STAGING_TEX`, no
  `MDPROBE_BUSY`). Results are consumed on a background thread or lazily at the next
  Present, attributed by `(generation, capture_frame)`. A verdict therefore describes a
  *specific captured image*, not "the resource as of some past observation" (fixes A5
  and §5.8's stale-alias problem: the alias group is replaced by one record struct
  written atomically or under a single short lock).
- **Presentation** — one deterministic selector: among candidates with a
  validated-written capture fresher than N frames and a screen-shape match, pick by a
  fixed ordering (resolution ≥ screen, then freshness). No rank accumulator, no
  per-mode preference lists, no (w,h)-keyed freshness inheritance (§5.5). The ReShade
  tracker becomes an *input* to discovery (its per-resource OM stats are a legitimate
  workload signal) rather than a parallel selector whose degraded-heuristic pick
  currently wins (F9, A7).

### 6.2 Evaluation of the suggested direction

The user-proposed direction (per-resource tracking, stable identity/generations,
capture decoupled from sync validation, async validation, per-candidate freshness,
deterministic selection, separated phases, no render-thread waits) maps cleanly onto
6.1 and removes every problem in §5 except two that deserve honest caveats:

- **The observability gap is not architectural.** F2 stands: the full-res 1280x720
  scene depth is never observed written at any hooked moment at steady framerate
  (the engine draws through register-indirect calls the proxy cannot see, F7). No
  amount of restructuring makes a synchronous or hooked observation see it. The
  experimentally proven live sources remain (a) the async-unbind capture (F5) and
  (b) the 640x360 half-res field (F3, with its staleness risk). The new architecture
  must be judged on preserving those, not on closing the gap.
- **Async validation needs its own correctness discipline.** The task explicitly warns
  against assuming it is automatically correct. The design above addresses the four
  hazards the question raises: *context ownership* (queries enqueued on the same
  context that issues the copy — the OM-hook context, recorded per candidate);
  *command ordering* (the validation copy is issued immediately after the capture copy
  in the same batch, so it samples the captured image, not a later clear — this is
  strictly stronger than today's "verdict at observation time"); *resource lifetime*
  (the staging ring slot is owned by the in-flight validation and only reclaimed after
  its EVENT signals); *result association* (results carry `(generation, frame)` and a
  result older than its capture frame is discarded, not applied).

What the direction did not mention and the code forces: **device identity**. A4
(multi-device) means every record and every query must carry a device context; a
cross-device copy is invalid regardless of ordering.

### 6.3 Marker mode under the new architecture

Marker mode becomes a pure observation overlay: it reads the same registry records,
the same capture slots, the same validation results, and logs them
(`[mdbind]`, `[capstats]`, `[mdsnap]` unchanged in vocabulary). It never issues its own
copies, never stamps freshness without a verdict, and never reorders bind preference.
The s74 corner case (cleared buffer accepted because the marker path stamped freshness
unconditionally) becomes structurally impossible because there is only one stamp path.

---

## 7. Migration strategy

The constraint is that the current behavior works well enough to serve as the reference,
and every diagnostic must survive the transition.

1. **Freeze the reference.** Record the current implementation's observable outputs on a
   standard scene: `[dgate]`/`[mdsnap]`/`[capstats]` log lines, HUD frame-time profile,
   SHOWDEPTH marker view. These become the A/B acceptance baseline. (All already exist
   as instruments; none is removed.)

2. **Gate the new path behind a config switch.** Follow the established pattern — the
   shared-section config flags used for `B_DIAG`-class features. The switch selects
   registry/selector implementation, not behavior: both paths publish through
   `publish_depth_source`, so downstream consumers are untouched.

3. **Stage the swap in the order of §5's risk ranking**, each stage independently
   revertible with a git checkpoint:
   - *Stage 1 — remove the stutter without touching selection*: make `depth_verdict`
     probes asynchronous (event query + staging ring) or drop the periodic re-probe
     entirely and rely on capture-time validation. This alone eliminates F8's spikes.
   - *Stage 2 — unify captures*: retire the second capture implementation (marker
     divergence, then the taa/ReShade duplication) onto the single async-unbind path.
   - *Stage 3 — unify selection*: introduce the generation-keyed registry and the one
     deterministic selector; retire `CAPTURE_GOOD_RANK`, `CAP_WRITTEN_FRAME`, and the
     dead `CAPTURED`/`DEPTH_MODE==1` state (A10, A11 — delete with the comments that
     describe them, since they document behavior that does not exist).

4. **A/B protocol per stage.** Run both builds against the same scene with the same
   automation (`tools/fc3_ctl.py`), compare: periodic-stutter signature absent (no
   ~200 ms spikes), live 640x360 capture still present in-world, marker view still
   shows live depth, no new crash classes (watch the F13 classes specifically), and
   `git status` clean of unintended edits. Bisect with `FC3_TAA_NOHOOKS=1` if a
   regression appears.

5. **Acceptance.** The migration is done when the switch-selected new path reproduces
   the frozen reference outputs from stage 1 onward, with the periodic-stutter
   signature gone and no diagnostic removed. If a stage cannot meet acceptance, revert
   to the checkpoint and report the divergence rather than forcing it — the stop rule
   in the goal applies to the migration itself.

**What remains genuinely unresolved after static analysis** (recorded per the stop
rule): whether the engine ever uses deferred contexts (A9 — no evidence either way in
source or logs); what overwrites the capture slot after capture in s75/s76 (F10 — the
mechanism is unidentified; static analysis cannot answer it and it would need the
game running with capture-slot instrumentation); and whether the multi-device concern
(A4) ever materializes as a cross-device depth bind in practice.