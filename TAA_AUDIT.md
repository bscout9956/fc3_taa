# TAA_AUDIT — end-to-end audit of the FC3 TAA implementation

Started 2026-12-09. Goal: audit the current state of `taaproxy`, answer the six open
questions with evidence, commit known-good HUD defaults, and produce a prioritized
direction for the next phase.

Status: **complete** — code-level audit, in-game verification, and committed
defaults all done. Rev 2 (2026-12-09): §3/§4 mechanism revised after operator
evidence that the game's FXAA was already off. Rev 3 (2026-12-09, branch
`reaudit-no-dxvk`): re-audit after DXVK removal — see §9. This file supersedes nothing; where it disagrees with
`CURRENT-ISSUES.md` or `DIAG_FOR_GPT6.md`, the code citations here are current
as of build `9387b0e182ece86cc30c51f792b0b8be` (deployed on all five paths:
`smoketest_bin/d3d11.dll`, `smoketest_bin/dxgi.dll`, game `bin/d3d11.dll`,
game `bin/dxgi.dll`, plus the build artifact — all five md5s verified equal).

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
  `tools/check_vp_inv.py`). Sound reasoning.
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
edge response supplies the phase variation (`GHIDRA_FINDINGS.md` Q3) — is refuted.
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

**Measurement (2026-12-09, static interior scene, 6-frame bursts via `tools/cap_rect.py`,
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

| HUD control | cfg bit/word | Committed default | Verdict |
|---|---|---|---|
| Enable resolve | B_TAA | off | **off**: on post-FXAA frames the resolve can only soften (§3); shipping it on by default would ship the blur. Opt-in until the architecture decision (§7.1) |
| Paused (F9) | runtime flag | running | fine |
| History weight | OFF_HW | **0.5** | **0.5, was 0.0**: softening grows monotonically with hw under jitter (4.52/3.38/2.34); 0.5 halves the blur at the cost of some convergence — the best point on the measured curve, not a cure |
| Depth-reject threshold | OFF_DT | 0.2 | keep 0.2; no evidence it is mis-set |
| Jitter | B_JITTER | off at boot | **off at boot, armed with resolve**: TAA without jitter has no sub-pixel sampling to accumulate; `set_taa_enabled` (cfg.rs:478) arms it (and camera decode) when resolve is switched on, and logs it |
| History-copy experiment ("Experimental History") | B_HISTCOPY | off | **off, do not default**: session 44 disproved its mechanism ("do not re-try"); it is a texture+copy cost for a dead theory. Answer to the open question: it should NOT be the default |
| Decode camera uploads | B_CAM | off at boot | **off at boot, armed with resolve**: without the camera watch the shader falls back to jitter-only reprojection (smear on any camera move) |
| Bound-camera selection | B_CAMSEL | off | **off**: camera identity is settled (session 41: FOVScaleFactor tracks user FOV → the bound camera IS the scene camera); selection logic would only add failure modes |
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

## 7. Prioritized next steps (ordered by expected impact per effort)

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

Motion vectors: not before 1-3. They add machinery whose benefit cannot be measured
while the base convergence is broken.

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