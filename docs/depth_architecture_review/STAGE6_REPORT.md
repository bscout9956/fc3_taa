# Stage 6 report — asynchronous validation (REDESIGN_SPEC Rev. 4.3, §7)

Date: 2026-12-14. Checkpoint base: `5ba4142` (stage 5). Build: `tools/build.ps1 -DeployGame`
(clean, i686 release) — BUILD OK; final deployed `d3d11.dll` md5
`B5D69D72EA2AE831DFE3AB632926AA28`, differs from the stage-5 binary
(`A5410C18…`); single DLL in the game bin, no stale `dxgi.dll`. Build chain this stage:
`DEA85BDB…` (first stage-6 build) → `A583A5C8…` (EVENT `End` fix) → `CDA7D14D…`
(ring-lease contract I — **the binary the live runs used**) → `B5D69D72…` (final; the only
delta is one stale log string on the validation-disabled path, which run A never prints —
the evidence remains representative of the final binary). Code touched:
`taaproxy/src/{cfg,depthsys,taa}.rs` and `tools/launch_game.ps1` (launcher switch for the
config flag — tooling only, no proxy behavior; stage-5 precedent).

## 1. Change inventory

### Added (`depthsys.rs` — ValidationManager section)

| Item | Spec basis |
|---|---|
| Staging ring `RING: HashMap<(w,h), RingClass>`, `RING_SLOTS_PER_CLASS = 2`, `RingSlot {tex_a, tex_b, query, state, is_i, cand, frame, src, slot_tex}` | §1.8 "Ring replacement" (R ≥ 2 slots per active size class); §1.6/§4.2 ownership state machine — a slot is leasable only in `Free`, never reused while its EVENT has not signaled or its result awaits ingestion |
| `lease_ring_slot` with round-robin `pick_free`, budget gate, and a created-class guard | §1.6 exhaustion: skip, never evict, never partially satisfy (see deviation (b) for the created-class bug this guard fixes) |
| `enqueue_validation(dev, ctx, slot_tex, src, record)` — called from `capture()` immediately after the capture copy, same batch/thread/context: `CopyResource(slot→stagingA)` + `CopyResource(source→stagingB)` + one `CreateQuery(EVENT)` + `End(query)`, enqueue-only | §1.8 event 2; §1.3.1 contract C same-source-snapshot guarantee (G2 consecutive command-stream positions); §1.1 principle 6 (no Map/Flush/GetData on a hooked thread) |
| EVENT queries are signaled with `ID3D11DeviceContext::End` (vtable slot 28, `CTX_END`) | D3D11 semantics: an EVENT query requires only `End` (no `Begin`); `GetData` stays `S_FALSE` until the command stream reaches it. ReShade's `wait_idle` uses the same End-then-poll pattern (`d3d11_impl_command_queue.cpp`). **Live-run finding:** without `End`, every `GetData` returned `DXGI_ERROR_INVALID_CALL` (0x887A0001) and no result was ever ingestible — fixed in build `A583A5C8…` |
| `ingest_validation(ctx)` — Present-thread-only polling of pending slots' EVENTs with `GetData(DONOTFLUSH)`, ingest of signaled results, stale-drop on `(generation, capture frame)` mismatch (§6.2), `[vsrc]`/`[vcap]`/`[mdpres]` vocabulary | §1.8 event 4; §5.1 Present is the single ingestion point; §6.2 |
| Contract S: `sample_stats` (FNV-1a hash + saturating histogram), F11 calibration preserved (`DEPTH_MIN_DISTINCT = 32`, `OFF_MODE_FLOOR = 0.02`, `PROBE_HIST_CAP = 16384`), `writes_depth()` verdict | §1.3.1 contract S; §2.1 KEEP row (F11 calibration) |
| Contract C: `sampled_mismatches` (A vs B at identical sample positions), `SAMPLE_STEP = 8` → 1/64 coverage logged on every line | §1.3.1 contract C; wording rule: sampled evidence never described as exhaustive |
| Contract I: fingerprint check per frame — `contract_i_enqueue` at the END of `on_present` (after the resolve's draws), stagingC is a **ring lease** (`is_i` job flag on the slot), `ingest_i` compares the sampled fingerprint (distinct/dominant/hash) against `CI_BASELINE`, re-baseline on publication change, `[vslot] baseline/reset/match/MISMATCH` | §1.3.1 contract I; §1.6 "staging ring for contracts S/C/I"; F6 lesson (diagnostic never inserts mid-frame commands) |
| Contract R: `contract_r` module — `unmet_conditions()` enumerates the §1.3.1 enablement conditions (issuance gate always first), `note_gate()` logs the disabled reason once per run (`[vsample]`), never runs a pass, never emits an equivalence claim | §1.3.1 (R disabled until every requirement verified); §1.7 issuance gate (stage-1 V10 inconclusive → gate in force); §7 stage-6 row "no-full-equivalence-unless-gated" |
| Selector integration: `SelectionEntry.tier` (0 = Valid, 1 = Trusted), `better_than` compares tier first; `select_and_publish` reads `outcome_for(size)` — Valid tier only when the outcome frame equals the record frame (a verdict never migrates, §1.3), Invalid excluded with a `[dgate]` log, else Trusted; publication carries `validation` + `source_confidence` (`StaleRisk` for half-res, `Observed` tier 0, `ProvenanceTrusted`) | §1.5 ordering + last-good retention; §1.3 |
| `ValidationState::Invalid` (renamed from `Cleared`); `K3` counters `VSRC_N`/`VCAP_N`/`VSLOT_N`/`VSLOT_MISMATCH_N`/`VSAMPLE_N` as independent fields in the `[mdpres]` census | §1.3 vocabulary; §5.2 K3 (never merged) |
| `cfg.rs`: `B_VALIDATE` (bit 13, `FC3_TAA_VALIDATE`) + `B_VSAMPLE` (bit 14, `FC3_TAA_VSAMPLE`); defaults log line; flag-bits-overlap test | §7 switch mechanics |
| `taa.rs`: `DEV_CREATE_QUERY = 24`, `CTX_GET_DATA = 29`, `CTX_END = 28`, `QUERY_EVENT = 0`, `GETDATA_DONOTFLUSH = 1`, `QueryDesc`, `CreateQueryFn`/`GetDataFn`/`EndFn` (vtable indices derived from SDK 10.0.26100.0 `d3d11.h` method order; `CTX_MAP=14`/`CTX_UNMAP=15`/`CTX_COPY_RESOURCE=47` anchors unchanged); `on_present` → `ingest_validation` + `contract_i_enqueue` + `contract_r::note_gate` under `cfg::validation()` | §1.8 plumbing |
| 10 unit tests (pure cores: `sample_stats`, `sampled_mismatches`, `record_is_current`, `pick_free`, `writes_depth`, `same_fingerprint`, outcome/selector tier logic) | — |

### Live-run finding fixed mid-stage: ring lease double-booking

The first live run (build `DEA85BDB…`) showed `GetData` failing on every query (fixed by the
`End` addition) **and** `[capstats] bytes=73728000/83886080` with tens of thousands of
skips. Root cause: when both ring slots were in flight, `lease_ring_slot` fell through to
the pair-creation path — booking the budget a second time per capture and leaking the
overwritten slot's textures (5 slot-equivalents booked for a 2-slot ring). Fixed with the
created-class guard (`Busy` when every slot is in flight; allocation only for a Free slot
whose pair was never allocated) plus a prefer-ready-slot fast path. Post-fix: `bytes`
settles at exactly `73728000/83886080` (pool slot 14,745,600 + two staging pairs
4×14,745,600) with `skipped=0`.

## 2. Conformance per spec section

| Spec item | Status |
|---|---|
| §7 stage-6 row: ValidationManager with staging ring, EVENT-per-capture, Present-time ingestion | Implemented (inventory above); live-observed |
| §1.8 event 1: capture copy at OM observation (K1, unchanged) | Unchanged from stages 3–5 |
| §1.8 event 2: validation copies + one EVENT immediately after the capture copy, same batch/thread/context, enqueue-only | Implemented: `enqueue_validation` from `capture()` after the capture copy; only `CreateQuery`/`CopyResource`/`End` on the hooked thread — no Map/Flush/GetData there (structural exclusion of the synchronous-stall class) |
| §1.8 event 3: EVENT signals GPU-side, completion only | Implemented; `End` signals, `GetData` polls |
| §1.8 event 4: CPU ingestion at the next Present, signaled queries only, stale-drop on `(generation, capture frame)` | Implemented: `ingest_validation`; `record_is_current` (§6.2); live: 8 stale-drops logged (capped), none applied |
| §1.3.1 contract S: sparse-sample statistics, F11 calibration | Implemented: `sample_stats` + `writes_depth`; F11 constants preserved verbatim; coverage `1/64` on every line |
| §1.3.1 contract C: sampled equality A vs B, same-source snapshot | Implemented: `sampled_mismatches`; equality stated as sampled-not-exhaustive with the G2-probabilistic caveat (V10 inconclusive) |
| §1.3.1 contract I: fingerprint of the published slot each frame, enqueued after the resolve's draws | Implemented: `contract_i_enqueue` at end of `on_present`; ring-leased stagingC; baseline/re-baseline/match/MISMATCH; live: 4,109 `[vslot]` lines, 0 mismatches |
| §1.3.1 contract R: disabled until every requirement verified; no equivalence claim | Implemented as fail-closed gate only (deviation (c)); `[vsample]` disabled-reason line observed once per run; no equivalence claim exists anywhere in the code or logs |
| §1.6 budget: 83,886,080 B ceiling, exact bytes, pool + ring + R resources; exhaustion skips and logs, never partially satisfies | Implemented: one `pool.used_bytes` counter across pool slots, ring pairs, and (historically) stagingC; gate checks in exact bytes; skip+log classes `Busy`/`NoBudget`/create-fail; live steady state 73,728,000/83,886,080, `skipped=0`. Contract R's `rtTexture`/`stagingD`/CB-snapshot lines are stage-6-row items gated behind R itself — they do not exist while R is disabled, so they consume nothing (deviation (c)) |
| §1.6 ring replacement: R ≥ 2 slots per active size class | Achieved at 2560x1440: two staging pairs allocated and booked (4 × 14,745,600 = 58,982,400 B; with the pool slot, 73,728,000 B total); see deviation (b) for the spec's internal accounting inconsistency |
| §5.1 Present is the single ingestion point | Implemented: all Map/GetData/sampling on the Present thread only |
| §5.2 K3 diagnostics: independent counters, never merged; `[vsrc]`/`[vcap]`/`[vslot]`/`[vsample]`/`[mdpres]` vocabulary | Implemented: five independent atomics; `[mdpres]` census every 120 ingestions prints all five separately |
| §6.2 stale-result dropping | Implemented + unit-tested; live stale-drops logged and never applied |
| §2.1 KEEP: `region_readable` guard on every mapped region | Kept: `map_read` guards every staging map (F13 crash-class) |

## 3. Live A/B evidence (2026-12-14)

Method: `tools/launch_game.ps1` + `tools/fc3_ctl.py` (enter, in-game confirmed, both routes
agree); per-300-present window medians from `taa: present #n` heartbeats — the stage-1
method (`STAGE1_INVESTIGATION.md`); stage-0 reference medians 9.42 ms (stage 0) / 9.34 ms
(stage 1). Same save, same spawn, same scene in both runs (scene screenshots attached).
Both runs killed after measurement (`taskkill /IM farcry3_d3d11.exe /F`).

| Run | Config | Windows | Median | p90 | Max |
|---|---|---|---|---|---|
| A `runA_validate` | `-Depthsel 1 -Validate 1` (binary `CDA7D14D…`) | 52 (47 steady) | **12.437 ms** (12.433 steady) | 15.850 | 43.800 |
| B `runB_control` | `-Depthsel 1` (stage-5 behavior, validation off) | 62 (57 steady) | **9.400 ms** (9.390 steady) | 13.040 | 33.000 |
| reference | stage 0 | — | 9.42 ms | — | — |

Run A diagnostics (all observed live with candidate ids): `[dgate] validation: stage-6 async
validation active`; `[vsrc]` 761 lines logged (census counter ≥ 840 — the logger's line
budget truncates some lines; counters are authoritative); `[vcap]` 753 lines,
`mismatches=0/57600 coverage=1/64` on every line; `[vslot]` 4,109 lines (baseline/reset/
match, 0 mismatches); `[vsample]` contract-R-disabled line once; `[mdpres]` census e.g.
`frame=8405 ingested=840 vsrc=840 vcap=840 vslot=4376 vslot-mismatch=0 vsample=0`;
`[capstats] bytes=73728000/83886080 captures=35160 skipped=0`. Zero WARN/ERROR lines
(except none — the run was clean).

Content finding: every contract-S result in-world read `distinct=1 good=clear/uniform` —
FC3's captured depth content is a uniform field (the flat-field behavior documented since
the stage-2 era). Contract S therefore verdicts those captures `Invalid`, and the selector
excludes them (`[dgate] … contract-S-invalid — never published`); unvalidated candidates
remain `Trusted/ProvenanceTrusted`. The `Valid` tier is exercised by unit tests but was
never reached live this run — a property of the game's captured content, not of the
validation machinery.

Evidence: `evidence/stage6/runA_validate_proxy.log`, `runA_validate_diagnostics.txt`,
`runA_validate_scene.png`, `runB_control_proxy.log`, `runB_control_scene.png`.

## 4. Deviations and honest limits

- **(a) Frame-time regression with validation enabled — acceptance item NOT met for the
  armed configuration.** Run A is +32.4% over run B at steady state (12.43 vs 9.39 ms).
  Attribution (estimate, not measured by bisect): ~7 captures/frame × 2 full-res
  `CopyResource` (14.75 MB each) ≈ 210 MB/frame of GPU copy traffic, plus one query
  create/destroy per capture and one contract-I copy per Present — the per-capture
  validation copies are mandatory under §1.8 event 2's same-source-snapshot guarantee at
  this resolution and capture rate. The **default (validation-off) configuration shows no
  regression**: run B's 9.39 ms matches the stage-0 reference 9.42 ms. The regression is
  inherent to the spec's design at 1440p; reducing it would require changing the spec
  (out of scope — `REDESIGN_SPEC.md` is never edited). Reported per the stop rule instead
  of forcing acceptance.
- **(b) Spec-internal accounting inconsistency in §1.6.** The spec's worst-case line
  counts the ring at **one texture per slot** (`2 slots × (14,745,600 + 3,686,400 +
  921,600) = 38,707,200 B`), but §1.3.1 contract C requires **two** copies per validation
  (stagingA + stagingB) — two textures per slot. The implementation counts actual bytes
  (2 per slot) and the ceiling still holds at 2560x1440 (pool 14.7 + ring 58.98 =
  73.7 MB ≤ 83.9 MB), so R = 2 is achieved for the only size class FC3 exercises live.
  Under the spec's own one-texture arithmetic R = 2 would have been affordable *with* a
  dedicated stagingC; under actual bytes it is affordable *without* one — which is why
  (c) below leases stagingC from the ring.
- **(c) stagingC is a ring lease, not a dedicated persistent texture.** §1.6 says "staging
  ring for contracts S/C/I"; a dedicated stagingC (the first implementation) starves the
  budget by ordering — captures (~7/frame) precede the first Present, so the ring's second
  pair books first and a separate 14.7 MB stagingC then never fits, permanently silencing
  `[vslot]`. The ring lease (`is_i` job) is both spec-literal and budget-stable: every
  slot in flight defers the frame's integrity check with a logged skip (§1.6 exhaustion).
- **(d) Contract R is a gate only — no pass body.** Deliberate, user-approved: stage 1
  reported V10 inconclusive → the §1.7 issuance gate is unresolved → no full-equivalence
  result is admissible, and the pass body could never run. The delivered "implementation"
  is the gate machinery: condition enumeration (`unmet_conditions()`, issuance gate always
  first), the once-per-run `[vsample]` disabled-reason log, and the structural guarantee
  that no equivalence claim can be emitted. R's budget lines (`rtTexture`, `stagingD`,
  CB-snapshot staging) therefore do not exist yet and consume nothing. Shader-variant
  files would also sit outside this stage's scope (`taaproxy/src` only).
- **(e) Contract C equality stays probabilistic.** V10 inconclusive → the G2 same-context
  ordering caveat is printed on every `[vcap]` line until E1/E3 report stream isolation.
- **(f) V4 slot-overwrite instrumentation** remains a user-run item — not launched
  (stop rule).
- **(g) Log line budget.** The async logger's line-count budget truncates some `[vsrc]`/
  `[vcap]` lines; the `[mdpres]` census counters are the authoritative totals.

## 5. Verification

- `cargo test --release --target i686-pc-windows-msvc`: **80 passed, 0 failed**
  (67 lib + 4 + 2 + 7; the x86_64 host target still fails on pre-existing 32-bit layout
  const-asserts — use the i686 target, per `tools/run_tests.ps1`).
- `tools/build.ps1 -DeployGame`: BUILD OK, md5 chain in the header, differs at every step.
- Live: both runs reached in-game (state routes agree), run A produced every required
  diagnostic class, run B produced none (validation off) and matched the stage-0 frame-time
  reference.

## 6. Self-review vs REDESIGN_SPEC Rev. 4.3

Checked against §7 stage-6 row, §1.8, §1.3.1, §1.6, §5.2: the ValidationManager exists with
the ring, per-capture EVENT, Present-time ingestion, stale-drop, contract I after the
resolve's draws, exact-byte budget enforcement, and the K3 vocabulary. The two acceptance
items that could not be met as written are (a) the armed-config frame-time regression
(spec-inherent at 1440p; default config clean) and the R≥2-with-dedicated-stagingC reading
of §1.6 (spec's own arithmetic is inconsistent; actual-byte accounting achieves R = 2 via
the ring-lease stagingC). No equivalence claim is emitted anywhere; contract R cannot run
while the issuance gate is unresolved. `REDESIGN_SPEC.md` untouched; saves and
`data_win32/` untouched; no NEW GAME.