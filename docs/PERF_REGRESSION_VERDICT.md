# PERF_REGRESSION_VERDICT — periodic stutters in 8c5a416..cf979a3

Date: 2026-12-14. Full evidence: `evidence/regression_hunt/` (VERDICT.md, STATIC_REVIEW.md,
three run logs, probe.patch).

**Culprit: `cf979a3`** — the `depth_verdict` probe added with `DEPTH_PROBE_SPACING = 120`
(`taaproxy/src/taa.rs:974,1003` at that commit). Every 120 frames the verdict cache for a
depth candidate goes stale and the production capture path re-probes it with a synchronous
staging readback of up to 2560x1440, stalling the render thread ~200–260 ms (plus an ~85 ms
follow-up). Measured signature: exactly 10 spike frames (>40 ms) per 600-frame window,
period ≈ 2 s, uniform across a whole in-world session — matching the reported periodic
stutters. The clean side `8c5a416` measured ~20 in-world spike frames total (sporadic,
no dgate readbacks) and felt smooth; `9e6ae4a` showed bursty scene-change hitches but no
periodic signature and no dgate machinery; `16e2b06` does not compile (calls
`note_any_texture` before it exists) and cannot run.

No fix applied — identification was the deliverable. Fix direction: rate-limit/async the
verdict probes or gate them behind the diag flags like the wide sweep (see VERDICT.md §Fix
direction, and PERFORMANCE_ANALYSIS.md §2–3 for the surrounding cost structure).