# Depth System Redesign — Module-Level Specification

Status: **implemented.** Stages 0–7 all landed (2026-12-14); the legacy path, its switch,
and the tracker's selection authority were deleted at stage 7. This file is retained as the
authoritative design record — its `fate` columns describe decisions that were made, and
§8/§10/§11's open items were taken up by the stage reports (STAGE1–STAGE6, now
archived in git history) and closed by `STAGE7_REPORT.md`, the final record.
Revision: **Rev. 4.3** (master document).
Companion document: the architectural review this spec is built on (`REVIEW.md`,
deleted 2026-12-26 in the tree restructure — the F-/A-/V- citations below remain
resolvable in git history). All `file:line` citations refer to the `src/` tree unless prefixed otherwise; they are historical — line numbers predate the current tree, which is now grouped into `resolve/`, `depth/`, `intercept/`, `game/`, `vectors/`, `probes/`, and `diag/`.

This spec maps every existing depth-related function, static, hook, COM reference, GPU resource, cross-thread operation, and diagnostic to its fate in the rewrite, and adopts the direction approved after the review:

- Acquisition is **independent of validation** (adjustment A).
- EVENT-query validation requires a prior **context-identity investigation** (adjustment B).
- Candidate identity is a real `CandidateId { device_id, generation }`, not a pointer (adjustment C).
- The ReShade tracker is demoted to an **observation input** — no independent selection, no backup-copy authority (adjustment D).
- Capture slots are a **bounded, budgeted pool** with in-flight protection (adjustment E).
- One central owner (`DepthSystem`), one publication replaced as a unit (`PublishedDepth`), migration stages 0–7, a **new publication boundary** separate from `publish_depth_source` during migration, and the three keep-finds as hard requirements.

Hard requirements carried from the review (non-negotiable):

- **K1 — OM unbind is the proven acquisition point.** Do not replace it with a theoretically cleaner observation point unless experiments demonstrate equivalent results (REVIEW.md F5, F12).
- **K2 — Half-resolution depth is a legitimate fallback, not necessarily rejected by size preference.** A stale 640x360 image is stale, but a cleared 2560x1440 image is not better merely because it is larger (REVIEW.md F3, F9; selector rules in §1.5).
- **K3 — Four distinct correctness notions.** Source correctness, capture correctness, capture lifetime/integrity, and resolve sampling correctness are tracked separately; a single `valid: bool` is insufficient (REVIEW.md F10).

---

## 1. Core design

### 1.1 Principles

1. **One authority per question.** Discovery answers "what resources exist and what are they"; Acquisition answers "what did we copy, when, and into which slot"; Validation answers "does this captured image contain usable depth"; Presentation answers "what does the resolve sample". No two subsystems may hold independent answers to the same question (the review's central diagnosis: REVIEW.md §5.5, §5.6).
2. **Acquisition never waits for validation.** The proven GPU-to-GPU copy at OM unbind (F5) is issued on observation, recorded, and left alone. A validation failure cannot prevent a capture; a missing validation cannot block one (adjustment A). This also means the synchronous readback machinery can be removed in stage 2 without any replacement in place.
3. **Identity is structural, not positional.** A candidate is `(device_id, generation)`. COM addresses are handles inside the record, never keys. Every newly registered resource instance receives a fresh identity even if its address matches a previous resource (adjustment C).
4. **Observation is read-only with respect to policy.** Hooks record what happened; they never decide what gets published. Decisions happen in exactly one place (the selector).
5. **Diagnostics observe the production mechanism.** Every existing log tag survives, emitted by the single mechanism, with candidate identity added (REVIEW.md §5.6, §6.3).
6. **The measurement must not perturb the measured.** Synchronous readbacks on hooked threads change engine submission timing (F6). Nothing in the new design blocks a hooked thread on the GPU.

### 1.2 Central owner

```rust
struct DepthSystem {
    devices:    DeviceRegistry,      // DeviceId -> device + immediate context handles
    candidates: CandidateRegistry,   // CandidateId -> Candidate (owned COM ref, desc, state)
    acquisition: CaptureManager,     // slot pool, copy issue, CaptureRecord lifecycle
    validation: ValidationManager,   // staging ring, EVENT queries, results (stage 6; absent in stages 2–5)
    selection:  DepthSelector,       // deterministic choice over validated+fresh candidates
    published:  PublishedDepthSlot,  // one coherent publication, replaced as a unit
}
```

Ownership rules:

- `CandidateRegistry` owns the only COM reference to each candidate resource. Eviction releases it; because the registry holds the reference, the address cannot be recycled while the entry lives (adjustment C). An observed `Release` (hooks.rs:426/442 today) only records the engine's reference decrement as a soft `engine_released` flag (§4.2) and never retires the entry; retirement happens only by policy eviction or device teardown. A newly registered resource instance always receives a new `generation` at registration time (§4.2), even at a recycled address.
- `CaptureManager` owns all GPU slot allocations. Slots are never freed while referenced by a `CaptureRecord`, an in-flight validation, or the current `PublishedDepth`.
- `DepthSelector` owns no resources; it produces a `PublishedDepth` value and hands it to `published`.
- `PublishedDepthSlot` owns the published SRV reference; replacement releases the old one exactly once, as a unit (fixes the non-atomic alias group at taa.rs:901-918, REVIEW.md §5.8).

### 1.3 Identity and records

```rust
struct CandidateId { device_id: DeviceId, generation: u64 }

struct Candidate {
    id: CandidateId,
    resource: ComPtr<ID3D11Texture2D>,   // owned; address is a handle, not identity
    desc: TextureDesc,                    // format, w, h, bind flags
    device_id: DeviceId,
    first_seen_frame: u64,
    last_observed_frame: u64,
    capture: Option<CaptureRecord>,       // latest acquisition
    validation: ValidationState,          // about THAT capture, not the resource
}

struct CaptureRecord {
    frame: u64,
    slot: CaptureSlotId,
    context_id: ContextId,                // context the copy was issued on (adjustment B)
    source_generation: u64,               // == candidate generation at capture time
    size: (u32, u32),
}

enum ValidationState {
    Unknown,   // nothing verified about this capture — NEVER treated as Valid anywhere
    Pending { frame: u64 },
    Valid { frame: u64 },   // content-verified via the §1.3.1 contracts (stage 6+)
    Trusted { frame: u64, mechanism: TrustedMechanism },
              // provenance-based trust ONLY: the capture came from the
              // experimentally proven path (K1). Not content-verified. This is the
              // selector's input while validation is disabled (stages 2–5) and the
              // fallback tier afterwards. Unknown is never upgraded to Trusted or
              // Valid implicitly; the provenance is recorded, not inferred.
    Invalid { frame: u64 },
}
```

`ValidationState` records the outcome **for one specific captured image**, keyed by the capture frame it validated. A verdict never migrates between captures (fixes REVIEW.md A5: "verdict at observation bounds content at resolve").

**K3 decomposition.** The four correctness notions map to distinct fields, never collapsed:

| Notion | Meaning | Where tracked |
|---|---|---|
| Source correctness | The captured image holds written scene depth (i.e., the source did, at copy time) | Contract S (§1.3.1) → `ValidationState::Valid` |
| Capture correctness | The slot contents equal the source at copy time | Contract C (§1.3.1) → per-capture flag |
| Capture lifetime/integrity | The slot still holds those contents at resolve time | Contract I (§1.3.1) → per-publication check |
| Resolve sampling correctness | The shader's sampled depth matches the slot through the real sampling path | Contract R (§1.3.1) → marker-mode diagnostic |

Each notion has its own diagnostic counter and log field (§5.2); none is inferred from another.

### 1.3.1 Measurement contracts

Each contract names the GPU resources compared, the operation, its exact command-stream position, the mechanism, what the result proves and does not prove, and its blocking behavior. **An `ID3D11Query` EVENT establishes completion of preceding commands on its context (§6.1 G3); it never validates content.** Content conclusions come only from CPU-side samples of staging copies.

**Contract S — source correctness (of the captured image).**
- Resources: capture slot (proxy for the source at copy time).
- Operation: at acquisition, on the issuing context, immediately after the capture copy: `CopyResource(slot → stagingA)` + EVENT query. At ingest (Present thread): sparse-sample `stagingA`, compute distinct/off-mode statistics (`writes_depth` thresholds preserved, F11 calibration).
- Command-stream position: after the capture copy, same context, same batch (G2 ordering).
- Mechanism: staging copy + EVENT + CPU sparse sample. No shader.
- Proves: the slot held written depth at capture time ⇒ the source held it at copy time (given contract C).
- Does NOT prove: the source still holds it now (§1.10); the slot still holds it at resolve time (contract I); the shader samples it correctly (contract R).
- Blocking: none — enqueue-only on the issuing thread; CPU work at ingest.

**Contract C — sampled source→slot equivalence evidence.**
- Resources: `stagingA` (slot copy) vs `stagingB` (source copy).
- Operation: at acquisition, same context, immediately after contract S's copy: `CopyResource(source → stagingB)`; one EVENT covers both. At ingest: **sampled** equality comparison of A vs B at the same sample positions.
- Command-stream position: same batch as S, after the capture copy (§1.8 fixes the enqueue timing).
- **Same-source-snapshot guarantee:** the capture copy, `stagingA` copy, and `stagingB` copy are enqueued back-to-back in one batch on the issuing context, and same-context ordering (G2) places them at consecutive command-stream positions. `stagingB` therefore reflects the source at the **same stream position** as the capture copy — not at some other point in the frame. The comparison is slot-vs-source *of one snapshot*, so C isolates copy fidelity from content.
- **Isolation limit:** G2 is a per-submission-stream guarantee. If commands from other threads interleave into this context's stream *between* these three copies — possible only if the serialization question (E3/V10) resolves as multi-thread issuance — equality becomes probabilistic rather than guaranteed. Until E1/E3 establish command-stream isolation, C's equality claim is probabilistic by construction.
- Mechanism: two staging copies + one EVENT + CPU sampled compare.
- **What the combined S+C result establishes:** *sampled evidence* that the slot's contents at copy time are (a) depth-like in distribution (S's statistics) and (b) equal to the source at the sampled positions (C's comparison), under same-context ordering of the three copies.
- **What it does not establish:** byte-exact equality everywhere — it is sampled, not exhaustive (an exhaustive comparison would need a full readback per capture, rejected on cost); equality at unsampled positions; whether the source held scene depth at all (that is contract S's statistic, not this comparison); temporal stability across frames; and unconditional source-to-slot correctness — confidence scales with sample coverage (a logged tunable parameter, reported with every `[vcap]` line) and with command-stream isolation, which is unproven until E1/E3 report.
- **Wording rule:** sampled equality is never described as unconditional source-to-slot correctness; every `[vcap]` log line carries its sample coverage so the evidence class of each result is inspectable after the fact.
- Blocking: none.

**Contract I — capture-slot lifetime/integrity.**
- Resources: published slot vs its recorded fingerprint.
- Operation: at Present, **after the resolve's draw calls for the frame have been enqueued** — at the end of `on_present`, not before the resolve draws. The diagnostic must not insert commands into the middle of the frame's engine work it is diagnosing (the F6 lesson: observation changes timing). `CopyResource(published_slot → stagingC)` + EVENT on the resolve context; ingested at the next Present: compare the `stagingC` fingerprint (sampled statistics + hash) against the fingerprint recorded when the publication was made. Runs for the published slot only (one copy per frame, negligible).
- **Detection window:** the check covers [fingerprint recording, post-sampling of the current frame]. A mismatch implicates that window: either the shader sampled changed contents, or the slot changed after sampling — contract R disambiguates which. This detects the F10/s75–s76 failure mode (byte-identical at capture, ≥1.0 at resolve) whenever the overwrite landed before the frame's sampling, which is the observed failure's shape.
- Proves: the slot held the fingerprinted contents at post-sampling time.
- Does NOT prove: why an overwrite happened; that the shader read it correctly (contract R); that contents were correct *before* the recorded fingerprint.
- Blocking: none (enqueue-only at end of Present; CPU compare at next ingest).

**Contract R — resolve sampling correctness.**
Binding the production pixel shader and sampler is not, by itself, equivalent to executing the production resolve. R reproduces the production resolve's **recorded submission configuration** and is fail-closed: where any required configuration element or restoration capability is unavailable, the pass is skipped and logged — it never reports a result for the wrong reason. **R remains disabled until every requirement in this section is implemented and verified.**

**Three distinct state notions — never conflated:**

1. **Resolve configuration at submission time** — the SRV bindings, samplers, CB binding, and dimensions *as the production resolve bound them*, recorded by the proxy's hooks at the moments the resolve makes those bindings (the hook observation points already exist). This is the configuration R reproduces.
2. **Engine state at R-pass entry** — whatever is bound at end of Present, captured solely for restoration.
3. **Restoration target** — notion 2, restored exactly after the pass.

The end-of-Present state is **not** assumed to equal the resolve's submission-time configuration: if intervening engine or proxy operations changed bindings, R reproduces from notion 1 and restores from notion 2.

- Resources: the published slot's typeless SRV, bound in the depth-SRV slot exactly as recorded in notion 1, in a **diagnostic variant derived from the production `PS_DEPTH` HLSL** (taa.rs:251, 576), changed **only in the output assignment** (write the raw sampled depth value out to the RT) so the sampled value survives to readback without shader-internal transforms.
- Required state, enumerated:
  1. **Constant buffer — contents, not just the object.** A retained COM reference preserves the object, not a snapshot of its data: the production CB may be updated in place between the resolve's draw and the R pass. Preservation protocol: the snapshot copy `CopyResource(cb → cbSnapshot staging)` + query is enqueued under an **implementation-level ordering contract**, all four conditions of which must hold:

  1. The enqueue happens **after the original draw call has returned from the real D3D11 method** — not before it, not during it, and not at CB-binding-observation time (binding time is insufficient: the engine may update the CB in place between the binding hook and the draw, so binding-time contents are not necessarily the draw-consumed contents).
  2. The snapshot uses the **same context and the same issuing thread** as the draw.
  3. The snapshot is submitted **before any subsequent update to that CB can be submitted**.
  4. The stage-1 issuance gate (§1.7) has established that **no other thread can interleave a CB update between the draw's return and the snapshot enqueue**. G2 establishes ordering within one submission stream; it does not independently exclude cross-thread interleaving, so this condition is not self-satisfied.

  When condition 4 holds, the snapshot reflects the contents **at draw submission**. When the gate is inconclusive, the ordering contract is unverifiable and **no full-equivalence result may be claimed** — R output is labeled *sampling-configuration equivalence* only, until the gate reports. At R-pass time a second copy `CopyResource(cb → cbVerify staging)` + query is enqueued; at ingest the two are compared **byte-for-byte** (CBs are small; full compare, no sampling). A byte-identical result is necessary for full equivalence; a recycled object or a content mismatch downgrades the result to *sampling-configuration equivalence*, labeled as such on every log line. COM-object identity alone never supports an equivalence claim. **Stated limitation:** the comparison is a net comparison — a mutate-then-restore sequence between snapshot and verify can make the two match despite an intervening difference; transient differences are undetectable by this protocol.
  2. **SRVs:** all production-resolve SRVs bound exactly as recorded in notion 1 (depth in the production depth-SRV slot; any other SRV the resolve binds gets its recorded binding).
  3. **Dimensions/viewport:** back-buffer dimensions; the pass sets RS viewport/scissor for its draw — policy A (capture → set → restore).
  4. **Render target — explicit resource arrangement.** `rtTexture`: `D3D11_USAGE_DEFAULT` + `D3D11_BIND_RENDER_TARGET`, back-buffer dimensions (fidelity to the production viewport), created once and persistent. The RTV is created **over `rtTexture`** — a staging resource cannot carry bind flags, so no RTV can exist over a staging resource; this arrangement is the only valid one. `stagingD`: `D3D11_USAGE_STAGING`, CPU read access, no bind flags — leased from the ring for the pass. The readback is `CopyResource(rtTexture → stagingD)`: both arguments are texture `ID3D11Resource`s, the copy is enqueued after the diagnostic draw on the same context, and `stagingD` is CPU-read only after its EVENT signals. Never the production back buffer. Both textures are accounted for in the §1.6 budget: `rtTexture` as an explicit persistent allocation, `stagingD` as a ring lease already counted in the ring's worst-case line (a slot serves one job at a time).
  5. **Samplers:** the resolve's sampler state as recorded in notion 1 (`SAMPLER` / `SAMPLER_LINEAR`, taa.rs:579-585).
  6. **Draw-pipeline isolation — per-category policy (complete state coverage).** Not changing a state category is **not** the same as making it irrelevant to the draw. For every state category that can affect the diagnostic draw, exactly one of two policies applies: **(A)** capture → set the diagnostic value → restore; or **(B)** prove, from the diagnostic pass's own declarations and structure, that the category cannot affect the draw — leave it untouched. If neither policy can be established for a category, **skip R** (fail-closed). The category list, with the policy each takes:
    - **IA** (primitive topology, input layout, vertex shader, vertex buffer for the full-screen triangle) — policy A.
    - **HS / GS / DS** — policy A with the diagnostic value being *unbound*: a residual hull/geometry/domain shader would pass the diagnostic draw through it instead of the intended vertex-to-pixel path, so all three are captured, set null for the pass, and restored.
    - **RS state, viewport/scissor rects** — policy A.
    - **PS + its CB/SRV/sampler bindings** — policy A (values from notion 1).
    - **OM render targets + DSV** — policy A (diagnostic RT; DSV restored even if the engine had none bound).
    - **Blend state** — policy A (the pass binds opaque write).
    - **Depth-stencil state** — policy A (depth write disabled for the diagnostic draw).
    - **Stream output** — policy A: SO targets are captured, set **null** for the pass, and restored. An existing SO binding would otherwise give the diagnostic draw side effects.
    - **Predication** — policy A: predication is immediate-context state with documented `GetPredication`/`SetPredication`. Capture the current predication (predicate query + predicate value), set `SetPredication(nullptr, FALSE)` for the diagnostic draw, and restore the captured state after the pass.
    - **UAVs** — policy B: the diagnostic PS variant declares no UAV outputs, so bound UAVs can neither be written nor affect the draw; R never calls `OMSetRenderTargetsAndUnorderedAccessViews`, and `OMSetRenderTargets` does not implicitly alter UAV bindings. Documented, untouched.
    - Getter availability for every policy-A category, and the policy-B proofs, are verified in stage 1 (**V11**, §6.2) before R is enabled.
- Operation and timing: at the **end of `on_present`, after the production resolve's draw calls for the frame have been enqueued** (the same repositioning contract I uses — the diagnostic must not insert commands into the middle of the frame's engine work it is diagnosing, F6 lesson). Marker cadence only (every N frames), never every frame. Observation-only, never feeds selection.
- **Diagnostic readback and state-restoration sequence** (all steps enqueue on the context recorded for the resolve's submission stream; no step waits on the GPU):
  1. **Capture restoration state:** every policy-A category via its documented getters (notion 2), including `GetPredication` for the predication capture. Getter-held interfaces are reference-owned and released in step 6. If any getter is unavailable or fails, **skip the pass** (logged) — the diagnostic never runs with unrestorable state.
  2. **Bind the R configuration:** shader variant, CB object (from notion 1), SRVs and samplers (from notion 1), diagnostic RT texture via its view, viewport/scissor, and every policy-A category with its diagnostic value.
  3. **Issue the full-screen pass**; enqueue the `cbVerify` copy alongside it.
  4. `CopyResource(rtTexture → stagingD)` + one EVENT. `stagingD` is leased from the ring under the **same ownership state machine as contracts S/C/I** (§1.6/§1.8/§4.2): a slot is leasable only in Available state; a slot whose EVENT has not signaled, or whose result awaits CPU ingestion, is never reused for R; with no Available slot the pass is skipped (logged). The slot re-enters the pool only after EVENT signal and ingestion or stale-drop — the R lease transitions (lease → being-written → signaled → ingested → reclaimable) are the ring's standard transitions with no R-specific exceptions.
  5. **Restore:** rebind every captured category to its captured value — enqueued, not waited on.
  6. **Release** all references acquired in steps 1–4 (getter-held views, the snapshot/verify staging leases after ingest, the RT view).
- **Justification of "no observable state change":** every category the pass mutates is policy A — captured before binding, restored after — and policy-B categories are proven not to affect the draw and are never bound. The claim rests on the per-category policies themselves, not on the assumption that the engine's next-frame rebinding would mask anything.
- Proves: the depth-sampling subsystem as configured by production — shader code path, sampler, SRV slot, CB **contents** (when byte-verified) — produces values matching the slot's independently-read fingerprint (contract I's staging read) on the diagnosed frame.
- Does NOT prove, explicitly: (a) that those values represent the **current scene** — a shader can faithfully sample a stale slot; source-content freshness is orthogonal to this contract and remains unestablished (§1.10); a successful GPU sampling pass establishes only that a shader sees particular values; (b) full resolve execution — reprojection/camera math and the rest of the resolve pipeline are out of scope; (c) behavior at frames outside the marker cadence; (d) anything beyond the sampling configuration when the CB contents did not verify (recycled object or byte mismatch) — the result is then labeled *sampling-configuration equivalence*, never full equivalence.
- Blocking: none (marker-gated; readback ingested off the hooked thread). Every `[vsample]` line carries its equivalence class.

**I/R combined interpretation.** Contract I can detect that a slot changed after its fingerprint was recorded, but a mismatch does not establish whether the resolve sampled the changed contents; contract R runs only at marker cadence, so it will not necessarily overlap every I mismatch. The outcomes are interpreted as follows:

| I (slot integrity) | R (sampling pass) | Observation | Causal conclusion |
|---|---|---|---|
| match | match (same frame window) | slot contents and sampled values both stable | No F10-class failure observed in this window |
| match | mismatch | slot stable but sampling differs from slot fingerprint | Sampling-configuration mismatch (shader/sampler/CB/binding), not slot corruption |
| mismatch | not run (cadence gap) | slot changed after fingerprint | **Inconclusive** — cannot distinguish "resolve sampled changed contents" from "slot changed after sampling" |
| mismatch | match | slot changed, yet sampled values still match the fingerprint recorded pre-change | Slot change landed after the resolve sampled (F10 shape); sampling path itself sound |
| mismatch | mismatch | slot changed and sampling differs | Slot corruption is the leading hypothesis; sampling configuration may also contribute — not separable without a controlled run |
| any | run outside I's frame window | temporally disjoint observations | **Inconclusive** — no overlap, no inference; correlation reported only when windows overlap |

Disambiguation requires an R pass sampling within the same frame window I covers. `[vslot]` and `[vsample]` results are correlated in logs **only** with documented overlap; observations are logged as facts, causal conclusions are emitted separately and only when the overlap condition holds.

**Enqueue cost per acquisition (stage 6):** two staging copies + one EVENT — GPU-side, non-blocking; the staging ring (§1.8) bounds CPU-side memory. In stages 2–5 none of these run; selection uses `Trusted` provenance (§1.5).

### 1.4 Publication boundary

```rust
struct PublishedDepth {
    candidate: CandidateId,                 // carries device_id (§1.3)
    srv: ComPtr<ID3D11ShaderResourceView>,  // SRV of the capture slot, owned
    frame: u64,                             // capture frame (copy-issue time)
    width: u32, height: u32,
    validation: ValidationState,            // carried with the publication
    source_confidence: SourceConfidence,    // §1.10 — independent of `frame`
}
```

`PublishedDepthSlot` replaces the value as a unit (single mutex or `Arc` swap). The resolve consumer reads one snapshot: candidate, SRV, frame, size, validation — they can never disagree.

**Device identity invariant.** The published candidate's `device_id` must equal the `DeviceId` of the context the resolve runs on. `DeviceRegistry` assigns identities at device creation (hooks.rs:338, multi-device per hooks.rs:342-346); the selector considers only candidates from the resolve's device, and a cross-device publication is rejected and logged (`[dgate]`). Cross-device publication is permitted only via a documented and experimentally verified mechanism — none exists today (REVIEW.md V5 unresolved), so the invariant is absolute in this design. The resolve's device identity is re-derived at each Present from the resolve context's own device (`GetDevice` on the context the resolve runs on), not cached from selection time, and the publication path re-checks `PublishedDepth.candidate.device_id` against it at publish time — selection-time filtering alone is not relied upon (defense in depth). A mismatch at either point is rejected, logged (`[dgate]`), and resolves as no-depth for that frame.

During migration, the new implementation publishes through **its own boundary** (`PublishedDepthSlot`), *not* through `publish_depth_source` (taa.rs:1793) or the `DEPTH_TEX`/`DEPTH_SRV` statics it writes. The resolve consumer (`bind_resolve_srvs`, taa.rs:3657; `fresh_capture_srv`, taa.rs:3618) is adapted deliberately in the stage where selection unifies (stage 5), with the old publication path left intact until the switch flips. After retirement (stage 7) `publish_depth_source` is deleted.

### 1.5 Selection rules (deterministic, K2-aware)

The selector evaluates candidates with a validation state and a capture frame fresher than N frames, then applies a fixed ordering:

1. **Eligibility filter:** screen-shape match (`screen_shaped`, taa.rs:1222 semantics retained) OR known-good fallback class.
2. **Primary ordering:** validated-written before unknown before invalid-then-cleared. Validation status dominates size.
3. **Among equal validation status:** prefer screen-shaped, then resolution ≥ half-screen, then fresher capture frame, then lower generation (stable tiebreak).
4. **Half-res fallback (K2):** a validated 640x360 candidate ranks *above* an unvalidated or cleared larger one. Size never overrides validation status. If nothing is validated-written and fresh, publish nothing (nodepth permutation) rather than a cleared full-res buffer — the behavior the marker corner case got wrong (REVIEW.md §5.6).
5. **Freshness is per-capture:** `CaptureRecord.frame` of the *chosen* candidate, never a (w,h)-keyed stamp another resource can inherit (fixes taa.rs:1440-1446 / REVIEW.md §5.5).

`capture_rank` (taa.rs:1107) and `CAPTURE_GOOD_RANK` (taa.rs:1101) are deleted; their screen-shape preference survives as predicate functions inside the selector.

**Behavior while validation is disabled (stages 2–5).** The contradiction "selector requires validated-written, validation is absent" is resolved by separating *experimentally trusted capture paths* from *per-capture runtime validation*:

- In stages 2–5 the selector runs in **TrustedProvenance mode**: eligibility requires `ValidationState::Trusted` — a capture whose provenance is the experimentally proven acquisition path (K1: OM-unbind async GPU-to-GPU copy; F5/s73–s74). Trust attaches to the *mechanism and its experimental record*, not to per-capture content verification.
- `Unknown` is **never** silently treated as `Valid` or `Trusted`: a capture without recorded provenance (e.g., a legacy-path capture during dual-run) is ineligible, and the reason is logged once per transition (`[dgate]`).
- Ordering in TrustedProvenance mode: trusted → fresher capture frame → screen shape → size as tiebreak only. Half-res remains eligible as fallback (K2), always carrying `source_confidence: StaleRisk` (§1.10).
- **Last-good retention:** when a newer capture is `Pending`/`Unknown`, the selector may keep publishing the previous `Valid` (stage 6+) or `Trusted` (stages 2–5) capture **only within its freshness window**, and the publication's `frame`/`validation` fields state the older capture's truth. The window expiring means publish nothing (nodepth permutation) — the previous capture is never extended silently.
- When validation is enabled (stage 6+), `Trusted` becomes the fallback tier beneath `Valid`; the two are never merged into one state, so "proven path" and "content-verified" remain distinguishable in every log and in the HUD.
- **`Trusted` never substitutes for evidence:** it is a statement about the *mechanism's* experimental record, never about a capture's current contents. Trusted publications are labeled as such in `[dgate]` logs and the HUD; no statistic ever counts `Trusted` as content-validated; no code path upgrades `Trusted` to `Valid` without contract S passing on that specific capture; and `Trusted` carries no claim about source-content freshness (§1.10) — a trusted-mechanism capture can still faithfully copy a stale source.

### 1.6 Capture slot pool (adjustment E, 32-bit budget)

Slot counts are per size class; a global byte budget caps the total.

Byte costs (D24S8 stored as 32 bits/pixel → `w*h*4`; SRV and driver overhead excluded — bounded, reported, not budgeted):

| Size class | Per texture | K | Class total |
|---|---|---|---|
| 2560x1440 | 14,745,600 B ≈ 14.06 MiB | 1 | 14.06 MiB |
| 1280x720 | 3,686,400 B ≈ 3.52 MiB | 3 | 10.55 MiB |
| 640x360 | 921,600 B ≈ 0.88 MiB | 2 | 1.76 MiB |
| **Capture pool total** | | | **≈ 26.4 MiB** |

Exact worst-case accounting (logical bytes, D24S8 at 4 B/pixel): capture pool = 1×14,745,600 + 3×3,686,400 + 2×921,600 = **27,648,000 B (26.3671875 MiB)**; staging ring for contracts S/C/I = 2 slots × (14,745,600 + 3,686,400 + 921,600) = **38,707,200 B (36.9140625 MiB)** worst case with all three size classes active — contract R's `stagingD` is leased from this ring, so its bytes are already counted here (a slot serves one job at a time); contract R's `rtTexture` = 1×14,745,600 B (14.0625 MiB) — persistent, back-buffer dimensions (the largest size class), plus its RTV (metadata scale); contract R's CB snapshot/verify staging = 2 small buffers ≤ **8,192 B** (CBs are sub-page). Worst-case total: **81,108,992 B = 77.349609375 MiB** — so the enforced ceiling is set to **80 MiB (83,886,080 bytes)**, leaving ≈ 2.6 MiB of headroom for metadata-scale objects (SRVs, queries, CBs — tallied and reported separately, not budgeted). The ceiling is derived from this exact accounting: R's full-resolution `rtTexture` is the largest single line item, and no smaller ceiling is compatible with a faithful back-buffer-dimension diagnostic pass.

**Accounting basis:** the budget is enforced in exact *logical* texture sizes (`w*h*4` for D24S8). Actual driver allocations may exceed logical sizes (alignment, tiling, compression, per-device overhead) and are **not observable through the D3D11 API** — they are a reported-not-budgeted category, and their aggregate is estimated from the pointer-map footprint cap (lib.rs:340-358) on the 32-bit address space, which remains the binding memory constraint. The budget check runs in exact bytes against the 83,886,080-byte ceiling; a request that would exceed it is skipped and logged, never partially satisfied.

**Guarantee scope (exact).** The 83,886,080-byte ceiling guarantees one thing: the total *logical* GPU allocation footprint of the **proxy depth system's own allocations** — capture pool, staging ring, diagnostic `rtTexture` (+ view), CB snapshot/verify staging — never exceeds it, checked in exact bytes at every allocation request. It explicitly does **not** guarantee: driver-internal allocations beyond logical sizes (unobservable; reported only); metadata-scale objects (SRVs/queries/CBs — tallied and reported, not budgeted); total memory of the 32-bit process (the engine's own depth allocations, e.g. F1's ≈ 31.6 MiB, sit outside this boundary); or address-space headroom (separately bounded by the pointer-map cap, lib.rs:340-358). The guarantee is over *not exceeding* the ceiling, not over availability — when it binds, captures and validations skip and log per the exhaustion rules below.

Reference point: the nine engine-created 1280x720 candidates (F1) total ≈ 31.6 MiB of engine memory — the proxy's pool is smaller than what the game already allocates.

Exhaustion behavior — every path only *skips* work; none touches live state: capture for a class with no Available slot skips+logs (`[capstats]`); ring allocation failure defers contracts S/C for that capture (candidate keeps its `Trusted`/`Unknown` state, skip logged); contract I failure skips that frame's integrity check (logged); contract R failure skips the cadence pass (logged). Nothing in any exhaustion path evicts, recycles, or unreferences a Published slot or an active `CaptureRecord` — an in-flight publication can never be invalidated by budget pressure.

Rules:

- Slots are allocated once per (size-class, format-class) and **never resized** — kills the 377-recreation churn (REVIEW.md §5.2).
- **Budget exhaustion behavior:** when a class has no Available slot, the capture for that class is **skipped and logged** (`[capstats]`); the pool never evicts a slot that is Published, PendingValidation, or referenced by an active CaptureRecord. If only in-use slots exist, capture defers to the next observation; persistent deferral is a visible diagnostic condition, not a silent failure.
- Round-robin assignment within a class; a slot may be reused across candidates only under the state machine below.

**Slot states and transitions:**

```
Available ──issue capture──▶ BeingWritten ──record created──▶ Captured
Captured ──validation enqueued (stage 6)──▶ PendingValidation ──ingested──▶ Captured
Captured ──selected──▶ Published ──superseded/replaced──▶ Captured
Published/Captured/PendingValidation ──all consumer refs zero + record superseded──▶ Available (reclaimable)
any ──device teardown / removal──▶ Retired (references released, §4.3)
```

- Consumer refcounts on a slot: published (1 max), pending-validation (≤ R), active CaptureRecord (≤ 1). A slot is reclaimable only when **all** are zero.
- **A slot is never overwritten while any consumer can still reference its contents** (blocker 7's core property): reissue from `Captured` requires the previous record superseded or ingested; reissue from `BeingWritten` never happens (one in-flight copy per slot).
- GPU-completion note: an enqueued copy completes in order on its issuing context before subsequent commands (G2), so a validation staging copy enqueued after the capture copy on the same context necessarily sees the finished capture — no completion query is needed for same-context ordering. Cross-context consumers rely on refcounts, not on query state (§1.8).

### 1.7 Acquisition flow (K1)

**The OM hook execution sequence, derived from the working implementation (not invented).** The current `thunk_omset_rt` (thunks.rs:539-591) executes, in order:

1. `note_om_event(this)` (thunks.rs:546).
2. Read the outgoing DSV (today: the global `LAST_DSV`, thunks.rs:547).
3. Update the bound-DSV state (thunks.rs:548).
4. If outgoing ≠ incoming: **enqueue the observation/capture GPU work for the outgoing DSV** — `snapshot_dsv(this, last)` (thunks.rs:554-556) → `snapshot_tex` → `capture_depth`, which issues `CopyResource(slot, source)` via the context vtable on the hook's context (taa.rs:897-900).
5. Bind-moment observation of the incoming DSV: `bind_snapshot(this, p_dsv)` (thunks.rs:560).
6. Publish the bound DSV to the shared section for the dxgi image (`camera::publish_dsv`, thunks.rs:564; the bridge exists because the OM hooks run in `[d3d11.dll]` while readback/resolve runs in `[dxgi.dll]`, whose own `LAST_DSV` is never set — thunks.rs:561-563, camera.rs OFF_DSV).
7. ReShade observation `reshade_depth::on_bind(this, p_dsv)` (thunks.rs:566).
8. Diagnostic logs (thunks.rs:570-588).
9. **Call the original `OMSetRenderTargets`** (thunks.rs:589).

The load-bearing property: **all GPU work is enqueued before the original call executes.** At that GPU-timeline point the outgoing DSV is still the context's bound DSV, and the capture copy precedes any clear/draw of the incoming pass. The new architecture preserves this ordering exactly; no cleaner ordering is adopted without evidence.

`OMSetRenderTargetsAndUnorderedAccessViews` (thunks.rs:619-652) follows the same pattern with two deviations that exist today: the bound-state update happens *before* the outgoing capture (thunks.rs:636 vs 640), and there is no bind-moment observation. Both still enqueue GPU work before the original call (thunks.rs:650). Stage 4 unifies the UAV variant onto the `thunk_omset_rt` ordering as a documented, A/B-tested deviation — not silently.

**Per-context outgoing-DSV state.** The global `LAST_DSV` (lib.rs:338) is **deleted**. The ObservationLayer holds a bounded map `ContextId → bound DSV` keyed by the context pointer (`this`) passed to each OM thunk, with owned view-map entries. Rationale: multiple contexts exist (hooks.rs:342-346) and a single global slot cross-talks between them — today's failure mode is documented in-source (taa.rs:3451: a DSV bound on an unhooked context leaves `LAST_DSV` null; the dxgi image never sets it, thunks.rs:561-563). With the resolve reading `PublishedDepth` (§1.4), the dxgi side no longer needs the DSV bridge for depth; `camera::publish_dsv` (camera.rs:158/184) remains only for its non-depth camera consumers (verified at stage 4, not assumed).

**Resource-binding hazards and pipeline-state preservation.** The capture copy is enqueued while the outgoing DSV is still OM-bound to the context. Copying from an OM-bound source is what the current implementation does and is experimentally proven (F5/s73–s74) — it is **not** a documented D3D11 guarantee, so it is classified as established behavior and re-verified in stage 1 (V-item, §6.2). Pipeline state is preserved because the hook only enqueues commands and calls the original with unmodified arguments; the copy's internal resource bindings are managed by the runtime and do not alter the caller's OM/RS/PS state (established behavior — the game's frames render correctly with the hook active today).

**Retained special case:** the resolve's own OM setup must not trigger acquisition — today's `RESOLVE_OM_ACTIVE` guard (taa.rs:1230-1236, checked at taa.rs:1270-1272, with its RAII guard `ResolveOmGuard`) exists because capturing the outgoing attachment at the resolve's OM call overwrites the valid frame capture right before the resolve samples it. This guard carries over verbatim in behavior into the acquisition trigger.

**Issuance-thread policy gate.** The sequence above issues GPU commands on whatever thread the engine calls the OM thunk from. Per the corrected threading guarantees (§6.1 G5a–G5d), API-call safety is **not** cross-thread command ordering, and the documented default is that multithread protection is **off** with single-thread immediate-context use expected. Therefore: the acquisition path may issue commands from hooked threads only after stage 1 measures (a) the multithread-protection state via `GetMultithreadProtected()` (V9 — FALSE is expected per documentation, not an anomaly), (b) which threads actually invoke the OM thunks (V3/V10), and (c) under a FALSE reading, whether FC3 serializes immediate-context calls on its own and whether hook-side issuance at the OM point is safe under that serialization; under a TRUE reading, protection prevents simultaneous calls only — the actual command ordering must still be established. If multi-thread issuance is observed without the required ordering or serialization, acquisition issuance is **blocked pending a user decision**; the fallback of deferring issuance to the Present thread changes the GPU-timeline phase and is *not* equivalent to K1 (Present-time reads were observed cleared, F2/s68), so it is a last resort, not a default. Note the inherent limit of this gate: serialization cannot be fully established from within the proxy, because the engine's primary submission path bypasses all hooks (F7). An inconclusive E3/V10 result keeps the gate in force permanently until new evidence exists; absence of concurrent OM-hook execution is not evidence of exclusivity.

### 1.8 Validation flow (stage 6, after context investigation)

**Four distinct events, with timing fixed:**

1. **Capture issue** — the acquisition thread issues `CopyResource(source → slot)` at the OM observation, in the acquisition submission stream, enqueued before the original OM call (§1.7; thunks.rs:539-591 ordering preserved verbatim).
2. **Validation-copy issue** — **immediately after** the capture copy, in the same batch, on the same thread and context: `CopyResource(slot → stagingA)` (contract S), `CopyResource(source → stagingB)` (contract C), and one `ID3D11Query(EVENT)` covering both. This timing is **mandatory**: deferring the validation copies to Present-time ingestion would break the same-source-snapshot guarantee (the source may be modified between the capture copy and the validation copy, and C's equality claim would then compare two different snapshots). **The EVENT establishes completion of those copies on that context (§6.1 G3) — it validates no content.** Content conclusions come from CPU samples of stagingA/stagingB at ingest.
3. **EVENT completion** — GPU-side, asynchronous. No thread waits on the query anywhere; a signaled query is cheap to observe.
4. **CPU ingestion** — at the next Present (cheap `GetData` on signaled queries), on the Present thread. Results whose `(candidate generation, capture frame)` no longer match the candidate's current `CaptureRecord` are dropped as stale (§6.2). Default: no dedicated worker thread — ingestion at Present keeps it entirely off hooked threads. A dedicated worker is added **only after** the stage-1 investigation establishes the threading policy, and a background thread never issues D3D11 commands on the game's immediate context without an explicit serialization policy (§6.2).

**Acquisition-thread accounting** (item 2's extra work):

- Per acquisition, on the hooked thread: two extra full-screen GPU copies + one query creation/signal — **enqueue-only**, no `Map`, no `Flush`, no `GetData`; the synchronous-stall class (the current production readback's failure mode) is structurally excluded because no operation on the hooked thread waits.
- GPU bandwidth: worst case ≈ 2 full-screen read+write round-trips (~28 MiB of traffic at 1440p) — GPU-side only, off the hooked thread's critical path; measured in the stage-6 A/B against the frozen reference.
- Perturbation: no synchronous operation is added to hooked threads; verified by comparing the frame-time profile against the stage-0 reference, not by assumption.

Cross-context safety for the resolve consumer is established by slot refcounts (§1.6), not by the query (adjustment B). The staging ring is budgeted and reported like capture slots (§1.6, accounting basis: logical bytes).

**Ring replacement.** A staging ring of R slots (R ≥ 2 per active size class) replaces the single shared `STAGING_TEX` (taa.rs:691-694) and the `MDPROBE_BUSY` serialization (taa.rs:993-997): the ring is what allows multiple in-flight validation copies without a busy-flag, and it bounds CPU-side memory (event 2 above).

**Sparse sampling.** Statistics (contract S) and equality comparison (contract C) are computed from a **sparse sample**, not a full-image scan (REVIEW.md §5.11): the calibration (F11: 70,648 distinct values full-image vs threshold 32) leaves enormous sampling headroom. Sample coverage is a logged tunable parameter and is reported with every result (§1.3.1 wording rule).

### 1.9 Presentation flow

`on_present` (the resolve driver) does exactly:

1. Read `PublishedDepthSlot` — one coherent snapshot.
2. Bind `PublishedDepth.srv` for the depth variant (replaces `fresh_capture_srv` + `CAPTURE_*` atomics + `CAP_WRITTEN_FRAME` lookup, taa.rs:3618-3637, 3657+).
3. Emit `[depthstate]`-class edge logs from the snapshot (vocabulary preserved, §5.2).
4. Ingestion of validation results (stage 6) happens here — Present is single-threaded per the current code's assumption (taa.rs:566-570), and this keeps result ingestion off hooked threads entirely.

The resolve never re-derives freshness from side state; `PublishedDepth.frame` vs the current frame counter is the only freshness test, and it concerns the *publication*, while candidate-level staleness was already decided by the selector.

### 1.10 Capture freshness vs. source-content freshness

A recent `CopyResource` proves the copy happened recently. It says nothing about whether the source texture holds *current scene* depth. Three fields are therefore independent and never conflated:

| Field | Meaning | Establishable? |
|---|---|---|
| `capture_frame` | When the copy was issued | Yes — it is the record itself |
| `source_update_frame` | Last known time the source's *contents* changed | **No — not with current hooks.** Engine clears and draws bypass hooked contexts (F7); no hook observes a write to a candidate's contents. The field exists, is always `Unknown`, and is populated only if experiment E4 (§11) produces a signal |
| `source_confidence` | Selector/publisher classification of content representativeness | Derived, conservative — below |

`SourceConfidence` classification:

- `Observed` — contract S passed recently for this capture (content-verified written depth).
- `ProvenanceTrusted` — captured by the proven mechanism, content not verified (stages 2–5, and the fallback tier in 6+).
- `StaleRisk` — the candidate's source is a class that is written long ago and **never cleared**: the 640x360 half-res field (F3; ReShade observed no clears on it). Its contents may predate the current scene phase by an unbounded time.

**The 640x360 case, explicitly:** per-capture frame freshness does **not** solve source staleness. A capture issued this frame faithfully copies a field that may hold depth from minutes ago. Since `source_update_frame` is unestablishable (§11/E4), the conservative policy is:

1. Half-res is a **fallback only** — never preferred over a trusted or validated full-res candidate (K2, reinforced).
2. A half-res publication always carries `source_confidence: StaleRisk`, shown in the HUD and logged with `[dgate]` decisions.
3. The existing depth-rejection threshold (`depth_threshold`, taa.rs:1808, `gResolve.y`) remains the mitigation for stale-content reprojection error: wrong depth is rejected, falling back to the current frame. This is existing behavior, not a new guarantee.

**:** No contract in §1.3.1 closes this gap. In particular, a successful contract R establishes that the shader sees particular values — it does not establish that those values represent the current scene. Source-content freshness remains independent of validation, capture, and sampling correctness alike.

**Documented tension to surface (not resolved here):** the source comment at taa.rs:1276-1285 states the unbind moment "always reads the attachment after the engine's depth clear in the merged single-image build", while the experimental record F5 (s73/s74) shows the async unbind capture preserving written depth from ~frame 1980. Both cannot describe the same GPU-timeline phase. Experiment E2 (§11) resolves which phase the proven capture actually reads; until then K1 stands as directed, and the phase question is tracked as a V-item (§6.2).

---

## 2. Function → replacement / deletion mapping

Disposition legend: **KEEP** (moves with changes noted), **KEEP-AS-OBSERVATION** (feeds discovery only, no policy), **REPLACED** (new function with the stated owner), **DELETE** (obsolete; behavior preserved elsewhere or provably dead).

### 2.1 `taa.rs` — production depth path

| Existing function | Site | Disposition | New owner / fate |
|---|---|---|---|
| `note_depth_texture` | taa.rs:1685 | REPLACED | `CandidateRegistry::register` — creates `CandidateId`, takes the owned COM ref, stores desc. Absorbs `is_depth_candidate` (taa.rs:1406) as its eligibility filter. |
| `DEPTH_SEEN` registry fill (inline in `note_depth_texture`) | taa.rs:721 | REPLACED | `first_seen_frame` field on `Candidate`. |
| `DEPTH_ALL` maintenance + drain-at-cap | taa.rs:736, 1729-1741 | REPLACED | `CandidateRegistry` with generation epochs; drain-at-cap becomes policy eviction/replacement, never address reuse with stale verdicts. |
| `snapshot_dsv` | taa.rs:1263 | REPLACED | `ObservationLayer::on_om_unbind` — resolves DSV→resource (owned view map), records observation, triggers acquisition (K1 point). Loses all verdict/probe logic. |
| `bind_snapshot` | taa.rs:1290 | REPLACED | Same observation entry (phase-shifted second moment); retains per-call cost discipline (mutex-free fast path) per the pre-stage-7 performance analysis (git history), finding 2. |
| `omic_probe` | taa.rs:1314 | KEEP-AS-OBSERVATION | Chained observer; records observations into the registry, never decides. Marker-gated as today. |
| `snapshot_tex` | taa.rs:1414 | REPLACED | Split: observation → `ObservationLayer`; capture → `CaptureManager::capture` (single mechanism, §1.7). The marker branch that stamps freshness without a verdict (taa.rs:1440-1446) is **deleted** — marker mode observes, never acquires differently. |
| `capture_depth` | taa.rs:871 | REPLACED | `CaptureManager::capture` — same GPU-to-GPU copy on the hook's context, same `RESOLVE_OM_ACTIVE` suppression (taa.rs:1230-1236). Drops `CAPTURED.store` (write-only, REVIEW.md A10), drops the `CAPTURE_TEX/SRV/W/H/SRC` atomic group in favor of `CaptureRecord` + `PublishedDepthSlot`. |
| `ensure_capture` | taa.rs:807 | REPLACED | `CaptureManager::slot_for` — bounded pool allocation (§1.6), fixed size classes, no per-size recreation. |
| `CAPTURES` map | taa.rs:775-777 | REPLACED | Slot pool keyed by `CaptureSlotId`, referenced by `CaptureRecord.slot`. |
| `depth_verdict` | taa.rs:1121 | DELETE | The periodic synchronous re-probe (F8's stutter source). Replaced by `ValidationManager` (stage 6) validating *captures*, not resources; in stages 2–5 validation simply does not run — acquisition is proven without it (adjustment A). |
| `readback_stats` | taa.rs:2566 | REPLACED (stage 6) | `ValidationManager::validate_async` — staging ring + EVENT query + sparse-sample statistics. Until stage 6, deleted with no replacement. |
| `ProbeVerdict::writes_depth` | taa.rs:2533 | KEEP | Statistic test moves into `ValidationManager` unchanged in thresholds (calibration F11 preserved; sampling headroom per §1.8). |
| `PROBE_ATTEMPT` limiter | taa.rs:977 | DELETE | Exists only to rate-limit synchronous probes; the ring makes storms structurally impossible. |
| `capture_rank` | taa.rs:1107 | REPLACED | `DepthSelector` ordering predicates (§1.5). |
| `shaped_like_back` / `screen_shaped` | taa.rs:1213 / 1222 | KEEP | Move into `DepthSelector` as predicates (semantics unchanged; tests at taa.rs:4445, 4468 carry over). |
| `CAPTURE_GOOD_RANK` | taa.rs:1101 | DELETE | Rank accumulator replaced by deterministic ordering; never-reset-on-resize bug (REVIEW.md §5.5) dies with it. |
| `CAP_WRITTEN_FRAME` | taa.rs:1021 | DELETE | (w,h)-keyed freshness inheritance replaced by per-candidate `CaptureRecord.frame` (§1.5 rule 5). |
| `DEPTH_VERDICT` map | taa.rs:969 | DELETE | Pointer-keyed verdict cache replaced by per-candidate `ValidationState`. |
| `MDPROBE_LAST/USED/BUSY` | taa.rs:994-1007 | DELETE | Shared-staging serialization; replaced by ring slot ownership (§1.8). |
| `fresh_capture_srv` | taa.rs:3618 | REPLACED | `Presentation::read_published` — one snapshot read (§1.9). |
| `bind_resolve_srvs` | taa.rs:3657 | KEEP (adapted) | Resolve consumer binds `PublishedDepth.srv`; depth-variant selection logic (nodepth permutation fallback) preserved. |
| `publish_depth_source` | taa.rs:1793 | DELETE (stage 7) | During migration the new path publishes through `PublishedDepthSlot` only (§1.4); the old statics stay frozen until the switch flips. |
| `DEPTH_TEX/DEPTH_SRV/DEPTH_W/H/FMT/DEPTH_MODE` | taa.rs:700-712 | REPLACED | `PublishedDepth` fields; `DEPTH_MODE` becomes a selector policy enum (`None`/`Published`); the never-set `==1` branch (taa.rs:4216, REVIEW.md A11) is deleted. |
| `log_depth_state` | taa.rs:3639 | KEEP | Edge-triggered transition log; emits from the publication snapshot. Vocabulary `[depthstate]` preserved. |
| `on_present` (depth portions) | taa.rs:4100+ | REPLACED | Presentation driver per §1.9; keeps the `reshade_depth::run` call site only until stage 7 removes tracker authority. |
| `ResolveOmGuard` / `RESOLVE_OM_ACTIVE` | taa.rs:1236-1240 | KEEP | Acquisition-suppression guard during the resolve's own OM setup (§1.7) — verified necessary behavior, carried verbatim. |
| `note_clear_dsv` | taa.rs:1626 | KEEP-AS-OBSERVATION | Clear observations feed the phase model (which resources are cleared when); no capture side effects. |
| `psr_snapshot` | taa.rs:1395 | KEEP-AS-OBSERVATION (default off) | SRV-bind observations; fired 0 times in-world (REVIEW.md §5.3) — retained as a discovery signal behind a flag, never a selection input. |

### 2.2 `reshade_depth.rs` — demoted to observation input (adjustment D)

| Existing function | Site | Disposition | New owner / fate |
|---|---|---|---|
| `note_texture` | reshade_depth.rs:434 | KEEP-AS-OBSERVATION | Feeds `CandidateRegistry` with descriptors + typeless rewrite (`rewrite_texture_desc`, reshade_depth.rs:417). |
| `note_dsv` | reshade_depth.rs:488 | KEEP-AS-OBSERVATION | DSV→resource relationships feed the registry's view map. |
| `on_bind` | reshade_depth.rs:505 | KEEP-AS-OBSERVATION | OM binding observations (one of the retained trustworthy signals). |
| `on_draw` | reshade_depth.rs:547 | KEEP-AS-OBSERVATION (demoted) | Draw stats are provably useless for FC3 geometry (F7); recorded for completeness, **never** a selection input. |
| `on_viewport` | reshade_depth.rs:594 | KEEP-AS-OBSERVATION | Screen-shape signal for the selector. |
| `on_clear` | reshade_depth.rs:615 | KEEP-AS-OBSERVATION — **backup copy deleted** | The per-clear full-screen backup copy (REVIEW.md §5.4) is removed; clears are recorded as observations only. |
| `on_execute_command_list` | reshade_depth.rs:671 | KEEP-AS-OBSERVATION | ECL never traverses hooked contexts (F7); retained as a census signal. |
| `run` (selection + publish) | reshade_depth.rs:700 | REPLACED | Tracker selection authority and its `publish_depth_source` call **deleted** (adjustment D; its pick is provably not scene depth, F9). Stat accumulation may remain for diagnostics. |
| `better_than` heuristic / binds-count workload proxy | reshade_depth.rs:44-49, 186-193 | DELETE | Degraded input (REVIEW.md A7); selection is the new selector's alone. |
| `dsv_to_resource` map | reshade_depth.rs:352 | REPLACED | Bounded, owned-reference view map inside `CandidateRegistry` (fixes REVIEW.md §5.10). |
| `device_data` | reshade_depth.rs:379 | REPLACED | `DeviceRegistry` — per-`DeviceId` state (adjustments C/D). |
| format helpers (`format_to_typeless`, `format_to_default_typed`, `format_to_depth_stencil_typed`, `dsv_view_format`, `resource_typeless_format`, `check_aspect_ratio`) | reshade_depth.rs:89-161 | KEEP | Pure functions; move under the registry's descriptor handling. |

### 2.3 `thunks.rs` — hook layer

| Thunk / helper | Site | Disposition |
|---|---|---|
| `thunk_omset_rt` | thunks.rs:539 | KEEP — calls `ObservationLayer::on_om_unbind` (+ `bind_snapshot` phase) and `reshade_depth::on_bind`; acquisition trigger lives behind the observation call (§1.7). |
| `thunk_omset_rt_cap` (capture observer) | thunks.rs:599 | KEEP-AS-OBSERVATION — `omic_probe` path. |
| `thunk_omset_rt_uav` | thunks.rs:619 | KEEP — unchanged (no depth role beyond the DSV observation already covered). |
| `thunk_clear_dsv` | thunks.rs:1133 | KEEP — `note_clear_dsv` + `reshade_depth::on_clear` (observation only; no backup copy). |
| `thunk_create_texture2d` | thunks.rs:871 | KEEP — `note_depth_texture` + `reshade_depth::note_texture` → registry registration. |
| `thunk_create_dsv` | thunks.rs:1154 | KEEP — DSV→resource note (view map). |
| `thunk_create_srv` / `thunk_psr` | thunks.rs:1246 / 1263 | KEEP — SRV bookkeeping (`SRV_TEX` map → owned view map); `psr_snapshot` behind default-off flag. |
| `thunk_present` | thunks.rs:823 | KEEP — drives `on_present` (Presentation). |
| `thunk_release_tex` / `thunk_release_dsv` | thunks.rs:1228 / 1235 | KEEP — records the engine reference decrement (`engine_released` soft state) and updates observation counters only; never triggers retirement, eviction, or identity change (§4.2); replaces today's unhooked-liveness assumption (REVIEW.md A6). |
| `thunk_get_imm_ctx` | thunks.rs:1281 | KEEP — context-identity investigation hook (stage 1, adjustment B). |
| `thunk_create_deferred` | thunks.rs:1303 | KEEP — **stage-1 evidence**: records whether the engine ever creates deferred contexts (adjustment B's open question). |
| `thunk_map` / `thunk_unmap` | thunks.rs:165 / 411 | KEEP unchanged (staging-map guards, F13 class). |
| `dsv_texture` / `srv_texture` | thunks.rs:1367 / 1377 | REPLACED — owned-reference lookups in the registry view map; raw-pointer maps (`DSV_TEX` thunks.rs:1343, `SRV_TEX` thunks.rs:1355) deleted. |

### 2.4 `hooks.rs`, `lib.rs`, COM helpers — infrastructure

| Function | Site | Disposition |
|---|---|---|
| `on_device_created` | hooks.rs:338 | KEEP — registers `DeviceId` in `DeviceRegistry` (adjustment C; multi-device per hooks.rs:342-346). |
| `ensure_release_hook_tex/dsv` | hooks.rs:426 / 442 | KEEP — lifetime notifications into the registry. |
| `ensure_clear_hook`, `ensure_obs_hooks`, `chain_capture_observer`, `install_swapchain_hooks`, `ensure_device_hooks`, `hook_slot`, `hook_factory` | hooks.rs:171/192/244/331/374/83/144 | KEEP — hook plumbing unchanged; responsibilities as mapped above. |
| `cap_clear` / `cap_clear_set` | lib.rs:354 / 360 | DELETE — registry wipe-by-cap is replaced by policy eviction in which every registration receives a fresh identity (new `generation`); the wipe is what let recycled addresses inherit stale verdicts (REVIEW.md A1). |
| `qi` / `release` / `SyncPtr` | taa.rs:1993 / 1960 / 1980 | KEEP — COM helpers; ownership moves into `Candidate.resource`, `CaptureSlot`, `PublishedDepth.srv`. |
| `region_readable` | lib.rs:139 | KEEP — staging-map safety guard (F13 crash class), used by validation only. |
---

## 3. Static → owner mapping and old-state → new-state migration

### 3.1 Every candidate-related static and its new owner

Resolve-infrastructure statics (`INIT_TRIED`, `READY`, shader objects, `SAMPLER*`, `RS_CULL_NONE`, `CB`, `HIST_*`, `RING_*`, `SRC_*`, `VP_HIST`, `FRAME_N`, taa.rs:572-661) are **out of the depth system's scope**; they stay with the TAA resolve owner unchanged, except `FRAME_N` (taa.rs:650), which becomes the frame counter the depth system reads (single monotonic source of "now").

Depth-related statics:

| Static | Site | New owner / fate |
|---|---|---|
| `STAGING_TEX/W/H/FMT` | taa.rs:691-694 | `ValidationManager` staging ring (fixed slots per size class, §1.8). Deleted with the synchronous path in stage 2. |
| `DEPTH_TEX`, `DEPTH_SRV` | taa.rs:700-701 | `PublishedDepthSlot.srv` (owned; released exactly once on unit replacement). |
| `DEPTH_MODE` | taa.rs:702 | Selector policy enum: `None` / `Published`. Value 2 ("published by tracker") maps to `Published` with tracker provenance flagged for the migration period; value 1 is dead (REVIEW.md A11) and deleted. |
| `DEPTH_W/H/FMT` | taa.rs:708-712 | `PublishedDepth.width/height` (+ format in the SRV record). |
| `BACK_W/H` | taa.rs:717-718 | `DepthSelector` screen-shape input (read from the swapchain owner; unchanged semantics). |
| `DEPTH_SEEN` | taa.rs:721 | `Candidate.first_seen_frame` (per candidate; the "most recent single-sample" guess it encoded, taa.rs:726-730, is replaced by registry membership). |
| `DEPTH_ALL` (Vec of `DepthCand`) | taa.rs:736 | `CandidateRegistry`: `(ptr, SyncPtr, fmt, w, h)` tuple → `Candidate` struct with `CandidateId` + owned ref + frames. Drain-at-cap (taa.rs:1729-1741) → policy eviction/replacement; a new `generation` is issued at registration of each new resource instance (§4.2). |
| `DEPTH_PROBE_ATTEMPTS` | taa.rs:739 | DELETE (periodic probes gone; the counter existed to gate them). |
| `DEPTH_REFUSE_LOGGED` | taa.rs:740 | Diagnostic limiter, moves to the selector's rejection log (`[dgate]` vocabulary preserved, §5.2). |
| `RESOLVES` | taa.rs:742 | Presentation frame counter (kept; the depth system reads it, never writes it). |
| `SKIP_LOGGED`, `DEV_CTX_LOGGED`, `CLEAR_NO_RES_LOGGED`, `CLEAR_NOT_TEX_LOGGED`, `CLEAR_CALL_LOGGED` | taa.rs:743-747, 779 | Diagnostic rate limiters → `ObservationLayer` diagnostics. |
| `CAPTURE_TEX/SRV/W/H/SRC` | taa.rs:755-759 | `CaptureRecord` (+ `PublishedDepth` at resolve time). The non-atomic alias group (REVIEW.md §5.8) ceases to exist. |
| `CAPTURE_FAIL_LOGGED`, `CAPTURE_NULL_LOGGED`, `CAPTURE_LOGGED`, `CAP_SRC_LAST` | taa.rs:760-763 | Diagnostic limiters + last-source provenance → `CaptureManager` diagnostics (`[capture]`, `[capstats]` vocabulary preserved). |
| `CAPTURES` (HashMap<(w,h), CaptureSlot>) | taa.rs:775-777 | Capture slot pool keyed by `CaptureSlotId`; size-keying replaced by size-class budgeting (§1.6). |
| `CAPTURED` | taa.rs:784 | DELETE — write-only (REVIEW.md A10); freshness semantics move into `PublishedDepth.frame`. |
| `SNAP_LOGGED` | taa.rs:945 | Diagnostic limiter → ObservationLayer. |
| `DEPTH_VERDICT` (pointer-keyed) | taa.rs:969 | DELETE — per-candidate `ValidationState` replaces it (§1.3). |
| `PROBE_ATTEMPT` | taa.rs:977 | DELETE (probe storm limiter; ring makes storms impossible). |
| `DEPTH_PROBE_LOGGED`, `DGATE_SKIP_LOGGED`, `DEPTH_REG_DRAIN_LOGGED` | taa.rs:978-981 | Diagnostic limiters → selector/registry diagnostics (`[dgate]`, `[mdcapall]` vocabulary preserved). |
| `MDSNAP_TICK`, `MDCAP_TICK`, `MDVERDICT_TICK` | taa.rs:985-987 | Diagnostic tick counters → ObservationLayer / CaptureManager / ValidationManager respectively. |
| `MDPROBE_USED`, `MDPROBE_BUSY` | taa.rs:994-998 | DELETE — shared-staging serialization; ring slot ownership replaces the busy flag. |
| `MDPROBE_LAST` | taa.rs:1007 | DELETE — per-pointer probe spacing state; validation is per-capture now. |
| `OMIC_USED`, `OMIC_LAST` | taa.rs:1012-1017 | Diagnostic counters → ObservationLayer (omic probe census). |
| `CAP_WRITTEN_FRAME` ((w,h)-keyed) | taa.rs:1021 | DELETE — `CaptureRecord.frame` per candidate (fixes the inheritance bug, REVIEW.md §5.5). |
| `MDPRES_USED` | taa.rs:1031 | Diagnostic counter → ValidationManager (present-time readback census; the readback itself moves to §1.8). |
| `CAPTURE_GOOD_RANK` | taa.rs:1101 | DELETE — deterministic selector ordering (§1.5). |
| `RESOLVE_OM_ACTIVE` (+ `ResolveOmGuard`) | taa.rs:1236-1240 | KEEP — acquisition-suppression guard (§1.7). |
| `CLEAR_REQUESTED` | taa.rs:1840 | Observation counter → ObservationLayer. |
| `UNREADABLE_LOGGED` | taa.rs:2559 | Diagnostic limiter → ValidationManager (staging-map safety, F13 class). |
| `NDBIND_TICK` | taa.rs:3607 | Diagnostic tick → ObservationLayer (`[mdbind]` vocabulary preserved). |
| `DSV_TEX`, `SRV_TEX` (thunks.rs) | thunks.rs:1343, 1355 | DELETE — registry view maps with owned references replace the raw-pointer maps (REVIEW.md A6). |
| Reshade `DeviceData` internals (`dsv_to_resource`, backups, per-resource stats) | reshade_depth.rs:179-379 region | `dsv_to_resource` → bounded owned view map in registry; **backups deleted** (adjustment D); stats kept for diagnostics under `DeviceRegistry`. |
| Pointer-map cap machinery (`RES_MAP_CAP` etc.) | lib.rs:340-358 | KEEP as infrastructure (F13 crash-class guard); depth registries no longer feed it with bare pointers. |

### 3.2 Old-state → new-state migration mapping

This table is the safety net against "silently dropping obscure behaviour" — every behavioral state the old system carried is given an explicit new home or an explicit deletion with justification.

| Old state / behavior | Site | New equivalent |
|---|---|---|
| "Resource is a depth candidate" (DSV-flagged, single-sample, screen-shaped classes) | taa.rs:1406, 721-736 | `Candidate` membership + `desc.bind_flags`/sample count fields; classification is data, not registry membership. |
| "Verdict: holds written depth, probed at frame N" | taa.rs:969 | `ValidationState { Valid{frame} / Invalid{frame} / Pending / Unknown }` on the candidate's *current capture*. |
| "Capture issued for size (w,h), slot reused across frames" | taa.rs:775-777, 901-918 | `CaptureRecord { frame, slot, context_id, size }` + pool slot; provenance fields (`CAP_SRC_LAST`) become `CaptureRecord.source`. |
| "Capture is fresh (within CAP_FRESH_FRAMES of a written stamp keyed by size)" | taa.rs:1021, 3618-3637 | `PublishedDepth.frame` vs current frame — one test on one publication (§1.9). |
| "Rank: screen-shape preferred, then size, accumulated in CAPTURE_GOOD_RANK" | taa.rs:1101-1107 | Selector ordering rules 1–3 (§1.5); no accumulator state. |
| "Tracker published DEPTH_MODE=2 with its pick" | reshade_depth.rs:700 → taa.rs:1793 | Deleted as an authority. During migration, tracker stats are logged as `[reshade-tracker]`-class diagnostics for comparison only. |
| "Marker mode: unconditional capture, no verdict, DEPTH_SRV→CAPTURE_SRV→capture_full preference" | taa.rs:1440-1446, bind path | Deleted as a mechanism. Marker mode = observation overlay reading the same records (§1.1 principle 5); the preference list becomes the selector's single ordering. |
| "Resolve's own OM call must not re-capture" | taa.rs:1230-1240 | `RESOLVE_OM_ACTIVE` guard, carried verbatim (§1.7). |
| "Probe spacing / attempt limiting (PROBE_ATTEMPT, MDPROBE_LAST, DEPTH_PROBE_SPACING=120)" | taa.rs:965-977, 1007 | Deleted: the stutter source (F8). Async validation (stage 6) needs no spacing — result ingestion is bounded by the ring. |
| "Staging-map readability guard before CPU scan" | lib.rs:139; taa.rs:2559 | KEPT inside ValidationManager (stage 6 only). |
| "Unbind-moment capture suppresses post-clear overwrite" (phase model) | snapshot_dsv/bind_snapshot split, taa.rs:1263/1290 | Observation moments preserved: the acquisition trigger fires at the same OM observation points (K1), with the phase model kept as observation data. |
| "Nine same-size candidates distinguished only by pointer" | taa.rs:726-730 | `CandidateId { device_id, generation }` — each instance distinct (§1.3). |
| "Device-global registries" | taa.rs:736; reshade_depth.rs:379 | `DeviceRegistry`-scoped state (§1.2). |
| "Capture freshness stamped without verdict in marker mode" | taa.rs:1440-1446 | Impossible by construction: freshness lives on `CaptureRecord`, validation lives on `ValidationState`; no stamp path bypasses either. |
| "HUD readouts: depth source name, resolve count, back size" | hud.rs:1578-1580, 1702; taa.rs:1858-1888 | Same readouts, sourced from `PublishedDepth` + Presentation counters; `depth_mode_name()` maps the policy enum. |

**Migration-period rule:** while the config switch selects the legacy path, all legacy statics keep functioning untouched; the new system runs beside them (dual publication to its own boundary only) and the two are compared via the diagnostics in §5.2. Nothing is deleted until its replacement has passed an A/B stage (§7).
---

## 4. Hooks, COM references, GPU resources

### 4.1 Hook → retained responsibility

Each hooked D3D11 entry point has exactly one depth-system responsibility. "Observes" means it records into the registry/observation layer and never decides policy.

| Hook (thunk) | Entry point | Retained responsibility | Explicitly NOT its responsibility |
|---|---|---|---|
| `thunk_create_texture2d` (thunks.rs:871) | `ID3D11Device::CreateTexture2D` | Register candidate (`CandidateId`, owned ref, desc) | Selection, capture, verdicts |
| `thunk_create_dsv` (thunks.rs:1154) | `CreateDepthStencilView` | Record DSV→resource view-map entry (owned) | Capture |
| `thunk_create_srv` (thunks.rs:1246) | `CreateShaderResourceView` | Record SRV→resource view-map entry (owned, depth-relevant only) | Selection |
| `thunk_omset_rt` (thunks.rs:539) | `OMSetRenderTargets` | **Observation + acquisition trigger** at the unbind moment (K1); view-map resolution | Verdict computation; selection; staging maps |
| `thunk_omset_rt_cap` (thunks.rs:599) | `OMSetRenderTargets` (capture-observer chain) | Diagnostic observation (`omic_probe` census) | Any policy |
| `thunk_omset_rt_uav` (thunks.rs:619) | `OMSetRenderTargetsAndUnorderedAccessViews` | Same observation role as `thunk_omset_rt` | Policy |
| `thunk_clear_dsv` (thunks.rs:1133) | `ClearDepthStencilView` | Record clear observation (phase model) | Backup copies (deleted, adjustment D); capture |
| `thunk_psr` (thunks.rs:1263) | `PSSetShaderResources` | SRV-bind observation (default-off; 0 fires in-world) | Selection |
| `thunk_present` (thunks.rs:823) | `IDXGISwapChain::Present` | Drive Presentation: read publication, resolve, ingest validation results (stage 6) | Acquisition; capture decisions |
| `thunk_release_tex` / `thunk_release_dsv` (thunks.rs:1228/1235) | `Release` on texture/DSV objects | Records the engine reference decrement (`engine_released` soft state); never retires, evicts, or invalidates identity (§4.2) | — |
| `thunk_get_imm_ctx` (thunks.rs:1281) | `GetImmediateContext` | Stage-1 evidence: which context objects the engine uses | Policy |
| `thunk_create_deferred` (thunks.rs:1303) | `CreateDeferredContext` | Stage-1 evidence: whether deferred contexts exist at all (adjustment B) | Policy |
| `thunk_map` / `thunk_unmap` (thunks.rs:165/411) | `ID3D11Texture2D::Map/Unmap` | Staging-map safety guard (F13 class) for validation reads | Production capture (capture never maps) |
| `hook_factory` / `install_swapchain_hooks` / `ensure_*` (hooks.rs:144/331/171/192/374/426/442) | hook installation | Plumbing + `DeviceRegistry` registration on device creation (hooks.rs:338) | — |

Note on multi-observation: the same resource may be observed through `thunk_omset_rt`, the capture observer, and clear/SRV hooks; all of them write observations into the *same* candidate record (`last_observed_frame`, observation counters). There is no per-hook private state beyond diagnostic tick counters (§3.1).

### 4.2 COM reference ownership and release

Every COM reference in the depth system, with its holder and release point:

| Reference | Acquired at | Held by | Released at |
|---|---|---|---|
| Candidate resource (`ID3D11Texture2D`) | `qi` at registration (pattern: taa.rs:1743 `SyncPtr(qi(tex, &IID_ID3D11_RESOURCE))`) | `Candidate.resource` (registry) | Registry eviction by policy, or device teardown only — an observed `Release` never releases (semantics below) |
| Capture slot texture + SRV | `CreateTexture2D`/`CreateShaderResourceView` in `ensure_capture` pattern (taa.rs:807) | Pool slot (`CaptureSlot { tex, srv }`, taa.rs:771-773 pattern) | Pool teardown; never while referenced by a `CaptureRecord`, pending validation, or the publication |
| Published SRV | Selector picks a capture slot's SRV (`qi` for the typeless view where needed — reshade_depth.rs:146/417 typeless machinery) | `PublishedDepth.srv` | Unit replacement releases the old one exactly once; teardown releases the last |
| Slot SRV (engine-visible views) | `thunk_create_srv` observation | Registry view map (owned; replaces `SRV_TEX` raw map, thunks.rs:1355) | Entry eviction / retirement |
| DSV views | `thunk_create_dsv` observation | Registry view map (owned; replaces `DSV_TEX` raw map, thunks.rs:1343) | Same |
| Staging textures (ring slots) | `ValidationManager` allocation (replaces `STAGING_TEX`, taa.rs:691) | Ring slot | Ring teardown; a slot is reclaimed only after its EVENT query signals and its result is ingested or dropped |
| EVENT queries | `ValidationManager` creation | Ring slot | After ingestion (`GetData`) — query released with its slot cycle |
| Legacy `DEPTH_TEX`/`DEPTH_SRV` | `publish_depth_source` (taa.rs:1793-1795: `qi` in, `release` on swap) | Statics | Today: on re-publish; after stage 7: entire path deleted |

**Release semantics and candidate retirement.** An observed `Release` call is a reference decrement, **not** destruction, and it is *not* a retirement signal:

- The registry (and any in-flight `CaptureRecord`) holds its own COM reference (G1), so the object stays alive regardless of what the engine does. Intermediate engine releases are indistinguishable from final ones unless every `AddRef`/`Release` is hooked — the design does not hook `AddRef`, so it does not pretend to know the engine's refcount.
- A `Release`-hook observation (thunks.rs:1228/1235) therefore only marks the candidate `engine_released` — a soft state meaning "the engine dropped a reference; it may or may not be the last". It **never** triggers retirement, eviction, or identity invalidation.
- Retirement happens **only by registry policy**: cap/LRU eviction, or device teardown (§4.3). Eviction releases the registry's reference — which may be the last one and may destroy the object. That is safe precisely because the registry no longer needs it.
- **In-flight pinning:** a `CaptureRecord` takes its owned source reference (via `qi`) **before** the copy is issued; eviction of a candidate referenced by an active record is blocked, closing the F13 "CopyResource from a freed resource" AV window between enqueue and GPU execution. The pin's release paths, exhaustively:
  1. **Supersession** — a newer capture of the same candidate replaces the record; the old pin is released when the old record is no longer published or validation-in-flight.
  2. **Validation ingest** (stage 6) — the record's result is ingested or dropped as stale; the pin is released with the record.
  3. **Failed capture submission** — slot allocation failure, budget skip, null context/device, or any error before/after issue: the pin is released immediately; no partial pin is ever left behind (the release runs on every failure exit, not only the success path).
  4. **Device removal/teardown** — all pins of the affected `DeviceId` are released in the §4.3 step-4 sweep; removed-device objects tolerate `Release` (other method calls may fail and are treated as logged no-ops).

**Lifetimes, defined separately:**

| Lifetime | Extent | Rule |
|---|---|---|
| Resource lookup lifetime | address → entry in the registry's view/address map | Entry lives while the registry entry lives; lookups verify the entry is not `dead`/`engine_released-and-evicted`. A lookup never returns a retired entry |
| Candidate identity lifetime | `CandidateId { device_id, generation }` | **Never reissued, ever.** `generation` is a monotonic counter per `DeviceId` in `DeviceRegistry`, incremented at every registration |
| Registry eviction | registry entry + owned resource ref + view-map entries | Releasing the ref may destroy the object; the *address* may then be recycled by the allocator. A later `CreateTexture2D` at that address registers a **new** `CandidateId` with a **new** generation; dead entries are never matched. A recycled pointer can therefore never inherit an old `CandidateId`, verdict, or state — the identity, not the address, is what everything else references |
| Device teardown | all candidates, slots, ring slots, queries, publications of that `DeviceId` | References released; queries invalidated; publication cleared (§4.3) |
| Outstanding capture/publication refs | `CaptureRecord.source` ref; `PublishedDepth.srv` ref; slot consumer refcounts (§1.6) | All must be zero (or the record superseded) before the underlying object/slot is reclaimed; publication holds the *slot* SRV, not the candidate resource, so candidate eviction does not disturb a live publication |

Generation allocation note (adjustment C, sharpened): a global epoch bumped on eviction is **not sufficient by itself** — the invariant is that *every newly registered resource instance receives a new identity even if its COM address matches a previous resource*. Monotonic-per-device generation at registration time guarantees this unconditionally; owned references additionally prevent address recycling while entries live, so the two mechanisms cover different windows and both are kept.

**Ownership and release transitions (formalized).** Every COM reference in the depth system, with its holder and the exhaustive set of transitions that release it:

| Reference | Holder | Release transitions | Indefinite-hold case |
|---|---|---|---|
| Candidate resource ref | `CandidateRegistry` entry | Policy eviction (cap/LRU) only; device-teardown sweep (§4.3 step 4). An observed `Release` sets `engine_released` and **never releases** | Indefinite while the registry entry lives — `engine_released` is a soft state, not a release path |
| Capture-record source pin | `CaptureRecord` (acquired via `qi` before issue) | Supersession (old pin released once the old record is no longer published or validation-in-flight); validation ingest, success or stale-drop (stage 6); **every** failed-submission exit — slot-allocation failure, budget skip, null context/device, post-issue error (release runs on failure paths, not only success); device-teardown sweep | Stages 2–5 have no ingest path, so a published capture's pin may remain live indefinitely — accepted by design; supersession and teardown still bound it |
| Active slot record | Capture slot pool | Reclaim per the §1.6 state machine only — never while referenced by a `CaptureRecord`, pending validation, or the publication | A published capture holds its slot indefinitely by design (last-good retention, §1.5) |
| Published SRV ref | `PublishedDepthSlot` | Unit replacement (old released exactly once at swap); teardown releases the last | Indefinite until superseded — the resolve consumer reads the unit, so no partial-release window exists |
| Pending-validation ref (ring slot + EVENT query) | `ValidationManager` ring slot | Reclaimed after EVENT signals and the result is ingested or dropped stale; device removal invalidates all pending queries of that `DeviceId` (§4.3) | N/A in stages 2–5 — no validation is enqueued, so no ring slots or queries exist |

Ownership invariants (each fixes a review finding):

1. **Registry holds the only long-lived reference to candidates** — addresses cannot be recycled under live entries (REVIEW.md A1/A6).
2. **No raw `usize` pointer is dereferenced without a held reference or a `region_readable`-style guard** (lib.rs:139) for CPU-side reads.
3. **The publication owns its SRV** — resolve can never bind a released object (fixes the non-atomic alias group, REVIEW.md §5.8).
4. **Slots are refcounted** (published / pending-validation / active-record) — in-flight capture contents cannot be recycled (adjustment E).
5. **No retirement path exists that is triggered by an observed `Release` alone**.

### 4.3 GPU resource lifecycle

| Resource class | Allocation | Reuse | Destruction |
|---|---|---|---|
| Candidate textures | Engine (not ours) — we only observe | n/a | Engine releases; our owned ref keeps the object alive until registry retirement, so late observation/capture never hits a freed resource (the F13 "CopyResource from a freed resource" AV class is structurally closed) |
| Capture slots (per-class K: 1440p:1, 720p:3, 360p:2; pool ≈ 26.4 MiB — budget math in §1.6) | Once per size-class at pool init or first need | Round-robin across candidates of the same class per the §1.6 state machine | Pool teardown only; **never resized** (kills the 377-recreation churn, REVIEW.md §5.2) |
| Slot SRVs | With their slot | Same as slot | Same |
| Published SRV | Per selection outcome | n/a — one live publication | On replacement (old released once) or teardown |
| Staging ring (R ≥ 2 slots, stage 6) | Fixed per size-class | Slot freed for reuse after EVENT signals + ingestion | Teardown |
| EVENT queries | Per validation enqueue | Query objects pooled with ring slots | After ingestion |
| Typeless-view helpers (SRV over D24S8) | On demand per candidate/slot | Cached per resource | With owner |

Memory accounting: pool + ring report total bytes; the HUD shows them (§1.6). In a 32-bit process this is a hard budget property, not a nicety (F13 history: pointer-map OOM class).

**Device lifecycle and removal transition.** `DeviceRegistry` entries are created at `on_device_created` (hooks.rs:338). Today nothing handles `DXGI_ERROR_DEVICE_REMOVED` (REVIEW.md §5.9, observed in dump 10380): after removal every registry entry and slot dangles. The new system defines device removal as an explicit state transition, `Live → Removed → (re-init) Live'`:

On any HRESULT indicating device removal, for the affected `DeviceId`:

1. **Block further captures/observations:** acquisition and registration for that device become no-ops (logged once); no new commands are issued on removed-device contexts.
2. **Invalidate pending validation:** ring results tagged with that `DeviceId` are dropped without ingest; ring slots are freed.
3. **Retire publications safely:** `PublishedDepthSlot` is cleared as a unit (SRV reference released once); the resolve falls back to the nodepth permutation until a new publication exists — never binds a removed-device SRV.
4. **Release resources safely:** owned COM references are released (`Release` on removed-device objects is safe; other method calls may fail and are treated as no-ops with a logged counter).
5. **Permit clean reinitialization:** the next `on_device_created` registers a **new** `DeviceId`; no state (candidates, generations, slots, publications) carries over from the removed device. Generations of a removed `DeviceId` are never reused for the new one.

This is a new requirement, not carried behavior — and it interacts with the device identity invariant (§1.4): after re-init, the resolve's device identity changes, so any lingering publication from the old device is invalid by construction and is cleared in step 3 regardless.
---

## 5. Threading and synchronization; diagnostics

### 5.1 Cross-thread operation → synchronization mechanism

The threading facts on record: the code asserts Present is render-thread-only (taa.rs:566-570) while `MDPROBE_BUSY` exists because "OM hooks can fire on several threads" (taa.rs:995-997) — a contradiction the review flagged (REVIEW.md A3). The new design does not resolve the contradiction by assumption; it makes every cross-thread path explicit:

| Operation | Thread(s) | Mechanism | Notes |
|---|---|---|---|
| Candidate registration (`CreateTexture2D`, `CreateDSV`, `CreateSRV` observations) | Any hooked thread (engine device thread(s)) | `CandidateRegistry` mutex; COM `qi` performed under the lock (CPU-side, no GPU wait) | Short critical sections only; no D3D11 commands under the registry lock |
| OM observation + acquisition trigger | Any hooked thread (OM hooks may be multi-thread — taa.rs:995-997) | Registry mutex for lookup/insert; `CaptureManager` mutex for slot assignment; **`CopyResource` issued on the calling thread's context, outside all locks** | No thread-safety-by-contract claim is made here: per §6.1 G5a–G5d, API-call safety is not cross-thread command ordering, and the documented default is that multithread protection is **off**. Issuance from hooked threads is gated on the stage-1 serialization policy (§1.7 issuance gate). Ordering within one thread's submission sequence on one context is a confirmed per-submission-stream guarantee (G2) |
| Clear / viewport / draw / ECL observations | Any hooked thread | Observation counters: `Relaxed` atomics; phase-model records under the registry mutex | Counters need no ordering (diagnostic only) |
| Release observation | Any thread calling `Release` | Registry mutex; sets the candidate's `engine_released` soft flag | No retirement, no epoch bump, no identity change — retirement happens only by policy eviction or device teardown, and identities change only at registration of a new resource instance (§4.2) |
| Publication write (selector → `PublishedDepthSlot`) | Present thread (selector runs at Present) | Single mutex or `Arc`-swap on the whole `PublishedDepth` | Replaced as a unit; readers never see torn state (fixes taa.rs:901-918 alias group) |
| Publication read (resolve) | Present thread | Same unit read | Same-thread today; the unit swap makes it safe regardless |
| Validation enqueue (stage 6) | Present thread (or the acquiring thread, policy per stage 1) | Ring slot state machine: per-slot mutex/atomics; commands issued on the context recorded in `CaptureRecord.context_id` | Enqueue never blocks on GPU completion — that is the whole point (§1.8) |
| Validation result ingestion (stage 6) | Present thread only (single ingestion point) | `GetData` on signaled queries; ring slot reclaimed after ingestion or drop | Stale results `(generation, frame)` mismatch → dropped, never applied (§1.3) |
| Optional validation worker thread (stage 6, only if stage 1 shows it is needed) | Dedicated worker | **Must not touch the game's immediate context without the explicit serialization policy established in stage 1** (adjustment B). Default: no worker thread — Present-time ingestion suffices | Present is ~60/s; ingestion of a few queries per frame is cheap |
| HUD / external readers | HUD thread, out-of-process tools | Read-only snapshot: registry stats copied under the registry mutex, or an atomic epoch + immutable snapshot | HUD reads no candidate state directly today; that stays true |
| Device removal teardown | Thread observing the failed HRESULT | Full registry/slot retirement under locks; system marked re-initializable | New requirement (§4.3) |

**What replaces today's blocking primitives:** `MDPROBE_BUSY` (shared staging serialization) → ring slot ownership; `cap_clear` wipes → policy eviction with fresh identity at registration; `Relaxed` alias-group stores → unit publication; full-image scan while mapped → sparse sample after EVENT signal. No design element waits on the GPU inside a hooked thread.

### 5.2 Diagnostic → new-architecture equivalent

Every existing diagnostic survives with its vocabulary; each gains `candidate=<device_id>:<generation>` fields where it referenced a pointer. "Deleted" means the diagnostic observed a mechanism that no longer exists — recorded explicitly so nothing vanishes silently.

| Existing tag / diagnostic | Site | New-architecture equivalent |
|---|---|---|
| `[depthstate]` (capture-bound ↔ no-depth transitions) | taa.rs:3639 | KEEP — emitted from the publication snapshot; same edge-trigger semantics |
| `[mdbind]` (resolve bind origin, e.g. `origin=capture_full full_fresh=true`) | taa.rs (NDBIND_TICK path) | KEEP — origin becomes `PublishedDepth` provenance (candidate id + validation state + capture frame); the s74 corner case (freshness without verdict) is now structurally impossible to log |
| `[capture]` (capture issue log) | taa.rs (CAPTURE_LOGGED path) | KEEP — `CaptureManager::capture` log: src candidate id, slot id, frame, context id |
| `[capstats]` (capture slot statistics) | taa.rs | KEEP — pool statistics + slot refcounts + total bytes (§1.6 accounting) |
| `[mdsnap]` (marker snapshot census) | taa.rs (MDSNAP_TICK) | KEEP — ObservationLayer census; marker mode observes the production mechanism |
| `[mdcap]` (marker capture executions) | taa.rs:904-911 (MDCAP_TICK) | KEEP — same log from the single capture path (marker no longer captures differently) |
| `[mdcapall]` (registry full / draining) | taa.rs:1729-1741 | KEEP — registry retire-and-replace log (drain-by-wipe vocabulary retired, event preserved) |
| `[mdprobe]` (synchronous probe results) | taa.rs (MDPROBE_* path) | REPLACED — `[mdverdict]`-class async validation results (stage 6): same fields (distinct, off-mode, sampled) + candidate id + validated capture frame. In stages 2–5 (validation absent) the tag is not emitted; the absence is itself logged once per run (`validation: disabled by migration stage`) so "probe stopped" is never mistaken for "probe found nothing" |
| `[mdverdict]` (verdict transitions) | taa.rs (MDVERDICT_TICK) | KEEP — `ValidationState` transitions per candidate |
| `[mdpres]` (present-time readback census) | taa.rs (MDPRES_USED) | KEEP — result-ingestion census at Present (stage 6) |
| `[dgate]` (depth gate decisions / skips) | taa.rs (DGATE_SKIP_LOGGED, DEPTH_REFUSE_LOGGED) | KEEP — selector rejection log: why each candidate was not chosen (validation status, shape, freshness) |
| `[depthcand]` (candidate registry observations) | taa.rs:1057 consumer | KEEP — registry membership log with candidate ids |
| `[snap]` (snapshot events) | taa.rs (SNAP_LOGGED) | KEEP — observation events |
| `[rb]` (staging readback lines, e.g. "staging texture ... fmt=44") | taa.rs (11 sites) | REPLACED — staging-ring lifecycle log (stage 6); the F13-era "log stops at [rb]" crash signature is guarded by owned refs + `region_readable` |
| `[rawdepth]` (raw per-candidate probe report) | taa.rs:1057 comment region | REPLACED — registry dump diagnostic: every candidate with its state, replacing the "raw probe reports every candidate" mechanism (the guess-vs-measurement rationale, taa.rs:726-730, is preserved by the registry itself) |
| Reshade `SELECTED depth <ptr> WxH origfmt=… draws=… verts=…` milestone | reshade_depth.rs (run) | KEPT **for the migration period only** as `[reshade-tracker]` comparison diagnostic (tracker stats are retained inputs, adjustment D); deleted with the tracker's authority at stage 7 — a diagnostic of a removed mechanism cannot outlive it, and this deletion is authorized here explicitly |
| HUD: depth source, resolve count, back size, frame-time graph | hud.rs:1578-1580, 1702 | KEEP — sourced from `PublishedDepth` + Presentation counters; new rows: slot pool bytes, candidate count, validation states |
| Crash log (`FC3_TAA_CRASHLOG`) | crashlog.rs | KEEP unchanged — the depth system emits milestones through the same facade |

**New diagnostics required by K3** (the four correctness notions; each bound to its §1.3.1 measurement contract), each an independent counter + log field, never merged:

| Notion | Contract | Diagnostic |
|---|---|---|
| Source correctness | S (stagingA statistics) | `[vsrc]` — validation outcome per capture (valid/invalid/pending), with distinct/off-mode values |
| Capture correctness | C (stagingA vs stagingB sampled equality) | `[vcap]` — sampled equality result per capture; equality is sampled, not exhaustive (stated limitation) |
| Capture integrity/lifetime | I (published-slot fingerprint re-check at Present) | `[vslot]` — fingerprint match/mismatch per published frame (the F10 check: does the slot still hold what it held at capture?) |
| Resolve sampling correctness | R (marker-mode GPU sampling pass) | `[vsample]` — marker-gated, every-N-frames sampled-value comparison through the recorded production sampling configuration; every line carries its equivalence class (full / sampling-configuration) |

---
---

## 6. Confirmed D3D11 guarantees vs. assumptions needing runtime verification

The spec may only rely on the first list. The second list is the stage-1 investigation agenda (adjustment B) — each item maps to the hook or experiment that answers it.

### 6.1 Confirmed guarantees (documented D3D11 semantics — safe to build on)

| # | Guarantee | Used by |
|---|---|---|
| G1 | COM reference counting: an interface returned by `QueryInterface` is owned by the caller; the object stays alive while any reference is held. | Owned refs in `Candidate.resource`, slots, `PublishedDepth.srv` (§4.2) |
| G2 | Commands issued to the **same** context execute in issue order. | Capture copy precedes subsequent engine work *on that context*; validation copy follows the capture copy on the same context (§1.8) |
| G3 | An `ID3D11Query` EVENT signals when all preceding commands on its context have completed. | Validation completion detection (§1.8) — **within one context only** |
| G4 | `Map(D3D11_MAP_READ)` on a staging texture synchronizes with the GPU and blocks until prior copies complete. | The current stutter mechanism (F6/F8) — and why the new design never maps on a hooked thread |
| G5a | `ID3D11Device` management/creation calls are thread-safe (documented D3D11 multithreading semantics). | `DeviceRegistry` |
| G5b | `ID3D11Multithread` — obtained via `QueryInterface` from the immediate device context — exposes `GetMultithreadProtected()`/`SetMultithreadProtected()`/`Enter`/`Leave`. Per Microsoft's documentation (ID3D11Multithread, d3d11_4.h): *"By default, multithread protection is turned off"* and *"By default in D3D11, applications can only use one thread with the immediate context at a time."* `GetMultithreadProtected()` reports the current state (true if protection is on, false otherwise); it does not establish a default. With protection on, the runtime serializes concurrent immediate-context calls (call safety — no state corruption); with it off, the application must serialize. | Stage 1 queries the actual state (V9). **FALSE is an entirely plausible, expected observation** — see the V9 branch consequences |
| G5c | **API-call safety is not command ordering.** Even with protection enabled, the relative ordering of commands submitted to the same immediate context *from different threads* is not defined by the API, and protection prevents *simultaneous* calls without making an arbitrary sequence of engine operations atomic; ordering guarantees hold within a single thread's submission sequence on one context (G2 applies per submission stream). The fact that our OM hook executes on a particular thread proves nothing about exclusivity: another thread may be issuing commands through the same immediate context concurrently. The documented default contract is single-thread immediate-context use; whether FC3 honors it, enables protection, or serializes on its own is exactly what V3/V10 must measure. | Acquisition issuance gate (§1.7): multi-thread issuance requires stage-1 evidence (V3/V10), not this guarantee |
| G5d | Deferred contexts are single-owner: one thread creates, uses, and finalizes them; their command lists execute only when flushed onto another context (e.g., via `ExecuteCommandList`). They are not thread-safe for concurrent use. | V2 census (does the engine use deferred contexts at all — thunks.rs:1303) |
| G6 | `CopyResource` GPU→GPU between compatible textures is a full copy; the destination retains content until overwritten. | Slot semantics, budgeting (§1.6) |
| G7 | A D24S8 resource read through a TYPELESS SRV yields depth as float (ReShade's established technique). | Typeless-view helpers (§4.3; reshade_depth.rs:146/417 machinery) |

### 6.2 Assumptions requiring runtime verification (stage-1 agenda)

| # | Assumption | Why it matters | How it gets verified |
|---|---|---|---|
| V1 | The context on which OM hooks fire **is** the context the engine submits scene work to (and the resolve's context). | G2/G3 only give ordering within one context; if acquisition copies on a different context than the engine's, capture-vs-clear ordering is unestablished (REVIEW.md A2) | Census via `thunk_get_imm_ctx` (thunks.rs:1281) + context identity logging in the OM thunk; compare context pointers across hook sites |
| V2 | The engine never creates or uses deferred contexts for depth work. | Deferred contexts would split command streams (adjustment B) | `thunk_create_deferred` (thunks.rs:1303) census — count and identity over a run |
| V3 | OM hooks actually fire on multiple threads (the claim behind `MDPROBE_BUSY`, taa.rs:995-997) vs. the single-render-thread assertion (taa.rs:566-570). | Determines whether registry locks are on a hot contention path and whether Present-time ingestion sees all captures | Thread-id census in the OM thunk + observation layer |
| V4 | What overwrites a capture slot after capture (the F10/s75-s76 failure: byte-identical at capture, ≥1.0 at resolve). | K3's capture-integrity notion; decides whether `[vslot]` re-verification needs a guard or a re-copy strategy | Instrumented run comparing slot bytes at capture vs. resolve (requires the game running — ask the user; do not launch) |
| V5 | How many D3D11 devices exist in a run, and whether depth resources are ever used cross-device. | `DeviceRegistry` scoping (adjustment C); REVIEW.md A4 | Device-creation census via `on_device_created` (hooks.rs:338/342-346) + device-id tagging on candidate registration |
| V6 | `GetData` polling of EVENT queries from the Present thread is cheap enough at ~60 Hz with a small ring. | Validates the no-worker-thread default (§5.1) | Stage-6 implementation + frame-time A/B |
| V7 | The 640x360 half-res field's staleness boundary across scene transitions (F3: never cleared). | K2 fallback safety: a stale field can mislead reprojection | Observation census: field content hash across transitions |
| V8 | Immediate-context submissions from a hooked thread are ordered relative to the engine's own submissions on that context (G5c covers call safety, not ordering). | Acquisition copy must land after the scene draws it copies, before the next clear | Same census as V1: correlate hook-thread submissions with context state markers |
| V9 | The game's immediate-context multithread-protection state. The documented default is **off** (G5b), so FALSE must be treated as an entirely plausible, expected observation. **Branch consequences:** if FALSE — establish whether FC3 itself serializes immediate-context calls (its documented default contract is one thread at a time), and whether our hook can safely issue its extra command at that point; if TRUE — protection prevents simultaneous calls but does not make an arbitrary sequence of engine operations atomic, so the actual command ordering must still be established. Under either branch: our OM hook running on a given thread does not prove another thread is not issuing commands through the same immediate context. | Stage-1 prerequisite for any multi-thread issuance | `GetMultithreadProtected()` via QI from the game's immediate context at creation (read-only), combined with the E3 thread census |
| V10 | Which threads issue immediate-context methods *generally* — not merely which enter OM hooks — and whether their command batches interleave in a way that preserves the capture-vs-clear ordering the current implementation relies on. Inconclusive is an expected possible outcome (the engine's primary submission path bypasses all hooks, F7), not a failure of the experiment | The issuance gate (§1.7): acquisition may issue from hooked threads only with V3/V9/V10 evidence establishing serialization; an inconclusive V10 keeps the gate in force | Thread-id + context-pointer census across all hooked context entry points (same run as E1/E3); compare against the phase evidence of s73/s74 |
| V11 | Documented getter-API coverage and policy coverage for the **complete** state set that can affect the Contract R diagnostic draw: IA (topology/layout/VS/VB), HS/GS/DS (unbinding), RS state, viewport/scissor, PS + CB/SRV/samplers, OM RT/DSV, blend, depth-stencil, stream output (nulling), predication (`GetPredication`/`SetPredication` capture-and-restore), UAVs (policy-B proof that the diagnostic PS declares no UAV outputs). Every category takes policy A (capture/set/restore) or policy B (prove no effect); neither → skip R (§1.3.1 Contract R item 6) | R enablement: R stays disabled until every category's policy is established | Static check against the target SDK's `d3d11.h` + a compile probe in stage 1 — no game run required |

**Rule:** no stage of the migration may depend on an unverified V-item except stage 1 itself (whose deliverable is the verification) and stage 6 (whose design is contingent on V1/V2/V3/V6/V9 results). Stage 4 is permitted before the experiments **only if** it preserves the experimentally proven issuance point unchanged (§7, §12).

---

## 7. Migration strategy — stages 0–7

Order per the approved plan. (The review's three-stage proposal subsumes into this: review stage 1 → stage 2 here; review stage 2 → stage 4; review stage 3 → stage 5.) Every stage is gated by the config-switch pattern (shared-section flags, `cfg.rs`), sits on a git checkpoint, and is revertible independently.

| Stage | Work | Objective | Acceptance (A/B against stage-0 reference) |
|---|---|---|---|
| **0** | Freeze existing behavior and diagnostics: record `[dgate]`/`[mdsnap]`/`[capstats]`/`[mdbind]` outputs, HUD frame-time profile, SHOWDEPTH views on a standard scene via `tools/fc3_ctl.py`. | Reliable reference | Reference artifacts committed under `evidence/` |
| **1** | Device/context ownership + investigation: `DeviceRegistry` skeleton; V1/V2/V3/V5/V9/V10 censuses via existing thunk hooks plus a read-only `ID3D11Multithread::GetMultithreadProtected()` query at device creation, and the V11 getter-coverage static check (no behavior change). | Remove fundamental D3D11 assumptions **before** designing synchronization or permitting multi-thread issuance | Investigation report answers V1/V2/V3/V5/V9/V10 and V11; zero frame-time delta vs reference |
| **2** | Remove synchronous production readbacks: delete `depth_verdict` periodic re-probe, render-thread `readback_stats`, `STAGING_TEX`, `PROBE_ATTEMPT`/`MDPROBE_*`; selection keeps using existing rank/freshness mechanisms minus probes. Validation absent (logged once per run as disabled). | Eliminate the measured stutter (F8) without replacing validation | No ~200 ms spike signature in the frame-time profile; capture behavior unchanged (F5 preserved: `origin=capture_full full_fresh=true` cadence matches reference) |
| **3** | Candidate identities and ownership: `CandidateId`, registry with owned refs + generation epochs, Release-hook recorded as soft state (never triggers retirement), `cap_clear` deleted, view maps owned. | Fix lifetime and pointer-reuse problems (REVIEW.md A1/A6) | No stale-verdict inheritance observable in `[depthcand]`/registry dumps; no new crash classes (F13 watchlist) |
| **4** | Unify acquisition: single `CaptureManager` path (async GPU-to-GPU at OM unbind, `RESOLVE_OM_ACTIVE` guard carried); marker divergence deleted; tracker backup copy deleted; slots → budgeted pool. | One capture mechanism for normal and diagnostic operation | Marker view still live; `[capture]`/`[capstats]` statistics equivalent to reference; slot bytes within budget |
| **5** | Deterministic selection + new publication boundary: `DepthSelector` (§1.5, K2-aware), `PublishedDepthSlot` (own boundary, not `publish_depth_source`), resolve consumer adapted (`bind_resolve_srvs`, `fresh_capture_srv` replacement), `DEPTH_MODE` → policy enum. | One authority for choosing depth | A/B: published candidate matches reference behavior on the standard scene; K2 corner cases (cleared full-res vs stale half-res) behave per §1.5; frame-time no worse |
| **6** | Asynchronous validation: staging ring + EVENT queries on the stage-1-verified context policy, Present-time ingestion, sparse-sample stats, stale-result dropping, K3 diagnostics (`[vsrc]`/`[vcap]`/`[vslot]`/`[vsample]`). Contract R enabled only after its CB snapshot ordering contract (all four conditions, §1.3.1 item 1), complete per-category draw-pipeline isolation (item 6 policies A/B), and V11 confirmation are all in place (§1.3.1). V4 investigated with user-run instrumentation. | Validate individual captured images without blocking | Zero blocking ops on hooked threads (frame-time proof); validation results attributed by (generation, capture frame); K3 counters independent; R results carry equivalence classes; **no full-equivalence result is emitted unless the §1.7 issuance gate has established the CB snapshot's non-interleaving condition** |
| **7** | Retire legacy: delete `DEPTH_VERDICT`, `CAPTURE_GOOD_RANK`, `CAP_WRITTEN_FRAME`, `CAPTURED`, dead `DEPTH_MODE==1` branch, `publish_depth_source`, tracker selection authority + `SELECTED` milestone (explicitly authorized, §5.2), old statics. | Remove obsolete infrastructure | Full test suite green; `git diff` scoped to depth system; all retained diagnostics still emitted |

**Stage dependencies.** The plan structure is unchanged; the corrected threading and ownership contracts add these dependencies:

- Stage 1's censuses (V1/V2/V3/V5/V9/V10) gate **stage 6 entirely** (async validation design is contingent on context identity, protection state, and issuance threads) and gate any *redesign* of the issuance point.
- Stage 4 is safe before the experiments **only if** it preserves the current issuance point unchanged: same OM hook, same context (`this`), same enqueue-before-original ordering (thunks.rs:539-591), same thread behavior. Unifying the mechanism is not a threading change; moving issuance would be, and is blocked.
- Stage 3's owned-reference pinning (CaptureRecord source refs, §4.2) requires no runtime evidence — it is a COM-lifetime change only.
- Stage 2 removes existing command issuance (the synchronous probes); it cannot introduce a new threading assumption.
- Stage 5 is CPU-side selection/publication; the device identity invariant (§1.4) is enforced statically within the registry.

**A/B protocol per stage** (unchanged from the review, §7): both builds against the same scene via the same automation; compare log vocabulary outputs, HUD frame-time profile, marker view; bisect regressions with `FC3_TAA_NOHOOKS=1`; revert to the stage checkpoint rather than forcing a pass.

**Switch mechanics:** during stages 1–6 the legacy path remains fully functional; the new path runs beside it under the config switch, publishing only to its own boundary. The resolve consumer binds legacy or new publication according to the switch — one consumer, two sources, deliberately. At stage 7 the switch and the legacy path are deleted together.

---

## 8. Unresolved items (recorded per the stop rule)

1. **V4 — the s75/s76 slot-overwrite mechanism** (F10): static analysis cannot identify what rewrites a capture slot after capture. Needs a user-run instrumented session; per the goal's stop rule this is an ask-the-user item, not a launch-it item.
2. **Deferred-context usage** (V2): `thunk_create_deferred` exists (thunks.rs:1303) but no evidence in source or logs shows whether FC3 uses deferred contexts for depth work. Stage-1 census answers it.
3. **Cross-device depth binds in practice** (V5): multi-device creation is established (hooks.rs:342-346); whether depth resources ever cross devices is unobserved.
4. **OM-hook threading reality** (V3): the codebase contains two contradictory assertions (taa.rs:566-570 vs 995-997); which holds is a census question, and the registry-lock design in §5.1 is deliberately conservative until answered.
5. **The observability gap itself** (REVIEW.md §6.2): full-res scene depth is never observed written at any hooked moment at steady framerate (F2/F7). No stage of this migration closes that gap; the proven live sources remain the async-unbind capture (F5) and the 640x360 field (F3, with V7's staleness caveat).

---


---

## 10. Remaining unknowns (not resolvable by static analysis)

Evidence-class discipline: claims are marked **[G]** documented D3D11 guarantee (§6.1), **[S]** source-code fact (file:line), **[E]** existing experimental finding (F-numbers from REVIEW.md), or **[H]** unverified hypothesis (V-numbers, §6.2). No runtime evidence is invented; no experiment has been run.

1. **V1/V8 — context identity and submission ordering:** whether the OM-hook context is the engine's scene-submission context, and whether hooked-thread submissions interleave safely with the engine's on that context. **[H]**
2. **V2 — deferred contexts:** whether the engine creates/uses deferred contexts for depth work (`thunk_create_deferred` exists, thunks.rs:1303; usage unobserved). **[H]**
3. **V3/V10 — OM hook threading reality:** the codebase asserts both single-render-thread (taa.rs:566-570) and multi-thread OM hooks (taa.rs:995-997). Which holds, and what the interleaving looks like. **[H]**
4. **V9 — multithread protection state** of the game's device. **[H]** — queryable, not yet queried.
5. **V4 — the s75/s76 slot-overwrite mechanism** (F10 [E]: byte-identical at capture, ≥1.0 at resolve): what rewrites a published slot afterward is unidentified. **[H]**
6. **E2 tension — unbind phase:** taa.rs:1276-1285 [S] says the unbind moment reads post-clear in the merged build; F5 [E] says the async unbind capture preserved written depth. Unresolved which phase the proven capture reads.
7. **V7 — 640x360 staleness boundary:** how far back the never-cleared half-res field's contents can predate the current scene. **[H]**
8. **V5 — cross-device depth binds:** multi-device creation is established [S] (hooks.rs:342-346); whether depth resources ever cross devices is unobserved. **[H]**
9. **The observability gap** (F2/F7 [E]): full-res scene depth is never observed written at any hooked moment at steady framerate. No design stage closes it.
10. **Immediate-context serialization is not provable from within the proxy:** the engine's primary submission path bypasses all hooks (F7), so E3 can at best classify its result as conclusive-or-inconclusive; the inconclusive branch keeps the issuance gate (§1.7) in force permanently until new evidence exists.
11. **Policy and getter coverage for Contract R's complete draw-affecting state set:** whether the target SDK provides documented getters for every policy-A category (shader bindings incl. HS/GS/DS, stream output, predication via `GetPredication`/`SetPredication`, samplers, viewport/scissor, blend/DS state in particular), and whether the policy-B proof for UAVs (diagnostic PS declares no UAV outputs) holds as stated. Fail-closed until confirmed (V11, §6.2); statically checkable, not yet checked. **[S]**

## 11. Experiments required to resolve them

All experiments require the game running. Per the standing constraint, **each is a user-run item — nothing here is launched or executed by the author.**

| # | Experiment | Resolves | Design |
|---|---|---|---|
| E1 | Context identity census | V1, V8 | Log context pointer at every OM thunk entry + `GetImmediateContext` observation (thunks.rs:1281 hook exists); correlate hook context vs resolve context vs scene-submission markers |
| E2 | Unbind-phase resolution | tension 6 | Re-run the s73/s74 capture configuration with capture-vs-readback phase markers; determine which GPU-timeline phase the proven async capture actually samples |
| E3 | Protection state + issuance-thread census + FC3 serialization | V3, V9, V10 | Three distinct measurements, each separately reported. **(a)** `GetMultithreadProtected()` via QI from the immediate context — documented default is **off**, so FALSE is an expected observation, not an anomaly; record the actual value. **(b)** Thread-id census of threads *entering OM hooks* — necessary but not sufficient: other threads may issue draws/copies/method calls without entering any OM hook. **(c)** Census of threads issuing immediate-context methods *generally*, across all hooked context entry points (draw, copy, clear, dispatch, OM) — and acknowledge the engine's primary submission path bypasses all hooks (F7), so (c) is necessarily partial evidence. Serialization is established **only if** (c) shows a single issuing thread across every observable entry point *and* the unhooked gap is bridged by other evidence; otherwise the result is classified **inconclusive** and the §1.7 issuance gate stays in force. Absence of concurrent OM-hook execution is never treated as proof of immediate-context exclusivity. Under a TRUE reading of (a), the actual command ordering must still be measured: protection prevents simultaneous calls, it does not make an arbitrary sequence of engine operations atomic |
| E4 | Source-change observability | blocker 5 / `source_update_frame` | Census `ClearDepthStencilView` (thunk exists, thunks.rs:1133) against registered candidates + periodic content fingerprints of the 640x360 field across scene transitions; determines whether any hook-visible signal of source updates exists |
| E5 | Slot-overwrite mechanism | V4 | Instrumented run: fingerprint the published slot at capture and at resolve (contract I machinery, manually driven); identify the writer if mismatch reproduces |
| E6 | Deferred-context census | V2 | Count/identity log from `thunk_create_deferred` (thunks.rs:1303) over a full run |
| E7 | Half-res staleness boundary | V7 | Content-hash timeline of the 640x360 field across loads/transitions (subset of E4) |

## 12. Stage-safety statement

**Safe to implement before any runtime experiment:**

- **Stage 0** (freeze reference) — measurement only.
- **Stage 2** (remove synchronous production readbacks) — *removes* command issuance from hooked threads; introduces no new threading assumption. Its acceptance (stutter gone, capture behavior unchanged) is measurable against the frozen reference.
- **Stage 3** (candidate identities and ownership) — COM-lifetime and identity mechanics only (owned refs, generations, Release-as-soft-state, in-flight pinning). No new command issuance, no ordering dependence.
- **Stage 5** (deterministic selection + new publication boundary) — CPU-side selection and unit publication; device-identity filtering is static within the registry.

**Safe only with the preservation condition:**

- **Stage 4** (unify acquisition) — permitted before experiments **iff** it preserves the proven issuance point exactly: same OM hook, same context, same enqueue-before-original ordering (thunks.rs:539-591), same thread behavior, `RESOLVE_OM_ACTIVE` guard intact. Any movement of issuance to another thread/context is blocked pending E1/E3.

**Blocked until the experiments report:**

- **Stage 6** (asynchronous validation) — design contingent on V1/V2/V3/V6/V9; contracts S/C/I/R enqueue on a context whose identity and ordering guarantees are exactly what stage 1 must measure.
- Any acquisition-issuance redesign, any cross-device publication mechanism.

**Stage 7** (retire legacy) follows stage 6 acceptance as before; its only experiment dependency is the authorized deletion of the tracker `SELECTED` diagnostic (§5.2).

**Per-stage implementation readiness.**

| Stage | Readiness | Condition |
|---|---|---|
| 0 | **Ready** | Measurement only; no dependencies |
| 2 | **Ready** | Removes synchronous production issuance; introduces no new threading assumption; acceptance measurable against the frozen reference |
| 3 | **Ready** | §4.2 ownership/release transitions fully specified, including the no-validation stages where a published capture may remain live indefinitely |
| 4 | **Ready only with the preservation condition** | Issuance point preserved exactly (same OM hook, context, enqueue-before-original ordering, thread behavior, `RESOLVE_OM_ACTIVE` guard); the §1.7 issuance gate applies; an inconclusive E3/V10 result does **not** relax the gate |
| 5 | **Ready** | CPU-side selection and unit publication; device identity re-derived per Present (§1.4) |
| 6 | **Not ready** | Gated on E1/E3/E6 and V11; contracts S/C carry sampled-evidence qualifications; contract R requires its CB snapshot ordering contract (all four conditions incl. the §1.7 non-interleaving gate), complete per-category draw-pipeline isolation (item 6 policies A/B), and V11 confirmation before it may be enabled (§1.3.1); acceptance includes exact-byte budget enforcement against the 80 MiB ceiling (§1.6) and the no-full-equivalence-unless-gated rule |
| 7 | **Follows stage-6 acceptance** | Authorized deletion of the tracker `SELECTED` diagnostic |

*End of specification. Implementation authorization is a separate decision; this document is the map, not the permission.*