# Cyclic Accumulation: Correctness Audit and Deterministic Verification

## Objective

Audit the cyclic accumulation implementation in `taaproxy/src/taa.rs` before making any architectural changes.

Deliverables:

1. Written correctness audit.
2. Temporary diagnostic instrumentation that deterministically verifies ring behavior at runtime.
3. Saved verification evidence following existing project rules.
4. Clean production build after diagnostic instrumentation is removed.

## Audit coverage

### 1. Resource hazards

- Verify ring SRVs t3–t5 are explicitly unbound before the destination ring texture is overwritten using `CopyResource`.
- Verify the destination is not still bound as an SRV.
- Check D3D11 debug-layer output for resource-binding hazards.
- Confirm draw and copy ordering on the immediate context.
- Do not introduce unnecessary CPU/GPU synchronization.

If the debug layer is unavailable, explicitly report this limitation.

### 2. Initialization and lifecycle

- Verify uninitialized ring textures are never sampled as valid history.
- Verify or introduce an explicit valid-history count, capped at three.
- Verify ring textures, SRVs, frame counters, validity state and VP history reset together on resize, format changes and resource recreation.
- Verify cyclic enable/disable transitions at runtime.
- Ensure re-enabling cyclic cannot consume stale history.

### 3. Frame/matrix correspondence

- Prove each historical texture is paired with the VP matrix from its exact source frame.
- Verify newest-first ordering and modulo arithmetic.
- Cover startup, ring wraparound and runtime toggling.
- Verify whether `vp_prev` represents the actual rendering frame rather than an advanced or subsequent frame.
- Document the verified relationship between frame IDs, texture slots and matrices.

### 4. Deterministic verification — two distinct invariants

Both matter; a correct frame counter does not prove a correct texture copy.

**Invariant A — CPU-side bookkeeping:** At resolve frame k, the ring's bookkeeping associates the newest slot with exactly frame k-1, then k-2, then k-3, newest-first. Give each source frame a monotonically increasing identity. Verify startup validity, exclusion of invalid history, ring wraparound (multiple complete wraps) and runtime toggling. Verify the frame-ID → texture-slot → VP-matrix relationship as a CPU-side invariant.

**Invariant B — GPU-side resource contents:** Prove the actual GPU resource in each slot contains the pixels from its source frame — not merely bookkeeping metadata. Verify actual ring-copy contents. Use dedicated diagnostic resources or a dedicated diagnostic test path to establish resource identity. Use asynchronous readback only within the diagnostic path.

Readback constraint: avoid requiring GPU readback of every production frame. If per-frame readback introduces stalls or changes rendering timing, it is disallowed on the production path; the dedicated diagnostic path establishes resource identity without turning the audit into a performance experiment.

### 5. Instrumentation cleanup

Instrumentation is temporary, not a permanent feature.

After verification:

- Remove diagnostic code, resources, flags and shader modifications.
- Ensure no diagnostic behavior remains in the production build.
- Preserve diagnostic evidence and the written report.

## Proof of done

All of the following must be satisfied:

1. CPU-side bookkeeping invariant passes (frame identity k-1, k-2, k-3 newest-first; startup, wraparound, lifecycle verified).
2. GPU-side resource-contents invariant passes (slot textures verified to contain their source frames' pixels).
3. The audit report exists and cites exact file:line locations.
4. Verified defects are listed separately from potential improvements.
5. Unverifiable items are explicitly marked unverified, with reasons.
6. Temporary instrumentation is removed.
7. A clean production build succeeds using `tools/build.ps1`.
8. The final single `d3d11.dll` deployment is verified.
9. Existing EMA behavior is preserved.

## Scope and constraints

- Preserve the existing EMA implementation.
- Do not change the reprojection algorithm or shader mathematics.
- No texture-array rewrite.
- No unrelated optimizations or refactoring.
- `data_win32/` and save files remain read-only.
- Use the existing build and deployment workflow.
- Close the game after each measurement, following project rules.

## Stop rule

Stop and report once the audit and deterministic tests pass.

If an item cannot be verified (including unavailable debug-layer diagnostics or inability to reach a stable in-world state), record it as unverified rather than forcing a pass.

Do not expand the task to address unrelated findings.
