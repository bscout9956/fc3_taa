# Unmap-path VirtualQuery optimization — investigation and design rationale

Goal: cut the ~16% CPU attributed to `region_readable()` in the `thunk_unmap` hot
path without weakening the memory-safety guarantee it exists for. Date: 2026-12-13.

## 1. The lifecycle (what the code actually does)

- `thunk_map` (`taaproxy/src/thunks.rs:157`): on a successful original `Map`,
  inserts `MapRec { data, map_type }` into `MAP_INFO`, keyed by resource address.
  Runs at 15k–80k maps/s for **all** resources. The record is what attributes the
  Unmap-time decode.
- `thunk_unmap` (`taaproxy/src/thunks.rs:403`): removes the record, reads the
  cached width `w = res_byte_width(res)`, and — **before** the original Unmap runs,
  so the mapping is still live — if `w >= camera::MIN_LEN` (624 B), verifies
  `region_readable(data, w)` over the **full cached width**, then decodes
  (`camera::note`) and jitter-patches (`camera::patch_jitter`).
- `res_byte_width` (`taaproxy/src/lib.rs:468`): caches `ByteWidth` per resource
  **address** in `RES_SIZE`, never invalidated except by cap-clear. Address reuse
  by the streaming system makes the cached width stale — this is the hazard the
  check exists for (crashdump `farcry3_d3d11.exe.13164.dmp`: cached width 6276,
  first 512 bytes committed, AV at ptr+0x200).
- `region_readable` (`taaproxy/src/lib.rs:127`): one `VirtualQuery` per region
  covering `[ptr, ptr+len)`, rejecting uncommitted / `PAGE_NOACCESS` /
  `PAGE_GUARD` / non-readable regions.
- Other `region_readable` call sites — `probe_persistent` (thunks.rs:387,
  diagnostics, every 20k Unmaps) and the two taa.rs readback probes
  (taa.rs:2668, taa.rs:2938, per resolve/histogram). **All stay untouched.** The
  taa.rs probes read the *entire* `len` (full-frame staging scan), so a
  full-range check is correct there; they are not the Unmap hot path.

## 2. What the Unmap path actually reads

The check verifies `w` bytes, but the reads it protects touch far less:

| reader | bytes read |
|---|---|
| `camera::decode` (via `note`) | floats 0..155 → 624 B (`MIN_LEN`) |
| `note` reject-path `posrow` log | floats 152..156 inclusive → up to **628 B** |
| `note` obs/head log | floats 0..7 → 32 B |
| `camera::patch_jitter` | 156 floats read (624 B), first 8 B written |
| `camera::explain` (diag only) | within the slice it is handed |

So the maximum byte the Unmap decode path ever touches is **628 bytes**
(`(POS_IDX+5)*4`, POS_IDX=152) — regardless of `w`. The check range is the
redundancy: every recorded Unmap with `w >= 624` pays a region walk over the
**whole cached width**, including multi-MB streaming buffers and stale widths,
while only 628 bytes are ever read.

## 3. Why a Map-time cache does not reduce the call count

The user question: can readability be checked once per successful mapping
instead of per Unmap? Count analysis:

- Every successful Map is eventually Unmapped exactly once (exceptions: records
  evicted by `cap_clear` or resources destroyed without Unmap — those never reach
  the Unmap check but *would* pay a Map-time check).
- Therefore a Map-time check fires **at least as often** as the Unmap check:
  count-neutral at best, a net increase for leaked maps.
- Skipping re-verification for persistent mappings (same resource+pointer across
  cycles) would require assuming VAD stability between cycles — a weakening, and
  rejected.

**Conclusion: the redundancy is in the verified range, not the check frequency.**
Per-mapping caching is documented here and deliberately not implemented; it adds
bookkeeping the goal forbids for zero count reduction. The counter (§5) will
confirm this empirically.

## 4. Proposed design (evaluated, superseded by §6 — not shipped)

1. **Narrow the Unmap verification** from `w` to `READ_LEN = 628` —
   `region_readable(data, camera::READ_LEN)` in `thunk_unmap`. Every byte the
   decode/jitter/reject-log path reads is verified committed and readable before
   any read touches it; the mapping is live (original Unmap runs after the decode).
2. **Keep slice creation in bounds.** `note()` currently builds
   `from_raw_parts(data, w)` — formally UB if `w` exceeds the real mapping. Pass
   the verified-window slice for reads while size gating/logging keeps using the
   cached `w` (a `claimed_len`-style parameter, so all `note` behavior — obs
   filter, log fields, decode — is byte-identical to today). Decide the exact
   shape at implementation; the requirement is: reads bounded by verified bytes,
   gates/logs unchanged.
3. **Fix the overflow hole** in `region_readable`/`describe_unreadable`:
   `ptr.wrapping_add(len)` wraps on i686 (ptr up to 4 GiB + len up to u32::MAX),
   making `end < ptr` and the loop return `true` for an unwalkable range. Use
   `checked_add` → reject on overflow; harden the region advance likewise.
4. **Diag-gated `VirtualQuery` counter** (total + Unmap-path), for the
   before/after measurement in §5.

Stale widths stop mattering for safety at the root: reads no longer depend on `w`
at all — `w` only gates eligibility (`w >= MIN_LEN`), and a stale `w` can no
longer produce an over-read because the verified window and the slices are
fixed-size.

### Safety implications / behavior deltas

- Guarantee preserved: no byte is read on the Unmap path unless verified
  committed + readable (MEM_COMMIT, no `PAGE_NOACCESS`/`PAGE_GUARD`, readable
  protect) at check time, with the mapping live. The crash class (stale width →
  read past commit cliff) is eliminated.
- Intended delta: a buffer whose bytes past 628 are unreadable but whose first
  628 are valid now decodes instead of being skipped. Today's full-`w` check is
  over-strict — it rejects buffers the readers never touch beyond 628 B. All
  reads stay inside verified bytes; nothing weaker.
- Diagnostic deltas only where noted in §4.2 (none if `claimed_len` is done as
  specified).
- `probe_persistent`, `taa.rs` probes, camera decode math, and jitter patching
  are untouched.

## 5. Measurement — baseline run (2026-12-13, current code + counter)

Run: `launch_game.ps1 -Measure 1 -Diag 1`, menu → in-world, ~286 s of logged
activity, closed by the user (no crash; no new `.dmp`, no WER record).
Evidence: `evidence/unmap_vq/baseline/counts.txt`.

| metric | value |
|---|---|
| Unmap-path `region_readable` checks | 9,682,915 (~34k/s avg, ~72k/s in-world) |
| VirtualQuery calls consumed by those checks | 9,683,995 |
| **avg regions walked per check** | **1.00** |
| process-wide VirtualQuery total | 9,685,115 (≈ all of it is this path) |
| stale-width skips (check failed) | ~1000+ (0.01%), two pathological resources (w=11860, w=131072) |
| cb_seen maps / unmaps | 29.3M / 29.3M, remap=0 → Map:Unmap is 1:1 |
| camera decode | 2166 `cam: decode` lines; jitter patch applied; watch active |

## 6. What the measurement decided

Both candidate optimizations are refuted by the data:

1. **Range narrowing (§4.1) — no effect.** `avg_regions_per_check = 1.00`:
   every check already walks exactly one VAD region, so verifying 628 bytes
   instead of `w` removes zero VirtualQuery calls. The multi-region-walk
   hypothesis (large/stale widths walking many regions) does not occur in
   practice — committed blocks are large enough that even w=131072 is one region.
2. **Map-time per-mapping cache (§3) — count-neutral at best.** Maps:Unmaps is
   1:1 (29.3M/29.3M, remap=0), so a check moved to Map time is paid once per
   cycle either way — and strictly *more* often in practice, because records
   evicted by `cap_clear` (cap 8192, ~29M maps churn through it constantly)
   would pay a Map-time check that today's Unmap-only check never would.
   Zero reduction, added Map-path work, added `MapRec` bookkeeping. Not shipped.

The floor: the guarantee requires verifying every camera-sized mapping's pages
before its bytes are read. One mapping = one Map = one Unmap (measured). One
verification per mapping = one VirtualQuery per cycle = ~72k/s in-world. The
~16% the profiler attributes to `region_readable` **is** that floor; no
variant reduces the call count without either weakening the guarantee
(cross-generation verdict caching, TTLs, pointer-identity reuse — all assume
page stability the API does not promise) or changing decode/jitter behavior
(tightening the eligibility gate would skip buffers `note()`/`patch_jitter`
currently process). Per the goal's stop rule: report the analysis, ship nothing
unsafe.

## 7. What was shipped

- **Overflow fix** (`region_readable`, `describe_unreadable`): `ptr + len` used
  `wrapping_add`; on i686 a high mapping pointer plus a large cached width
  wraps, `end < ptr`, the loop never runs, and the guard returned `true` for a
  range it never verified. Now `checked_add` → reject on overflow. Covered by
  `region_readable_tests` (null/zero, three overflow shapes incl. a 32-bit-only
  one, live-heap happy path); 54 tests pass on `i686-pc-windows-msvc`.
- **Measurement counters** (`VQ_CALLS` in `region_readable`, Unmap-path
  check/VQ counters, `vq:` heartbeat every 20k Unmaps under `cfg::diag()`):
  relaxed atomics, nanoseconds against a VirtualQuery's microseconds; the
  heartbeat log is diag-gated. These are what produced §5 and stay as the
  standing instrumentation for any future A/B.
- **`tools/launch_game.ps1 -Diag`**: the launcher clears inherited `FC3_TAA_*`
  env and had no unattended path to `FC3_TAA_DIAG=1`; added following the
  `-Crashlog` pattern so measurement runs are reproducible.

Not shipped: Map-time cache, range narrowing, eligibility-gate changes — each
refuted by §6, each documented here so the question is not re-litigated
without new evidence.

## 8. Status — complete

- [x] Investigation (§1–§4)
- [x] Counter + baseline run (§5)
- [x] Design decision from measurement (§6)
- [x] Overflow fix + tests (§7)
- [x] Clean build of the final code + in-game validation run
      (BUILD OK, md5 `92AAE770…`; 2016 `cam: decode` lines, jitter applied,
      no crash — `evidence/unmap_vq/validation_run.txt`)
- [x] Final report (`evidence/unmap_vq/REPORT.md`)

Outcome: the stop rule fired — no variant reduces the VirtualQuery count
without weakening the guarantee; the ~16% is the floor of one VQ per
camera-sized mapping cycle. Shipped: overflow fix + measurement counters.