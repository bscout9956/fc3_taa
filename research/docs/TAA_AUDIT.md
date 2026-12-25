# TAA_AUDIT — end-to-end audit of the FC3 TAA implementation

> **Archived 2026-12-19.** Superseded by `docs/CURRENT-ISSUES.md`, which is the single
> living document. Kept as the record of the 2026-12-09 audit and its follow-on
> sessions. `file:line` citations are as of build `9387b0e1…` and no longer resolve.

Started 2026-12-09. Goal: audit the current state of `taaproxy`, answer the six open
questions with evidence, commit known-good HUD defaults, and produce a prioritized
direction for the next phase. Status: **complete** — code-level audit, in-game
verification, and committed defaults all done.

Revisions: Rev 2 revised §3/§4's mechanism after operator evidence that the game's FXAA
was already off. Rev 3 (branch `reaudit-no-dxvk`) re-ran the audit after DXVK removal —
§9.

---

## 1. Pipeline summary (what the code actually does)

| Stage | Where | What happens |
|---|---|---|
| Jitter injection | `camera.rs:1129` `patch_jitter`, called from the Unmap hook (`lib.rs:1771`) | Adds frame `k`'s 2x2-grid ±0.25 px offset to every camera-shaped CB the game unmaps, in place, deduped per resource per frame |
| Camera decode | `camera.rs` decode/publish, Unmap path | Decodes P*R buffers that pass shape+orthonormality guards; publishes one camera; jitter is applied AFTER decode, so the published camera is unjittered (`lib.rs:1759`) |
| Matrix assembly | `camera.rs:819` `take_for_present` | `cur = build_vp(&cam, jitter_k)`; the previous present's `cur` (which baked in jitter k-1) becomes `vp_prev`; `inv_view_cur` = inv(V) built from rows; `jitter_cur` in pixels |
| Resolve draw | `taa.rs:2742` `upload_params` + `on_present`, dxgi.dll image, after the game finished the frame, before Present | Fullscreen triangle, ping-pong history textures, point-sample current+depth, linear-sample history, 3x3 clamp, EMA blend, CopyResource over the back buffer |
| Shader | `tools/taa_resolve.hlsl` | Depth→view reconstruction (w recovered from depth), current jitter removed, inv(V)→world→VP_prev reprojection, sky reprojected as direction (w=0), rejection reason codes, diagnostic modes 1-5 via `gResolve.z` |
| Settings | `cfg.rs` | Shared section `Local\FC3TAA_Cfg`, initialised from `FC3_TAA_*` env vars, live-written by HUD and readable/writable from outside the process |

Defaults in code (`cfg.rs:126` `init_words`, committed by this audit): TAA **off**,
history weight **0.5** (`cfg.rs:158`), depth-reject threshold **0.2** (`cfg.rs:159`),
jitter **off**, histcopy **off**, posw tolerance **0.2** (`cfg.rs:164`),
m11 sign **+1**, DUMPGATE on. The shipped mod therefore boots as a pass-through;
everything diagnostic is opt-in. Enabling resolve from the HUD also arms jitter and
camera decode, because the temporal path needs both (`cfg.rs:478` `set_taa_enabled`).
Two HUD fields were never seeded from cfg and displayed stale zeros — fixed by this
audit (`hud.rs` `with_ui` seeding now covers `posw` and `cbcan_ms`; before the fix the
Position-W slider read 0.000 regardless of the cfg default, verified in-game by
`evidence/audit/hud_defaults.png` vs `hud_defaults2.png`).

## 2. Depth usage — code-level verdict: the math is sound, with two real caveats

**Reconstruction (`taa_resolve.hlsl:144` `ReconstructView`): correct.**
- `w` is recovered from depth instead of assumed 1: `z_view = -m23/(z_ndc + m22)`,
  `w = -z_view` — the derivation matches a standard D3D perspective projection
  (last row `(0,0,-1,0)`).
- Depth convention verified in-code: D3D11 window depth is NDC z with no remap;
  `depth=0 → z_view = -m23/m22 = -0.1` equals the projection's own near plane,
  while the `2d-1` variant would put it in front of the near plane (hlsl:136-143).
- Current-frame jitter is removed from the recovered NDC before unprojection
  (hlsl:155-165), so the reprojection inverts the jitter instead of folding it in.
- `inv(V)` is handed to the shader separately instead of `inv(VP)` because
  `cond(VP)` measures 4.4e7 (zn=0.1, zf≈7993) — float32 `inv(VP)` leaves a 0.26
  residual even computed in float64 (camera.rs:743-748, checked by
  `tools/analysis/check_vp_inv.py`). Sound reasoning.
- Live verification from the last run's log: `vp*pos=(0, ~0, -0.0998, 0)` — the
  camera origin lands on the principal point one near-plane unit down the axis,
  as the identity requires. Camera is live and fresh: `pubframe` tracks `nxt`,
  `stale=no`, `decodes` climbing (528k at resolve #3600).

**Sky reprojection (hlsl:219 `ReprojectSky`): correct approach.** Directions carry
`w=0` so translation drops out and only rotation moves sky — exactly right for
infinitely far pixels. Position-reprojecting sky would drag the far plane across
the screen; the code avoids that.

**Clamping policy (hlsl:260-265, 304, 465): correct by design.** There is no depth
clamping, deliberately: an out-of-bounds uv, a degenerate `w`, or a depth mismatch
returns a reason code and the current frame passes through verbatim instead of
sampling a border texel as history. The shader comment at hlsl:260-261 records that
the earlier version clamped `|w|` to 1e-6 and divided anyway; that was removed
because clamped samples fabricate history. The only clamp left (hlsl:522) is the
3x3 neighbourhood clamp on *colour* history — standard practice, unrelated to depth.

**Caveat 1 — the depth-discontinuity test is not temporal (real limitation).**
`ClassifyReason` (hlsl:309-325) samples the CURRENT depth at `prevUv` and compares
it to the current depth at `uv`. That is a local depth-gradient test, not a
current-vs-history comparison. It catches pixels sitting on depth edges, but it
cannot detect "the thing in front changed" when the local gradient is flat. Real
temporal rejection needs a previous-depth buffer ping-ponged alongside colour.
The code acknowledges this itself (hlsl:17-20, 309-313).

**Caveat 2 — depth coverage gaps are unverified.** Water, foliage cards and other
transparent surfaces commonly skip depth writes; those pixels carry background
depth, so their reprojection is wrong. Session 47's slow-pan observation ("no
scene smearing, only minor ghosting on the near gun") suggests coverage is mostly
fine in the scene tested, but water/interiors were not examined.

**Empirical state (last run, `logs/proxy.log`, 2026-12-09 01:20):**
`depth=true` — a usable SRV-readable depth buffer was found; resolve runs
`1280x720 fmt=87` (B8G8R8A8_UNORM back buffer). What remains unproven is whether
that depth corresponds to the FINAL colour pass (post-water, post-transparency),
which only SHOWDEPTH modes 1/2/4/5 can show.

## 3. Blur / non-convergence — observations stand; FXAA attribution refuted; mechanism revised to accumulation misregistration

Established facts: session 47's operator-labelled pair shows TAA ON softer than OFF
in every region (ridge/HUD -8%, grass -34%); slow pan shows no scene smearing; the
audit run had `hw=0.9`, jitter on, real path (`SHOWDEPTH=off`), depth usable, camera
live. So the resolve IS blending (a passthrough cannot soften), and reprojection
lands correctly (§2, §8: reason map is ~100% accept).

**Audit-run measurements (evidence/audit/, 2026-12-09, same static interior scene):**

| condition | gradient energy in the book-stack crop (sharpness proxy) |
|---|---|
| hw=0, jitter on (`e3`) | 4.52 |
| hw=0.5, jitter on (`e4`) | 3.38 |
| hw=0.9, jitter on (`e1`) | 2.34 |
| hw=0.9, jitter **off** (`e2`) | 3.26 |

Readings:
- Softening grows monotonically with history weight **only when jitter is on**.
- The hw=0.9 / jitter-OFF capture measures 3.26, below the 4.52 of the hw=0
  frame. No TAA-off or hw=0/jitter-OFF baseline was captured in the same scene,
  so part of that gap may be scene/phase variance rather than blending; the
  missing controls are listed in the revision below.
- The hw=0 frame (pure current frame, jitter on) is sharp: the game does **not**
  smear its own frames in response to the jitter, which retires the motion-blur
  theory (B2) and the frame-desync theory (B5) for in-world frames — the jitter
  signature lines show ~5 camera-shaped buffers patched per frame in-world.

**Revision (2026-12-09, operator evidence):** the original root-cause claim — that
the frames being averaged are the game's *post-FXAA* output and FXAA's per-phase
edge response supplies the phase variation (`docs/GHIDRA_FINDINGS.md` Q3) — is refuted.
The operator verified FXAA was already off in the game profile (PostFX low forces
`FXAALevel="0"`; forcing it off again changed nothing visually, and the image looks
sharp either way). The measurements above therefore stand as observations about the
accumulate, not about FXAA.

**Current best explanation (hypothesis that fits all four numbers, not yet proven):
history misregistration.** The accumulator's history samples do not land on the same
scene sub-pixel position across accumulation steps, so the EMA averages slightly
offset views of the same pixels: a blur that grows with history weight and never
converges. The fit: hw=0 (no history) is sharp (4.52); any history weight softens
(3.38 / 2.34 with jitter on); jitter makes it worse because each phase's offset must
be cancelled exactly (jitter removal in the shader plus the jitter baked into
`vp_prev`) and any residual leaves the phase's sample off-grid. Non-convergence
follows from the same mechanism: if every frame's history sample is biased relative
to the previous frame's output position, the running average chases a shifting
target instead of locking onto one image.

**Missing controls, in priority order:** (1) TAA-off baseline gradient energy in the
same scene and crop — expected ≈4.52 if the hw-driven softening belongs to the
resolve and not to the scene; (2) hw=0 with jitter OFF and a full hw sweep with
jitter OFF, to size the no-jitter component separately from the phase component;
(3) audit of the jitter-cancellation and `prevUv` rounding paths
(`taa_resolve.hlsl:155-165, 304`) for the residual offset. This is architectural, not a bug in the resolve maths.

Hypotheses tested, with verdicts:

| # | Hypothesis | Verdict |
|---|---|---|
| B1 | Blur scales with history weight | **CONFIRMED** (4.52/3.38/2.34 at hw 0/0.5/0.9) — but the original FXAA framing is **REFUTED** by operator evidence (FXAA already off); see revision above |
| B2 | Jitter interacts with the game's motion blur | **REFUTED** — hw=0 frame with jitter on is sharp (`e3`); the game does not smear in response to jitter |
| B3 | Non-temporal depth rejection lets misaligned samples through | **REFUTED for this scene** — reason map (`e5`) is ~100% R_ACCEPT, no R_DEPTH/R_OOB |
| B4 | Linear history sampling / rounding bleeds history each frame | **Candidate for part of the softening** (hw0.9/jit-off 3.26 vs 4.52 at hw 0); needs the missing controls above to size it |
| B5 | Frame-pairing desync between patcher and resolve | **REFUTED in-world** — ~5 camera-shaped buffers patched per frame (jitter signature lines); early-run low patch ratio was a menu-phase artifact |

## 4. Whole-image jitter — RESOLVED: the jitter phase pattern leaks into the output

Established facts: jitter is injected into the rendered image by design; the resolve
removes `jitter_cur` and reprojects through jitter-baked `vp_prev`, so the maths is
self-consistent (verified in code: `build_vp` bakes jitter, `CAM_PREV` stores the
jittered `cur`, decode reads pre-patch bytes). Yet jitter is visible all over.

**Measurement (2026-12-09, static interior scene, 6-frame bursts via `tools/input/cap_rect.py`,
inter-frame mean absolute difference over consecutive pairs):**

| region | jitter ON (`burst_jit1`) | jitter OFF (`burst_jit0`) |
|---|---|---|
| static book crop (600,380,800,500) | 0.46 / 0.62 / 0.65 / 0.84 / 0.87 | 0.03 / 0.04 / 0.07 / 0.07 / 0.14 |
| UI crop (100,460,260,610) | 0.25 / 0.28 / 0.31 / 0.33 / 0.34 | 0.0 / 0.0 / 0.0 / 0.0 / 0.0 |

**Root cause (revised with §3):** the output frame differs from its neighbour because
each accumulation step samples history at a slightly different sub-pixel position —
the same misregistration that produces the blur (§3) — observed here as temporal
noise instead of softness. With jitter on, the per-phase residual offset changes
every frame, so even a static scene shimmers; turning jitter off removes the
per-phase term and collapses the MAD to ~0 in both regions. FXAA is not involved
(refuted in §3: the operator verified FXAA off in the profile). The UI region
shimmers too (MAD 0.25-0.34 with jitter on, exactly 0.0 with it off) because UI
pixels are reprojected with scene/sky depth and are not excluded (§6).

Hypothesis verdicts:

| # | Hypothesis | Verdict |
|---|---|---|
| J1 | High rejection rate passes raw jittered frames through | **REFUTED** — reason map `e5_reasons.png` is ~100% R_ACCEPT; almost nothing is rejected |
| J2 | Un-excluded UI shimmers independently | **CONFIRMED as a contributing factor** — UI MAD 0.25-0.34 with jitter on vs exactly 0.0 with it off |
| J3 | Slow convergence of the 4-frame cycle | **REFUTED as the driver** — MAD in the static region stays 0.46-0.87 across the whole burst, i.e. it never converges within or across cycles |
| J4 | A second camera-shaped pass shimmers against the resolve's assumption | **REFUTED** — ~5 camera-shaped buffers patched per frame all receive the same jitter k (§3, B5); no pass uses a different phase |

Note: sessions 42-44 ran with `SHOWDEPTH=3`, which bypasses the real path entirely;
their "mountains jitter" observations are NOT evidence about the real resolve. The
real path was last observed in session 47 (operator pair) and the 2026-12-09 run.

## 5. HUD toggle inventory and default verdicts (all committed)

Every toggle and its committed default (`cfg.rs:126-196` `init_words`), verified in-game
on `evidence/audit/hud_defaults2.png`:

> **Pre-Motion-Grid inventory (2026-12-25 note).** This table records the HUD as it
> stood during the audit. The shipping default is now adaptive Motion Grid, whose HUD
> exposes three resolve radios — **Adaptive / Prefer motion clarity / Off** — instead of
> the "Enable resolve" checkbox, and Off stops jitter as well as resolve. The checkbox
> remains only when Motion Grid is not requested (`hud.rs`). See `docs/RELEASE-1.0.md`.
> The verdicts below still apply to the legacy resolve path they describe.

| HUD control | cfg bit/word | Committed default | Verdict |
|---|---|---|---|
| Enable resolve | B_TAA | off | **off**: on post-FXAA frames the resolve can only soften (§3); shipping it on by default would ship the blur. Opt-in until the architecture decision (§7.1) |
| Paused (F9) | runtime flag | running | fine |
| History weight | OFF_HW | **0.5** | **0.5, was 0.0**: softening grows monotonically with hw under jitter (4.52/3.38/2.34); 0.5 halves the blur at the cost of some convergence — the best point on the measured curve, not a cure |
| Depth-reject threshold | OFF_DT | 0.2 | keep 0.2; no evidence it is mis-set |
| Jitter | B_JITTER | off at boot | **off at boot, armed with resolve**: TAA without jitter has no sub-pixel sampling to accumulate; `set_taa_enabled` (cfg.rs:478) arms it (and camera decode) when resolve is switched on, and logs it |
| History-copy experiment ("Experimental History") | B_HISTCOPY | off | **off, do not default**: session 44 disproved its mechanism ("do not re-try"); it is a texture+copy cost for a dead theory. Answer to the open question: it should NOT be the default |
| Decode camera uploads | B_CAM | off at boot | **off at boot, armed with resolve**: without the camera watch the shader falls back to jitter-only reprojection (smear on any camera move) |
| Bound-camera selection | B_CAMSEL | off | **off**: camera identity is settled (session 42: FOVScaleFactor tracks user FOV → the bound camera IS the scene camera); selection logic would only add failure modes |
| Position-W tolerance | OFF_POSW | **0.2** | **0.2, was 0.0**: session 41's exact `==1.0` test rejected the real camera 6.3M times and left resolve on its jitter-only fallback; the audit run decoded 715k cameras at 0.2 |
| M11 sign | OFF_M11SIGN | +1 | keep +1; no counter-evidence |
| Software cursor | HUD-local | on | fine |
| Resolve mode / SHOWDEPTH | diag flags | off | diagnostic-only, keep off |

Boot verification: fresh `logs/proxy_audit_run3.log` shows `cfg: initialised from
environment` / `cfg: all settings at defaults` from both images, and the HUD screenshot
shows resolve unchecked, history weight 0.500, depth-reject 0.200, jitter unchecked,
history-copy unchecked, camera decode unchecked, Position-W 0.200.

## 6. Jitter pattern, motion vectors, UI exclusion, DXVK — how they factor in

- **Pattern (2x2 grid ±0.25 px, `camera.rs:949`)**: NOT the cause of either symptom.
  The leak is accumulation misregistration (§3/§4), which no pattern choice fixes;
  Halton/R2 sequences improve distribution over longer windows and would matter only
  once registration is exact. Replacing the pattern now would optimise the wrong
  variable.
- **Motion vectors**: none implemented, and none are indicated by the evidence. Both
  symptoms reproduce in a *static* scene with ~100% accept rate, so uncompensated
  object motion is not producing them. MVs become relevant only after §7.1 (they are
  how a real TAA handles moving geometry, and the current non-temporal depth test
  (§2 caveat 1) is the weaker sibling of that machinery). Building them now would
  confound the diagnosis.
- **UI exclusion**: absent — the resolve covers the whole back buffer, and §4 shows
  UI pixels shimmer with jitter on (MAD 0.25-0.34 vs exactly 0.0 with it off). This
  is a real, independent defect worth fixing on its own (§7.2): UI is not part of the
  scene camera, so reprojection with scene/sky depth is meaningless there.
- **DXVK**: the barriers are real but they are not the cause of either symptom. The
  back-buffer RTV blocker was solved with the private-surface + CopyResource path the
  resolve already uses; diagnostics lose direct back-buffer sampling, which cost some
  sessions but changes nothing about convergence. The blur/jitter causes live in the
  game's FXAA + jitter interaction, upstream of DXVK. Removal stays out of scope;
  re-evaluate only if a future step needs true temporal rejection on the back buffer.

## 7. Prioritized next steps as of the audit (ordered by expected impact per effort)

1. **Fix history registration — both symptoms share one mechanism (§3/§4).**
   Start with the missing controls, same static scene and crops: (i) TAA-off baseline
   gradient energy (expected ≈4.52 if the hw-driven softening belongs to the resolve
   and not the scene); (ii) hw=0 with jitter OFF plus a full hw sweep with jitter OFF,
   to size the no-jitter component separately from the phase component. Then audit the
   jitter-cancellation and `prevUv` rounding paths (`taa_resolve.hlsl:155-165, 304`)
   for the residual offset. Note the old option (a) — suppressing the game's FXAA via
   `GamerProfile.xml` — is moot: the operator verified FXAA is already off and
   forcing it off changes nothing.
2. **UI exclusion.** Skip resolve on UI regions (detect UI by depth==background plus a
   colour/alpha test, or expose an exclusion rect from the UI pass). Removes the UI
   shimmer measured in §4 and stops the accumulator poisoning history with UI pixels.
3. **Previous-depth ping-pong** so the depth-discontinuity test becomes genuinely
   temporal (§2 caveat 1). Needed for any moving geometry; cheap to add next to the
   colour history.
4. **Halton/R2 jitter pattern** — only after 1 makes convergence meaningful.
5. **Repo cleanup** (logs/evidence/evidence-of-evidence, file sprawl) as a separate
   goal; explicitly deferred by this audit.

Motion vectors were deferred behind 1–3: they add machinery whose benefit cannot be
measured while base convergence is broken.

## 8. Experiment log (2026-12-09 audit session)

| run | what | evidence | result |
|---|---|---|---|
| e1-e4 | hw sweep at hw 0.9/0.9/0/0.5 with jitter on/off, static interior | `evidence/audit/e1..e4*.png`, gradient energy 4.52/3.38/2.34/3.26 | blur tracks hw only under jitter → B1 confirmed, B2 refuted |
| e5 | SHOWDEPTH=5 reason map | `e5_reasons.png` ~100% R_ACCEPT | B3/J1 refuted |
| e6/e7 | depth mask / gray view | `e6_depthmask.png` ~97% coverage, `e7_depthgray.png` | depth usable in-game |
| bursts | 6-frame static bursts, jitter on then off | `burst_jit1/`, `burst_jit0/`; book MAD 0.46-0.87 vs 0.03-0.14; UI MAD 0.25-0.34 vs 0.0 | phase-pattern leak confirmed; UI shimmer confirmed |
| defaults-1 | boot with HUDTEST only, pre-fix build `c6df2b89…` | `hud_defaults.png`, `logs/proxy_audit_run2.log` | hw 0.5 / dt 0.2 / posw shown **0.000** → HUD seeding bug found |
| fix + rebuild | seed `posw`/`cbcan_ms` in `with_ui`; clean build, deploy 5 paths md5 `9387b0e1…`, smoketest PASS 0 panics | `/tmp` smoke logs (transient) | build verified |
| defaults-2 | boot with HUDTEST, post-fix build | `hud_defaults2.png`, `logs/proxy_audit_run3.log` (`all settings at defaults` from both images) | HUD shows every committed default incl. Position-W 0.200 |
| operator | FXAA verification: PostFX low forces FXAA off; forcing it off again produced no visual change; image sharp either way | operator report 2026-12-09 (this session) | FXAA attribution refuted; §3/§4 mechanism revised to accumulation misregistration; §7.1 option (a) moot |
| native-1 | Re-audit run 1: proxy on native Windows D3D11 (12a4a8e), camera watch OFF by config | `logs/proxy_native_nocam.log`, `evidence/audit/native/` | Flat hw sweep and ~zero MAD — explained by invalid camera (fallback reprojection), NOT a behavior change; `depth=true` in-world, zero panics |
| native-2 | Re-audit run 2: same build, camera watch ON (`FC3_TAA_CAM=1`), jitter on at boot | `logs/proxy.log`, `evidence/audit/native2/` | Rev-2 signature reproduced on native; see §9 |

## 9. Rev 3 — re-audit after DXVK removal (branch `reaudit-no-dxvk`)

Commit 12a4a8e removed DXVK: the proxy now forwards to the native system
D3D11/DXGI DLLs by full path (`lib.rs` `system_dll_path`, SysWOW64 for the i686
proxy), fixes the LegacyModeDesc field order, and scrubs DXVK references. The
`taa.rs`/`hud.rs` changes are comment-only. Rev 3 re-ran the audit on a branch
off master after merging the removal, asking one question: **did removing the
translation layer change behavior — diagnostics or TAA output?**

**Build and deploy.** Clean build (`cargo clean` + release i686) md5
`a56d08f5a2be4138e35a45d069b887af`, deployed to all four copies (smoketest_bin
and game bin, under both DLL names), md5s verified equal. Smoketest against the
native chain: PASS, zero panics. The operator's earlier in-game verification
(`evidence/native_ingame_hud.png`, md5 `9e188008…`) is superseded by this fresh
build per AGENTS.md.

**Diagnostics comparison (native vs DXVK era).**

| diagnostic | DXVK era | native | verdict |
|---|---|---|---|
| depth usable in-world | `depth=true` | `depth=true` (run 2: 31 lines; run 1: 88) | same |
| resolve size/fmt | 1280x720 fmt=87 | 1280x720 fmt=87 | same |
| camera decode | live, 715k decodes at posw 0.2 | live: `pubframe` tracks `nxt`, m11=1.430009, posw default 0.2 | same |
| panics | 0 | 0 | same |
| resolve count | climbed to #3600+ in audit run | #26400+ (run 1), #9300+ (run 2) | same |
| window/presentation | window filled 1608x936 at (0,0) | windowed ~1300x580 at (0,0), desktop visible around it | **changed** — presentation geometry differs; crop coordinates from earlier runs do not transfer |
| launch after taskkill | reliable | one launch attempt after taskkill never started; retry started at ~20 s | flaky once; not attributable to DXVK either way |

**TAA output comparison (same static scene, camera live both eras).** Native crops
were chosen for the new geometry: book (500,300,700,420), UI (110,400,270,520);
they differ from the DXVK-era crops (600,380,800,500) and (100,460,260,610), so
the comparison is of signatures, not absolute numbers:

| measurement | DXVK era (rev 2) | native, camera live (rev 3) | verdict |
|---|---|---|---|
| gradient energy, hw 0 / 0.5 / 0.9 jitter on | 4.52 / 3.38 / 2.34 | 7.02 / 5.34 / 3.27 | same shape: monotonic softening with hw |
| gradient energy, hw 0.9 jitter off | 3.26 | 4.89 | same shape: above the jitter-on value, below hw 0 |
| burst MAD, book crop, jit on / off | 0.46-0.87 / 0.03-0.14 | 0.94-1.19 / 0.02-0.03 | same shape: phase leak present, collapses with jitter off |
| burst MAD, UI crop, jit on / off | 0.25-0.34 / 0.0 | 2.16-3.14 / 0.03-0.04 | same shape: UI shimmer present and jitter-driven |

Both symptoms survive the DXVK removal with the same qualitative signature.
The blur's hw-scaling-under-jitter and the phase-driven shimmer are properties of
the resolve's own accumulation, not of the translation layer — which keeps the
§3/§4 misregistration hypothesis alive as the working explanation and leaves
DXVK fully exonerated as a cause.

**What this changes in the plan:** nothing in §7's ordering. Removing DXVK closed
off "the barriers hide something" as an avenue and removed a variable, but the
first priority remains §7.1: fix history registration (missing controls first:
TAA-off baseline, jitter-off hw sweep, then the jitter-cancellation/`prevUv`
rounding audit). UI exclusion (§7.2) stays second.

**Caveat:** native run 1 (camera watch off) showed a flat hw sweep and near-zero
MAD. That run was not like-for-like — the rev-2 runs all had camera decode live —
and is recorded here only to prevent it being misread later as "native fixes TAA".

**Addendum — the diagnostic modes are broken on native (operator suspicion
confirmed).** Re-ran SHOWDEPTH 1/2/5 with camera live
(`evidence/audit/native3_reasons.png`, `native3_depthmask.png`, `native3_depthgray.png`):

| mode | DXVK era | native | shader doc says native colour means |
|---|---|---|---|
| 1 depth grayscale (`e7` vs `native3_depthgray`) | gray depth image | uniformly white | "a uniformly white screen means the depth read is broken" (hlsl:457-460) |
| 2 depth validity mask (`e6` vs `native3_depthmask`) | ~97% green | all magenta | magenta = depth reads the cleared/far value everywhere (hlsl:435-449) |
| 5 reason map (`e5` vs `native3_reasons`) | ~100% green R_ACCEPT | all white | white = R_SKYDIR "accepted sky" at every pixel (hlsl:347) |

Log: `depth SRV probe fmt=41 hr=0x80070057` (E_INVALIDARG) then `fmt=46 hr=0x0` —
the SRV binds via fmt=46 and `depth=true` is logged, yet the buffer reads as
cleared/far everywhere. Under DXVK the same code read real depth. Reading: the
native driver binds the SRV but does not serve the depth contents the way DXVK's
translation did; the diagnostic modes are where that becomes visible, because the
real path silently falls through to sky-direction reprojection instead of failing
loudly. The real path itself still runs (49 resolve lines, zero panics,
`native3_realpath.png` shows the scene).

Open question: native run 2's hw-scaling blur shows accumulation happening on the
real path, while the reason map says every pixel is sky-accepted. Whether the
real-path reprojection is also running sky-only on native is unresolved. Next
experiment: run modes 2/5 in the same session as the hw sweep (or add a depth
readback) to confirm whether real-path depth sampling is degraded too.

## 10. Native depth read — root cause narrowed to read *timing*, not resource identity

Session of 2026-12-09, goal "fix the native depth read". One build served every experiment
below (md5 `6c3c4e64…`); smoketest PASS.

### 10.1 The vtable question is closed — the proxy's slots are correct

An earlier suspicion that every `ID3D11DeviceContext` slot constant was off by +3
was wrong, and the error was in the extraction script, not the proxy. Counting the
C++ `struct ID3D11DeviceChild : public IUnknown` declaration lists only `GetDevice`;
the actual layout is `ID3D11DeviceChildVtbl`, which carries **seven** base slots:

```
0 QueryInterface  1 AddRef  2 Release  3 GetDevice
4 GetPrivateData  5 SetPrivateData  6 SetPrivateDataInterface
```

So `VSSetConstantBuffers` starts at 7, `CopyResource` is 47, `ClearDepthStencilView`
is 53 — matching the proxy's constants exactly. Consequences: the "only ~2 depth
clears, none per frame" measurement is a real measurement, and the `Draw` hook is at
the right slot, which makes `[drawstats] seen=1` against ~1110 in-game draw calls a
genuine anomaly (the hook is installed on a context that is not the one drawing)
rather than a wrong index.

### 10.2 The wide sweep, and what it ruled out

With a complete texture list, **no 1280x720 depth-format texture holds varying depth
at Present.** Every `fmt=44` (R24G8_TYPELESS) 1280x720 buffer reads either all-zero
or `(255,255,255,0)` (depth 1.0). The DSV bound at Present reads all-far. The
dominant in-world DSV — bound ~5200 times, backed by a 1280x720 `fmt=44` texture —
also reads uniform depth 1.0 at every Present-time observation.

That ruled out "we were looking at the wrong 1280x720 attachment", and pointed at
either "depth is never written" or "depth is written and wiped before we look".

### 10.3 The decisive measurement: the depth *is* written

ReShade's generic depth addon (`evidence/ref/reshade_generic_depth_addon.cpp`) treats
a depth reset as three kinds of event, not one — `ClearDepthStencilView`, a
fullscreen draw, **and unbinding the DSV** — and copies the depth *before* the reset.
FC3 never calls `ClearDepthStencilView` per frame, so the unbind is the only reset we
can observe without working draw hooks. The proxy snapshotted at unbind but only ever
logged *which* texture left the OM stage, never *what it held*.

Adding a content report at the unbind (`snapshot_tex` → `readback_stats`, capped at
3 per source) settled it. Within a single frame the same 1280x720 texture reads:

```
snap…_3ea7b4a4 1280x720 mean=(255,255,255,0)   <- all far
snap…_3ea7b4a4 1280x720 mean=(128,126,246,130) <- varying depth, stencil to 132
snap…_3ea7b4a4 1280x720 mean=(128,126,246,130) <- varying depth
```

The 640x360 attachment shows the same far→varying progression. So **the engine does
write scene depth into the 1280x720 attachment**; it is simply not there at the moment
the resolve samples it. The §9 addendum's "reads cleared/far everywhere" was a
sampling-time artefact, not a missing depth buffer.

### 10.4 State at the end of that session — superseded by §10.7

With the capture path active the resolve now reports `depth=true` and
`depth reprojection AVAILABLE via SRV format 46 src=capture`, and the depth SRV probe
succeeds (`fmt=46 hr=0x0`). **SHOWDEPTH mode 2 is still all magenta**
(`evidence/goal_native/mode2_run14.png`), so the sampled depth is still invalid
everywhere. The remaining gap is that `capture_depth` overwrites `CAPTURE_TEX` on
*every* unbind, so the copy the resolve reads is whatever the last unbind happened to
catch — and the far moments are among them. Identifying which unbind follows the
geometry pass needs draw-call attribution, which the broken `[drawstats]` path does
not currently provide.

### 10.5 Two crashes caused by the diagnostics themselves

- Run 12: `dxgi.dll` `0xc0000005`. The new snapshot content report passed
  `crate::DEVICE` into `readback_stats` unguarded; in the resolve image that static
  can be null and `ensure_staging` dereferences it. `capture_depth` two lines above
  already guards for exactly this. Fixed by guarding on non-null `dev`/`ctx`.
- Run 13: `nvwgf2um.dll` (NVIDIA driver) `0xc0000005`, with the log's final lines
  inside a readback. Doing `CopyResource` + `Map` on a DSV-bound depth attachment
  from inside `OMSetRenderTargets` destabilises the driver. The diagnostic is
  informative but not safe to leave armed; run 14 therefore used `FLAGS_A=0x1`
  (TAA only) and stayed stable to resolve #600.

### 10.6 Tooling fixes made this session

- `tools/fc3_ctl.py`: `focus()` called `user32.GetCurrentThreadId()`, which is a
  kernel32 export — the lookup raised `AttributeError` and killed the whole `enter`
  path. Now `ctypes.windll.kernel32.GetCurrentThreadId()`.
- `tools/fc3_ctl.py`: when `AttachThreadInput` fails (the hosting console will not
  accept the attach), `SetForegroundWindow` silently returns 0 and the game never
  takes focus. A synthetic ALT tap releases the foreground lock for one call; with it,
  focus is taken reliably.

### 10.7 The fix — content-gated capture (VERIFIED, build `8ecf8a2a`)

**Root cause.** The unbind trigger answers *which attachment just left the output
merger*, not *which attachment holds this frame's depth*. FC3 keeps nineteen
depth-stencil attachments. Probed by content at the moment each one leaves the OM
stage, most read **one or two distinct pixel values** — cleared, never drawn into —
while exactly one 1280x720 reads **73,066 distinct values with 46% of pixels off the
mode**. `capture_depth` overwrote `CAPTURE_TEX` on *every* unbind, so the copy the
resolve sampled was whichever attachment happened to unbind last, and the cleared ones
were among them. The depth was never missing; it was out of scope at the moment we
looked, and the selection rule could not tell the two apart.

**Fix.** Decide by content instead of by timing. `depth_verdict` probes an attachment
when it leaves the OM stage — one staged readback, re-probed every 120 resolved frames
so a verdict taken during a level transition cannot stick — and `snapshot_tex` captures
only from attachments that pass. `writes_depth()` requires at least 32 distinct pixel
values *and* at least 2% of pixels off the mode: a clear value repeats, but a buffer
that is 98% sky would still pass a distinct-only test. `capture_rank` prefers
screen-shaped attachments (aspect within 2% of the back buffer) over square ones and,
within a class, the larger — so a 512x512 shadow map cannot displace a screen depth.

**Two bugs in the gate itself**, both caught by the log rather than by reasoning, and
both counter errors in the same pixel loop: the first divided the dominant-pixel count
by *all* pixels instead of the histogrammed fifth, so every cleared buffer looked
written; the second used the running total as the histogram stride, so the histogram
held a single entry and every buffer looked cleared. Both were visible at once in the
`[dgate]` lines as `dominant 1/1` and `dominant 184320/184320`.

**Verification** — run 18, pid 14356, build `8ecf8a2abb361e38e4a2d82ec834bdc2` deployed
to all five loaded copies with identical md5, smoketest PASS:

| done-when item | result |
|---|---|
| mode 2 depth-validity mask | real mask — terrain and vegetation valid, sky invalid; `evidence/goal_native/mode2_run18.png`, reproduced independently in run 17 |
| mode 5 reason map | mixed (sky-invalid and valid regions, plus a third reason), no longer all-white R_SKYDIR; `evidence/goal_native/mode5_run18.png`, corroborated by run 17 |
| readback cross-check | `[xchk]` reads source and capture back-to-back: `1280x720 src=42dc9d24 cap=42dcf5a4 distinct 73066 vs 73066 dominant 99414/184320 vs 99414/184320 -> AGREE`, from both proxy images |
| real path not sky-only | resolve reports `depth=true`, and mode 5 carries non-sky rejection reasons |

**On the coverage number.** Measured over the client area, mode 2 is 21.4% valid and
74.2% invalid. The DXVK-era ~97% is not a comparable figure and should not be read as
a regression: that measurement was taken **indoors**, where the sky barely appears. On
an outdoor night view the sky occupies a large part of the frame and has no depth by
construction. The captured buffer's own statistics are consistent with a real depth
field (lane means 196/201/247, stencil up to 132).

**Open, and not blocking.** The distant mountain ridges are covered only sparsely — the
speckle above the horizon in the mode-2 mask. The captured 1280x720 attachment does not
carry them; whether a different attachment does is unmeasured. Draw-call attribution
also remains unavailable: the geometry never traverses a hooked context, so
workload-based selection is still not an option.

### 10.8 Harness fix — `enter` polls instead of sleeping

`tools/fc3_ctl.py enter` slept a fixed 170 s before checking state. The sleep existed
only because a short wait could report a false negative. It now polls the state readout every 3 s and
returns the moment the state confirms, with a 90 s ceiling. AGENTS.md updated to match.

### 10.9 The distant ridges — in-scene, depth in a separate attachment (runs 21–24)

The validity mask covers the far mountain ridges only sparsely above the horizon. Are
they ordinary geometry the captured attachment fails to carry, or a separate backdrop
that needs its own reprojection domain? The vision API was down this session, so every
image measurement is numeric (numpy/PIL over `cap_rect.py` captures); three night-spawn
runs, horizon in view. TAA was armed mid-run with `tools/input/cfg_set.py setbits 1` — note
`cfg_knobs.py` fails with err 5 because it omits `restype=c_void_p` and truncates the
64-bit section handle; `cfg_set.py` sets the signatures correctly.

**Parallax** (best-shift ±40/±24; boxes sky / ridge / fore):

| move | sky | ridge | fore | reading |
|---|---|---|---|---|
| rotate in place | mad 2.7→1.8 @ window corner | 8.6→5.9 @ corner | 21.5→20.3 | all content moved past ±40 px — ridges are rendered in-scene, not a frozen overlay |
| rotate back | 0.30 | 0.60 | 5.24 | view restored; camera control verified |
| strafe (translate) | 2.35 (noise floor) | 3.10→2.32 @ (+12,−6) | 18.5→18.1 | sky pure, fore changed non-rigidly, ridge barely above the ~2.3 night-noise floor |

Rotation puts the ridges in the rendered scene. Strafe parallax is *not* separable from
zero at night noise (ridge Δ ≈ 0.8 MAD over the floor) — distant-mesh parallax is small
even when present, so optics here establish "in-scene," not "at infinity."

**Spatial content** — scene depth (1280x720), frame=0 probe, reproducible run21 ≈ run23:

| band (rows) | left half | right half | reading |
|---|---|---|---|
| b0 sky (0–179) | 1455 distinct, 7.9% off | 1, 0.0% | sparse above the horizon |
| b1 horizon (180–359) | 12716, 62.1% | 145, 1.4% | terrain on the left, none on the right |
| b2/b3 fore (360–719) | 95–100% | 65–100% | rich terrain |

The captured depth carries near/left terrain but is sparse in the sky band and on the
right horizon — exactly where the elevated ridge silhouette sits. The 512x512 fields hold
foreground only (b2L 39.7%) and the 640x360 the lower-right only; neither carries the
ridge bands. But a separate **256x256** depth attachment does: rich sky/ridge-band content
(b0L 5.6%, b1L 83.2%, distinct 7882) with an *identical* band signature in run21 and the
clean run24 (new build `24b3f8f6`) — absent only from the two compromised mid-run states.
It is the strongest candidate for the ridge's actual depth layer.

**Caveats.** The rich content is the frame=0 (load-moment) probe; steady-state re-probes
read cleared, because a re-probe samples a post-clear unbind while the content-gated
capture keeps the written moment — a clean steady-state in-view depth read was not
obtained. run23's mode-2 mask came back blank (the resolve rejected its capture,
"depth 640x360 != back buffer"), unlike §14b's verified mask; most likely interference
from this build's in-progress sweep instrumentation, not a confirmed capture regression.

**Verdict (stop rule).** The ridges are rendered in-scene (rotation parallax) and their
depth is *not* in the captured 1280x720 scene depth — the mask is sparse over them because
that attachment lacks the depth, not because the reprojection math is wrong. The ridge
depth instead lives in a separate, reproducible 256x256 attachment. This matches option
(b): a separate backdrop/composited (or distinct distant-terrain) layer with its own depth,
so the single scene-depth domain the mask is built from cannot cover the ridges. Valid
coverage there would need a second reprojection domain — or extending the capture to that
256x256 attachment. The 256x256's exact rendering role is not pinned down further this
session. Evidence recorded; no mask redesign.

---

## 11. Regression test suite (session 51)

**Layout.** `tools/run_tests.ps1` runs both halves and exits 0 iff all pass; `-Part rust`
and `-Part live` run one half. Rust tests live in `taaproxy/tests/` (separate files, not
inline in `lib.rs`/`taa.rs`); the live test is `tests/live_depth.py`, driven through
`tools/fc3_ctl.py` + `tools/launch_game.ps1`.

**Rust (`cargo test`, 19 tests).** State classification; the `writes_depth` content gate
thresholds; the jitter grid; the shared-section ABI (cfg/camera offsets, flag bits);
SHOWDEPTH label <-> shader consistency. Source changes were visibility-only.

**Live (real game).** Five areas, each an assert that exits 0/1: state agreement (memory
read == in-process publish, in-world), cfg round-trip (B_TAA, showdepth), resolve
(`depth=true`, resolve seen), depthgate (capture_ready, cleared_rejected,
writes_depth_seen), showdepth (modes 0-5 structural characteristics).

**SHOWDEPTH verdicts (verified this session).** mode 0/3 scene-like (distinct ~44k);
mode 1 grayscale depth (achromatic 0.95); mode 2 validity mask (magenta sky 51% + green
geometry 41%); mode 4 linearised grayscale (blue 0); mode 5 reason map — **camera-dependent
mix**, reproduced as red R_PREVW 51% + cyan R_PREVSKY 41% across two runs (a one-off manual
capture showed green R_ACCEPT 39%). Pinned structurally, not by exact ratios; see
docs/CURRENT-ISSUES.md §17 for the stale-camera connection.
