# CURRENT-ISSUES — state of the FC3 TAA mod

The living picture of the mod: what ships, what is still open, and which leads are closed.
Read this first, then `AGENTS.md` for the build/run/drive rules, then the evidence
directories named below.

Direction and priorities live in [TAA_PLAN.md](TAA_PLAN.md); the superseded [top visual issues](archive/TOP-ISSUES.md) list is archived there.
The [release doc](RELEASE.md) tracks the 1.0 target, readiness checklist and player notes; its changelog opens at 1.0.1.

**Revision history.** Earlier revisions carried a numbered session log (§1–§20) and a long
chronological blockquote of dated updates. Both are superseded and recoverable from git
(`git log -p -- docs/CURRENT-ISSUES.md`). Content that moved elsewhere: the camera buffer
layout is documented in `src/camera.rs` (old §4); the Ghidra Q1–Q4 answers are in
`archive/GHIDRA_FINDINGS.md` §5 (old §7); input automation and game-state detection are in
`archive/INPUT_INVENTORY.md` (old §13). Older narrative docs are archived in git history
(the `research/docs/` archive was removed 2026-12-26);
the two RE ground-truth references are archived at `archive/GHIDRA_FINDINGS.md` (binary RE) and
`archive/INPUT_INVENTORY.md` (input), with the facts current work still depends on distilled
into `INTERNALS.md`. Trimmed 2026-12-19; consolidated into the six-doc live set 2026-12-27.

**Scene location labels.** Corrected 2026-12-19 by the operator: the ceiling-fan trials
(`evidence/fc3_amanaki_fan_720`, and the 2026-12-19 fan reload) are **Amanaki Town**, reached
by driving there in game. The foliage trials (`evidence/fc3_foliage_1440`, including its
`amanaki-daylight/` subdirectory name, which is a mislabel) and the weapon-smearing trials
(`evidence/fc3_weapon_1440`) were done in **another outpost east of the town**, from a
different save spot, and are no longer labelled Amanaki anywhere in this doc.

## The Ubisoft Connect login gate

A launch can look like a crash while Ubisoft Connect sits on a login prompt in front of the
game. The operator's credential is in Windows Credential Manager as a generic entry named
`ubiconnect` — search for that name, not "ubisoft"/"uplay"; `cmdkey` never prints the
password. Read it from there when the prompt needs it; do not type a guess.

What cleared the gate (2026-12-13): the operator re-authenticated. What did **not** clear it
on its own: killing `UbisoftGameLauncher` / `UplayWebCore`, and launching through Steam's
`rungameid` route. `logs/proxy.log` only appears once the game reaches D3D11 init, so its
absence proves nothing about the launcher state.

**Automated clear (2026-12-27):** `tools/input/ubi_login.py` reads the `ubiconnect` credential,
forces the dialog forward, fills the password field and clicks Log In. Procedure, usage and the
traps it encodes (DPI `c_void_p(-4)`, the 40-byte `SendInput` `INPUT` struct, cursor capture)
are in `docs/OPS.md`.

## What ships now

- **One `d3d11.dll`**, native Windows D3D11/DXGI (DXVK removed 2026-12-09; the real
  `SysWOW64\dxgi.dll`'s `CreateDXGIFactory*` exports are detoured in-process by
  `dxgi_patch.rs`). A stale `dxgi.dll` in the game bin shadows the real DXGI and splits the
  hook chain — `tools/build/build.ps1` and `run_tests.ps1` remove it.
- **Resolve selection:** Motion Grid is requested by default in the game, but the default
  Halton jitter uses the fallback resolve; the Motion Grid repeat path requires Rook.
  Resolve occurs after FC3's world composite and before its HUD. `motion_grid::requested()` is on for `farcry3_d3d11.exe`
  unless Fixed Grid, static capture, or resolve-comparison is requested. `-Shipping` selects
  the legacy EMA resolve, `-FixedGrid` and `-CyclicRaw` select the two diagnostic accumulators,
  and `-MotionClarity` (HUD: **Prefer motion clarity**) keeps the depth-checked motion path
  throughout. With that option off, the mode keeps two rook cycles and averages
  four current colors against their prior-cycle phases at settled pixels when Rook makes
  the grid eligible (fixed-texel, linear light); a phase that fails the repeat check, or a moving camera, uses the
  depth-checked motion path.
- **Jitter is injected before rasterization.** The Unmap hook decodes the 896-byte camera
  buffer, then patches the x/y rows of FC3's position-relative projection before forwarding
  the Unmap; the effective displacement is `clip.xy += jitterNdc * clip.w`, with z and w
  unchanged. Halton(2,3) is the default; four ±0.25 px rook offsets are available (`FC3_TAA_JPAT`,
  HUD combo). The hook patches **each discard** of the 896-byte buffer, not once per frame —
  FC3 issues 108–109 `WRITE_DISCARD` uploads per frame to that resource, so an
  identity-keyed patch does not survive them. Jitter requires the resolve to be enabled.
- **Post-resolve sharpen (M1, 2026-12-27):** a 3×3 unsharp mask over the resolved frame,
  drawn as its own fullscreen pass (`src/shaders/taa_sharpen.hlsl`) so the ping-pong history
  stays raw — sharpening inside the resolve PS would feed the sharpened output back into
  accumulation. **Off by default** (`FC3_TAA_SHARPEN=1` arms it; HUD Anti-aliasing page, console
  `sharpen`, or shared-section bit 28; amount word 88, default 0.25, clamped 0–1). Any
  creation/bind failure falls back to the unsharpened blit. The M1 verdict kept it off
  by default. The pass runs after the fan-clip capture, which relies on the resolve's own
  SRV/CB/sampler bindings.
  **Crash fix (2026-12-28).** The proxy log ended immediately after Sharpen was enabled,
  and Windows recorded Application Error 1000 in the system `d3d11.dll` with exception
  `0xc0000005`. Both constant-buffer uploads now pass the full
  `D3D11_MAPPED_SUBRESOURCE` to `Map`. The shared hook and call signature enforce that
  type for uploads and readbacks. The clean 1440p Motion Grid + Rook build survived
  repeated Sharpen toggles, changes from 0.25 to 1.0, and a camera turn. It advanced
  360 published camera frames in a 12-second sample with Sharpen on and logged no new
  FC3 Application Error. [Crash event](../evidence/fc3_sharpen_crash/application-error.txt) ·
  [Comparison](../evidence/fc3_sharpen_crash/comparison.png) ·
  [Live verification](../evidence/fc3_sharpen_crash/validation.txt)
- **Depth:** `depthsys.rs` is the sole authority (stage 7); `reshade_depth.rs` is
  observation only. Details and the validation switch in `AGENTS.md`.
- **Defaults:** TAA, jitter and camera decode on (`FC3_TAA=0`, `FC3_TAA_JITTER=0`,
  `FC3_TAA_CAM=0` disable); history weight 0.5; depth threshold 0.2; `pos_w` tolerance 0.2;
  foreground weapon mask on at 1.5 world units (`FC3_TAA_WEAPON_MASK_TRIAL=0` or the HUD's
  **Protect weapon and arms** disables it); sky accumulation rejects older geometry
  by default (`FC3_TAA_SKYGEOM=0`). Value `1` bypasses that guard for diagnosis.
- **HUD (Home)** exposes the resolve, jitter pattern, post-resolve sharpen (toggle + amount),
  history weight, depth threshold, depth-debug range, motion clarity, weapon mask,
  Gameplay DoF and the Post FX overrides.
  While TAA is Off the jitter and weapon-mask controls show DIM inactive notices (the
  weapon-mask release decision, 2026-12-25: keep the toggle, flag it inactive).
  Unattended runs can open it at launch with `launch_game.ps1 -Hudtest 1`.
- **Post FX overrides** (Home → Post FX) patch motion blur, gameplay DoF and cinematic DoF
  live. Motion blur starts Off; **Game preset** restores the native render gate. The gates
  read `+0x37c` (motion blur) and `+0x370`/`+0x374` (DoF, selected by the cinematic flag);
  the proxy checks each original instruction sequence before changing the one-byte branch.

## Open issues

### 1. Jitter coverage is verified on one draw, not attributed process-wide

Established: the patch reaches geometry — a native GPU readback at the outpost roof shows the
expected ±0.25 px translation on both axes across all four phases, the scene depth coverage
mask changes by 34/49/27 px in phases 1–3, and a 64-frame pre-UI capture shows repeatable raw
boundary movement in 61 of 74 clean roof columns. A D3D11 WARP control reproduced four
distinct coverage masks from the four phases and confirmed fixed-grid averaging beats fixed
sampling (RMS 0.01974 vs 0.06004, bilinear post-only 0.03773).

Still open:

- **Draw-level attribution.** A successful patch counter or a resolving depth SRV cannot
  establish which upload version the main depth and color draws consumed. Trace the depth
  prepass, opaque world color, and any alpha-tested geometry sharing that depth, with the
  same phase on corresponding draws; identify alternate viewports, shadow maps, reflections,
  sky, full-screen post and HUD draws by bindings and draw order.
- **Scenes that show no phase signal.** Before the per-discard fix, the outpost roof, window
  and shelf showed no repeatable raw phase signal above same-phase variation despite six
  buffer patches per rook frame, while the earlier indoor floor crop did. Re-check which
  patched projection the geometry draws at other poses consume.
- **Phase bookkeeping.** The resolve reconstructs the intended phase from shared flags, size
  and frame index; it has no record of the phase a draw actually used. Hazards: multiple
  cameras or projections, retained constant buffers, skipped uploads or Presents, deferred
  recording or reuse, and a first frame / resize / scene-vs-back-buffer size mismatch that
  makes a rendered phase disagree with the phase removed at resolve. Log the actual scene
  viewport origin and extent, RTV/DSV sizes, sample counts, and the post/upscale mapping.
- **Convergence with genuine coverage.** The resolve math and defaults were untouched by the
  discard fix; re-measure convergence and resolve quality now that coverage changes are real,
  before choosing a default.

### 2. The in-game acceptance test for jitter coverage (spec, not yet run)

Capture consecutive raw frames at a verified pre-FXAA/pre-UI scene output, with matching
depth when available, for at least three complete rook cycles at the low resolution plus a
native-resolution control. Locked static interior; exclude animated materials, exposure
changes and compositing. Capture a zero-phase baseline through the same path, then projection
jitter, then a scoped viewport-only control if projection fails. Record resource and upload
identities, applied offset, viewport and phase at every captured draw. For the first test,
average each raw phase exactly once at identical integer texel addresses in linear color on a
fixed output grid — bypass motion, sharpening, clamp, adaptive rejection, recursive history
sampling and bilinear re-alignment. TAA-off also gates jitter, so it is not a raw-jitter
capture; `SHOWDEPTH=3` is a pulse diagnostic and cyclic mode reprojects raw slots, so neither
is a control. Require stable same-phase captures, different raw silhouette coverage across
phases, agreement between matching color/depth edges, and a stable four-phase result closer
to an area-coverage reference than fixed sampling. Save raw phase crops, difference images
and the averaged view before changing the shipping resolve.

### 3. The no-depth fallback reprojection has a contract gap

The fallback uses `(jPrev - jCur) * invRes`, leaves `jPrev` at zero, and omits the NDC-to-UV
Y flip for this code's phase convention. For static jittered grids the mapping is
`uv + (prevScreenPx - curScreenPx) / size`, with `screenPx = (px, -py)` here; a stable
history grid has previous phase zero by definition. Each history image should stay paired
with the phase, coordinate system, viewport and camera of its render, and reset on invalid
provenance, interruptions, viewport/size changes or camera cuts. Current-depth-at-previous-UV
and camera-only reprojection can also misregister history. Reconfirmed 2026-12-29 during
stable-current work: `gJitterPrev.xy` is still never populated (`jitter_prev[2..4]` only,
`src/resolve/taa.rs:2331`) and the fallback still uses the unflipped `gJitterCur.xy`; the
depth/camera/stable paths do not execute this branch.

### 4. Stale color at valid depth; the foreground mask has limits

The failure mode is admitting color from another object pose at a similar depth under
camera-only reprojection — measured on the outpost weapon swap, where older scope positions
at 0.241/0.275 units passed the 0.025-unit tolerance against a current 0.259, and a lowering
arm accepted older gun colors at ~0.49 units against 0.506. The 1.5-world-unit foreground
mask removed the duplicate red scope reflection and the tattoo smear; across 32 consecutive
frames all 13,714,969 masked pixel samples matched raw RGB exactly, and 2,268,592 of the
2,923,267 rejected foreground samples still accepted valid world history.

The rectangular reflex sight's housing falls inside the default mask, but its aperture
reads world depths of 10.76–38.88 units and all 5,208 sampled glass-area pixels remain
eligible for temporal history. The offscreen draw-based sight mask removed visible
trails from the circular shotgun sight and rectangular rifle glass in separate 1440p
swaps. The prototype still uses a large HDR capture array and bypasses temporal
smoothing under the current glass, so live integration remains open. See
`archive/MOTION_VECTOR.md` §10. The same class of problem —
depth-consistent color that has changed — is the main history-validation gap once the
phase-repeat check fails: the moving path has no separate color confidence test.

### 5. Confidence-weighted history is kept, but its benefit is unmeasured

`AddMotionHistory` multiplies each depth-accepted tap by
`conf = saturate(1 - 2*maxChannelAbsDiff(tapLin, curLin))` (moving branch only; the static
phase-repeat path is untouched). The 1920×1080 A/B found it inert in the safehouse interior —
all three metrics within 0.5% on/off, moving-phase pixel difference mean 0.39 RGB8 levels,
p99 4, no visible difference — because every depth-accepted tap there already agrees in
color. Cost is negligible and it is a guard against the observed stale-color failure, so it
stays. **Re-test against a scene that changes color at valid depth** (outdoor foliage, a
weapon swap) before claiming a win. Note the display has no 2560×1440 mode, so runs are
native 1920×1080 and the 1440p weapon/foliage baselines are unreachable from this machine.

### 6. The mode-5 reason histogram does not observe the shipping grid

`MainPS` returns `ReasonColor(ClassifyReason(...))` at `gResolve.z > 4.5`, *before* the
`ResolveMotionGrid` dispatch, so the mode-5 map measures the legacy classification path only.
Historical mode-5 numbers (the ~95% accepted flip after the `pos_w` fix, the sky-bucket
percentages) are therefore not measurements of the Rook Motion Grid path. The sky-onto-geometry
bucket's rejection is load-bearing — history at those pixels is previous-frame geometry, and
accepting it smears geometry into sky.

### 7. The pre-HUD boundary depends on a shader signature

The pre-HUD resolve recognizes both depth-free world composites (the Gameplay DoF variant and
the no-DoF variant), verified against the first HUD draw; `gameplay-dof on|off|preset`
(`-HudDofProbe`, mirrored by the Post FX HUD tab) selects which one the engine emits. It also
requires the world-composite shader's slot-0 constant-buffer bind in the current frame, and
skips the frame when that signature is absent — so both pre-HUD routes can miss when the
composite changes. The fallback resolves at the first recognized HUD constant-buffer bind,
keeps the already-composited HUD out of temporal history, and suspends jitter for the next
frame until a safe resolve completes; it cannot undo jitter already applied on a frame that
misses both boundaries. Repair that boundary and surface its status before comparing filter
choices. Resolving the display-ready world composite before the HUD also cannot reconstruct
the original HDR color or stabilize native post effects that already ran.

2026-12-25 instance (both-boundary miss under forced Gameplay DoF off): with the motion grid
armed at 2560x1440 borderless (build `EBC49EF6D638445B31C3E2DC7A875A85`), a completed DoF-on
capture was followed by `gameplay-dof off` (`[patch] Gameplay depth of field mode=1`, the
unconditional-JMP gate write at RVA 0x1558cfb). 31 ms later the first present claimed no
boundary: `[pre-ui] no safe HUD boundary present=2296; suspending jitter`. Neither route fired
again for the remaining ~9 minutes (~16k presents): both routes gate on
`SCENE_COMPOSITE_PRESENT == present`, which only advances when the world composite binds
slot-0, depth-free, to the back buffer with one of the two known signatures - so the mode-1
composite either carries a third unrecognized signature or the no-DoF path skips the composite
pass; the HUD DSV bind required by both routes is the alternative candidate. The camera
constant-buffer decode also changes layout after the switch (`why=w_col` rejects, `f15` reads
~1), corroborating a real post-FX render-state change. Recovery behaved exactly as designed:
one warning per episode, jitter suspended (no sustained shaking), `FRAME_N=0` and
`HIST_VALID=false` (no stale history), and a same-day earlier session recovered via the
primary route ~6 s after an identical warning (present=48568 -> 48753, trigger not identified),
proving the suspend/resume cycle closes when the boundary condition returns. **Not
reproducible across sessions**: the 12-19 verify (`evidence/fc3_dof_boundary_1440/verify`)
captured the same mode-1 off configuration successfully with the same boundary code
(`ui_boundary.rs` unchanged since except additive trace hooks), so the miss is
session/state-dependent and is documented rather than fixed. Forced mode 1 is a test-harness
command; shipping gameplay keeps the native gate (scene 1's native-gate 64-pair run resolved
on every present). Evidence: `evidence/fc3_hud_depth_1225` (README;
`dof1440/off` holds only `start`; log excerpt `logs/proxy.log.1` lines 63864-63868).

**Fix (2026-12-25): the boundary no longer depends on a shader signature.** The claim gates
in `ui_boundary.rs` are now structural:

- The world composite is detected by shape, not identity: any slot-0 constant-buffer bind
  that targets the back buffer depth-free claims the composite (`composite_bind`). The two
  verified signatures (`SCENE_COMPOSITE_DOF_PS` / `SCENE_COMPOSITE_NO_DOF_PS`) are
  diagnostic only; an unrecognized hash is surfaced once per run
  (`[pre-ui] world composite … ps=… unrecognized; structural boundary armed`), which is the
  signature-vs-DSV discriminator the open item asked for, captured live instead of in a
  one-off trace.
- The constants fallback gains a composite-free route: `before_om` records the observed HUD
  DSV transition (`HUD_BIND_PRESENT`) even when the primary cannot claim, so a session whose
  composite pass never binds depth-free (the "skipped composite" candidate) still resolves at
  the first HUD-entry constants bind. This route arms only once a claim has already landed
  this session (`CLAIMED_PRESENT != 0`): a claim requires the in-game state, so the route
  stays dark through the menu/load transition (the world composite already runs in the menu
  background, so "composite ever seen" is not a mid-session signal) and never resolves a
  transition frame that would trip the no-safe warning on the next present. The fallback also
  accepts the HUD entry on slot 0 or 1 regardless of which composite variant ran
  (`hud_fallback_bind`), removing the `NO_DOF_COMPOSITE_PRESENT` slot coupling that could
  strand it behind an unknown variant.
- The fallback log now surfaces its status: `[pre-ui] first HUD constants fallback
  present=… composite_bind=true|false`.

Unit tests: `ui_boundary::tests::{composite_bind_is_structural,
composite_signatures_do_not_gate, hud_fallback_accepts_both_verified_entry_slots}` (trace
cases from `evidence/fc3_dof_boundary_1440/trace-live/{on,off}`). Live verification (build
`D916429A43DF86E51148A3BC8AD9BAE2`, 720p windowed scene-1, 64 pairs, forced primary miss at
pair 48): the structural gate armed on the first in-game composite
(`present=6617 … ps=0 unrecognized; structural boundary armed`), the primary route claimed 6
binds, the forced miss recovered same-frame via the fallback
(`present=6877 composite_bind=true`, pair-48 `hud_fallback=true`), and **zero** `no safe HUD
boundary` warnings (baseline parity). Analyzer: resolved edge MAD ≈0.005 vs raw ≈4.3–7.2
across the miss, settled resolved phase swing 0.04 vs raw 9.1. Details:
`evidence/fc3_pre_ui_boundary_fix/README.md`.

### 8. Depth capture sources rotate between runs — CLOSED (2026-12-25)

**Closed by operator decision (2026-12-25):** not observed to recur since the single
2026-12-19 instance below; stable with `-Validate 1`. Reopen only if the symptom reappears.

With validation off, captures trickle from rotating engine-released sources and
`full_fresh=false`; with `-Validate 1`, captures come every frame from a stable source and the
live contract-S verdict reads *written depth field* (`distinct:16384` cap, contract C
`0/57600`, `origin=capture_full`). The stage-6 "uniform field" caveat recorded in `AGENTS.md`
is stale for this build. Open: why sources rotate in some runs and stay stable in others —
all candidates report `first=0 last=0`, i.e. binds are never recorded through the hook's view
path. Details: `archive/depth_architecture_review/STAGE7_REPORT.md` §7 runs 9–10.

2026-12-19 instance: outdoors in the Amanaki village the published depth slot reads `1.0`
at every geometry pixel — `SHOWDEPTH=4` paints white, `=6` paints black (the `depth < 1.0`
guard fails) — while `logs/proxy.log` reports `resolve … depth=true` and two capture sources
(`0x6d50f064`, `0x6d509624`) copy into the same slot (`dst=0x6df790e4`) every frame. With no
usable depth the depth-checked motion path *and* the motion-vector stage are both blind
there (`SearchMotion` skips every candidate as sky). Evidence: `evidence/fc3_mv_fan`,
`docs/archive/MOTION_VECTOR.md` §4.

### 9. Game-side index-buffer crash under address-space pressure — NON-ISSUE for the mod (game-side; operator 2026-12-25)

**Marked non-issue for the mod (operator, 2026-12-25):** the crash is in the game's own
`FC3_d3d11.dll` and reproduces proxy-free; the operator has manually confirmed the mod is not
the cause. The Large Address Aware patch is the documented mitigation and ships in the install
guidance. The last open question — whether mod TAA churn raises memory pressure toward the
fault wall — is closed as a non-issue.

`FC3_d3d11.dll+0x18a14ae` dereferences a null `ID3D11Buffer*` at wrapper offset `+0x20` in a
readback helper that takes the branch skipping `CopyResource`; the setup code clears the field
on staging-creation failure and only attempts creation when setup flag `0x8` is set. A live
trace matched the failed staging allocation (`E_OUTOFMEMORY`, null pointer) to the exact
wrapper that later faulted, and the trace ran **without** the proxy. A stock proxy-free trace
repeated the crash after reaching 1,981 MiB of virtual address space; a temporary Large
Address Aware copy stayed responsive for 241 in-world seconds with a 1,522 MiB sampled peak.
The exe is not large-address-aware (2 GB). Whether live TAA churn raises the pressure (the
original LAA control was proxy-free) was the last open item; closed as a non-issue, see status
above. Update (2026-12-25): a
modded campaign session (NoIntro ASI) on the LAA-patched exe **with the proxy active** ran
in-world stable 90 s+ under live TAA churn (`resolve #3600→4200`, 1920x1080, `depth=true`),
sampled VA ~1,484 MiB, no index-buffer fault — confirming the LAA + proxy + TAA combination
is stable, but the session was shorter than the 241 s proxy-free control and stayed well
below the ~1,981 MiB fault wall, so sustained high-pressure behaviour remains unverified.
The dumps cannot distinguish
skipped creation, failed creation, or a later change to the field; the reported glider-exit
correlation is unverified.

The proxy-side crash of the same week is fixed and separate: `camera::patch_jitter` scanned
156 floats from an unaligned mapping start and crossed a page boundary. Both the guard and its
diagnostic helper now advance from `BaseAddress + RegionSize`, with a 32-bit regression test
spanning a committed and a reserved page.

### 10. Device-removed crash mode (2026-12-12, dump 10380)

`Map(READ) hr=0x887a0005` (`DXGI_ERROR_DEVICE_REMOVED`) on a staging texture, then a null COM
deref entirely inside game code. Root cause not isolated; the proxy's staging churn and hooks
may contribute, but the game's own texture churn dominates. Out of scope for the mod unless
shown proxy-caused.

### 11. Live-tier test areas red on baseline builds too

`run_tests.ps1 -Part live` areas `cfg`, `depthgate` and `showdepth` fail identically on a
stashed stage-6 baseline: `depthgate` asserts stage-2-era vocabulary, `cfg` races the Ubisoft
launcher's ~68 s process restart, and the showdepth modes 2/5 baselines predate the depth
rewrite. Pre-existing, not regressions — compare against a baseline before treating one as
new.

### 12. The experimental motion estimator leaves weapon ghosting

The 1440p weapon swap exercised the history-ring estimator with the foreground mask
disabled for the diagnostic. The scope reflection and arm trails remained visible.
The estimator stays opt-in and the weapon and arm mask stays enabled. A native render
trace found that the motion-blur pass derives camera motion from depth and camera
matrices. The capture-only viewmodel prototype uses the traced transforms and blend
palettes and improves history alignment on accepted opaque weapon and arm pixels.
The circular reflex trail was removed by sight history rejection in a later same-frame
test. The opaque vectors added no clear visual improvement over that result. See
`docs/archive/MOTION_VECTOR.md` §§7–10 for measurements, scope, and files.

### 13. Trace-verbosity log budget suppresses the cfg/reset milestones (2026-12-25)

The default `trace` verbosity fills the 200 000-line budget in ~3-4 minutes. After
`### LOG BUDGET EXHAUSTED`, every non-marker line is dropped — including the `cfg: taa`,
`cfg: motion clarity` and `taa: history reset requested` milestones that HUD-mode
validation depends on; only `taa: resolve` summaries and `### ` lines survive. During
the 2026-12-23 HUD-mode session this hid the Adaptive re-enable entirely (only the
marker-exempt resolve lines proved it resumed). Workarounds used: `FC3_TAA_LOG=info`
for mode-validation runs, logger rotation (a fresh 16 MB file resets the counter), and
`evidence/fc3_hud_modes/bump_gen.py` (bumps `COUNTER_GEN` at word offset 80 in
`Local\FC3TAA_Cfg`, which makes `logger.rs` reset `LINES`). Worth considering: exempt
the `cfg:`/`taa:` milestone prefixes from the budget the way `taa: resolve` is exempt,
or raise the budget. See `evidence/fc3_hud_modes/README.md` (caveat 1).

### 14. The resolved output pumps on a ~0.8 s cycle with jitter on (2026-12-25, live)

Operator, live at the keyboard: the log pile on the right "anti-aliases for a few frames
then dies for a while then works again", the whole scene with it, visible jitter, and the
right side of the screen wobbles back and forth; earlier, inside the hut, a small
bottom-right rectangle was shaky and unsmooth (not reproduced). Evidence and numbers:
`evidence/fc3_foliage_jag_1225` (README; 60-frame burst plus a jitter-on/jitter-off
control). The resolve runs on every present in the window (no boundary warnings, depth
`trusted`), and jitter-on edge sharpness is ~20% below jitter-off on rigid geometry — so
the resolve is doing work — but its output oscillates in sharpness (±10%, ~0.8 s period)
and in position (consecutive-frame MAD 1.0–3.5 vs a 0.4–1.0 wind-only baseline). Jitter
off is flat but unsmoothed, as expected without sub-pixel samples. Candidate mechanism (tested, **refuted**): the hypothesis was that `motion_grid.rs` resets
`stationary_frames` on a single non-consecutive or non-stationary shot, disarming the
static four-tap average (`motion_static[3]`) until `REPEAT_RING_LEN = 7` stationary frames
re-accumulate, with dead episodes falling through to the misregistering depth-checked
motion path (open hazards §1 and §3). The shipped instrumentation tested this directly and
**refuted it**: across ~20+ minutes of the operator standing still (present 4544 → 46695,
`proxy.log`/`.1`) there were **zero** `[mg]` transitions — no `stationary broke`, no
`static path off`, no gate event. The static path was continuously armed the whole window.
The only `[mg]` activity was genuine camera movement: the present 886–940 settle-in episode
(rot_d up to 0.058 rad, pos_d up to 0.128, decaying below the 2e-5/1e-3 tolerances, then
`stationary ok` → `static path on` at 940) and a small settle at 4535–4544. So the toggle is
stable while stationary and cannot be the pump. Stacked deviation map (`stack_dev.py`, operator's idea):
per-pixel temporal std painted red over the mean; the jitter-off control lights red only
on genuinely moving content, while jitter-on additionally lights rigid silhouette edges
(log rims, pole, weapon) — local edge misregistration, not whole-frame jitter leakage
(aligned global shift stays ~0 with jitter off, drifts sub-0.1 px with it on; estimator
uncalibrated, so a lower bound). Open: whether the pump persists while the static path is stably armed (the toggle is ruled
out), and the hut rectangle. Instrumentation shipped 2026-12-25 (build `8F82E7A3C9658B908A69D13C0452D955`):
`motion_grid.rs` now logs transitions only — `[mg] shot gate … bits=` (1 no-cam, 2
ineligible, 4 stale, 8 non-finite, 16 jitter-mismatch, 32 non-consecutive), `[mg]
stationary broke … rot_d/pos_d` against the 2e-5/1e-3 tolerances, `[mg] stationary ok`,
and `[mg] static path on/off … stat_frames/ring_len`. Rust suite green (95 tests). Next step (needs a relaunch): with the toggle refuted, settle
whether the pump is intrinsic to the static path. A burst on the current build with the
camera held still would answer it — if edge sharpness still oscillates while the static
path is on, the pump lives in the four-tap static average / resolve itself (ring phase
alignment or per-frame scene variation), not in path selection; if it's smooth, the earlier
pump was tied to the camera-movement episodes, not the stationary view.

**Result (2026-12-25, instrumented build, night scene):** a 60-frame stationary burst with
jitter on (`flags 0x1001501`) found **0 `[mg]` transitions inside the window** (1193 log
lines were active), so the static four-tap path stayed armed the entire burst. Yet pile
`hf_edge` oscillated **84.3–98.0** (std 3.69) and consecutive-frame **MAD averaged 3.88**
(max 5.66) — far above the earlier jitter-off wind-only baseline of 0.4–1.0. Visual proof:
`evidence/fc3_foliage_jag_1225/pile_soft_vs_hard_stationary.png` and
`dev_stationary_pile.png` (temporal-std red overlay lights up rigid silhouette edges — fence
mesh, pole, log rims). **Conclusion: the pump/wobble persists with the static path armed, so
it is intrinsic to the four-tap static average / resolve, not path selection.** Leading
candidate: per-pixel tap rejection in the shader (`return cur` passthrough at edges) or
misaligned ring phases. Diagnostics shipped 2026-12-25 (build `61EBA5FD064449B074D946F9813290E5`,
rust suite green 95): `taa_resolve.hlsl` gained `float4 gDiag` (matches `TaaParams.diag`) and
`cfg.rs` gained `B_FORCE_ACCEPT` (bit 16, `FC3_TAA_FORCE_ACCEPT`); when set, the static path's
per-pixel phase-repeat colour check is bypassed so every pixel takes the four-tap average
(H1 discriminator). `motion_grid.rs` also logs `[mg] ring present=… static=… force_accept=…
shots=…` once per second with each window shot's jitter phase (H2), gated by `B_RING_LOG`
(bit 25, default on). Both are HUD-toggleable: "Force accept (bypass phase-repeat check)" in
Advanced > Resolve tuning and "Ring phase logging ([mg] ring)" in Advanced > Logging. Run
`burst_force_accept.py` to A/B bit16 off/on with the camera still.

**Operator confirmation (2026-12-25, by eye + `[mg]` log):** with force-accept ON and the
camera still, the shimmer disappears entirely ("perfectly still and sharp"); the `[mg] ring`
lines show the window shots hold three distinct, correctly cycling rook phases
(e.g. `f7047 j(+0.25,+0.25) | f7046 j(-0.25,+0.25) | f7045 j(+0.25,-0.25)`), so ring
misalignment (H2) is ruled out. Moving disarms the static path (strict 2e-5 stationary
tolerance) and the motion path misregisters; after stopping it re-arms in ~1-2 s (7
stationary frames) and goes sharp again. So the stationary shimmer is the per-pixel
phase-repeat colour check rejecting edge pixels (H1), and the post-movement shimmer is the
static-path re-arm delay. Force-accept is diagnostic only (it would ghost moving objects);
a shipping fix needs a lenient/hysteresis stationary gate plus better edge handling than the
tight 1.5/255 colour check. Foliage smooths less than rigid geometry and
pumps too, consistent with history rejection at swaying alpha-tested pixels, but that is
code-path inference, not yet instrumented.

**Candidate fix (2026-12-25, live A/B below):** `taa_resolve.hlsl`
replaces the binary phase-repeat check with a soft confidence based on the worst
same-phase RGB error relative to per-channel tolerance. Tolerance is 25% of the
smaller phase range of the two cycles, clamped to 3–16 RGB8 levels (24 with the
existing static-edge trial); confidence fades smoothly from full to zero at twice
that tolerance. Full confidence uses the original linear-light four-tap average;
partial confidence blends into the existing sky/motion resolve in linear light.
Foreground, sight, object-history rejection and force-accept diagnostic remain.
`motion_grid.rs` now checks the camera pose against all seven preceding shots,
explicitly requires seven valid ring copies, and uses enter/exit tolerances of
1e-4/2e-4 for rotation-matrix components and 0.003/0.006 for position components.
This tolerates small settling without silently accepting cumulative drift across
the two-cycle window; the strict per-tap motion reprojection test is unchanged.
These thresholds are proposed tuning values, not yet live-calibrated.

Clean i686 release and shader compilation succeeded (smoketest DLL MD5
`3CD0239E08DDBCF89D0AA24F65774D96`, differs from `A9DC97C6001AD18F20CFBF56C47D423F`).
Rust suite: 97 passed, including two new window/hysteresis tests, and tools type-check
passed. The first deployment was denied. The subsequent deployment copied the exact
smoketest DLL and verified the same MD5 in the game directory. Offline confidence-only
replay of older stationary 720p raw captures (`evidence/fc3_phase_confidence_1225`)
showed limited change in that unrelated interior scene.

**Live candidate check, 2560×1440:** returned to the affected outpost and framed the same
log pile, fence and canopy in daylight. Camera held fixed for 90 samples each in an
OFF → ON → OFF sequence on the candidate build. Here OFF refers to force-accept only;
TAA and Rook jitter stayed enabled. All 23 periodic ring reports had the static path
armed, and there were zero static-path transitions within the stationary bursts. The
two OFF bursts bracket the ON burst to expose changes from wind and lighting.

| Region | OFF | ON | OFF repeat |
|---|---:|---:|---:|
| Log-pile crop | 1.045 | 1.028 | 1.093 |
| Roof trim crop | 0.580 | 0.447 | 0.780 |
| Foliage crop | 1.117 | 0.616 | 1.454 |

Values are mean absolute grayscale change between consecutive screen captures in
8-bit levels. The pile looks similar in both variants. The roof and wind-animated
canopy show higher variation with force-accept OFF. These crops include moving
shadows and parts of the weapon, and the runs are successive rather than same-frame.
The earlier hard-rejection burst used a different camera and lighting, so its numbers
are historical context. [Stationary zoom and variation maps](../evidence/fc3_phase_confidence_live/stationary-comparison.png) ·
[Stationary A/B clip](../evidence/fc3_phase_confidence_live/stationary-ab.mp4)

With the same scripted out-and-back pan in each mode, static accumulation disarmed
during the turns and re-armed with seven valid stationary frames. From the final
mouse input to re-arm took 254 ms with OFF and 276 ms with ON on this 30 FPS session.
The saved pan and recovery crops show no obvious doubled rigid edges. This scene
exercised foliage motion and weapon sway during a camera turn. It did not include a
separately tracked moving actor, so it does not establish object ghosting behavior.
[Pan and recovery zooms](../evidence/fc3_phase_confidence_live/pan-stop-comparison.png) ·
[Pan/stop clip](../evidence/fc3_phase_confidence_live/pan-stop-ab.mp4) ·
[Measurements](../evidence/fc3_phase_confidence_live/measurements.json) ·
[Mode and recovery logs](../evidence/fc3_phase_confidence_live/mode-validation.json)

**Status remains open.** The candidate held the log-pile crop close to diagnostic
force-accept and recovered quickly in this run. Residual foliage shimmer with normal
confidence and moving-object history still need visual validation before closing §14.

**Operator follow-up:** no visible ghosting during personal testing. Shimmer remains
visible on independently swaying foliage. The 11.35-second crop shows the moving shrub
behind a stationary fence during a force-accept toggle test. The crop omits the HUD,
so individual frames have no verified toggle labels. The report narrows the remaining
visual issue to moving foliage in this scene. Diagnose moving leaf coverage and history
acceptance separately from the stationary camera gate. [Operator clip](../evidence/fc3_phase_confidence_live/operator-foliage-toggle.mp4)

**Additional operator reports:**

- **Sky silhouette trails cleared in the operator's test.** The earlier foliage crop shows several displaced leaf outlines against bright sky. The operator also saw trails on the weapon. The Motion Grid sky tap had an inverted guarded condition, and the default override accepted geometry history. The correction shares the diagnostic depth check and accepts only older sky by default in the reprojected path. The operator launched the deployed build (`ABF9B04863EEFF56182CFEFA7135A661`) normally and reported a much cleaner sky with no visible smearing. This is an in-game visual report. A paired capture with tap-depth diagnostics remains available if the issue recurs. The stationary four-phase blend can still contribute before this guard runs. [Original sky silhouette crop](../evidence/fc3_phase_confidence_live/operator-sky-edge-smear.png)
- **Reflex sight shows visible jitter.** The foreground mask returns current color where the depth identifies nearby geometry. The rectangular aperture can carry background depth, and the targeted sight mask is capture-only. Compare raw and resolved Rook phases over the housing and aperture separately to distinguish raw projection jitter from history moving across the glass. [Sight coverage and prior swap](archive/MOTION_VECTOR.md#10-reflex-sight-coverage-and-history-rejection)
- **Other NPCs leave pose trails.** The crop shows displaced face, arm and torso outlines. The location and toggle state are unrecorded. `-AutoNpcVectors` is opt-in and matches verified opaque shader layouts at 1440p. It still needs a controlled A/B on an unprofiled walker, checking matched draw IDs and depth rejection in the same capture. [NPC crop](../evidence/fc3_phase_confidence_live/operator-npc-smear.png) · [Automatic matching limits](archive/MOTION_VECTOR.md#automatic-npc-matching)

The operator also supplied a 2560×1440 screenshot taken in motion after the sky guard was enabled by default. The bright sky opening shows no obvious displaced foliage or weapon silhouettes in that frame. [In-motion screenshot](../evidence/fc3_phase_confidence_live/operator-sky-guard-motion.png)

- **Weak smoothing during camera motion.** The operator still sees a visibly stepped terrain silhouette in motion. Adaptive Motion Grid leaves stationary four-phase averaging during a pan and uses depth-checked history weighted by color agreement. If the steps cross a depth edge, the older texels can receive little or zero weight even with Motion Grid active. Nearby terrain can also fall inside the foreground cutoff. Neither explanation can be confirmed from the crop. In an earlier, separate 720p pan, the pre-HUD resolve changed at least one RGB channel by more than two levels on 13.39% of pixels in a central world crop. That measures output change, not edge quality. For the affected edge, compare raw and resolved frames from the same pan and record accepted weight, depth rejects, and foreground masking in a small crop. [Terrain edge in motion](../evidence/fc3_phase_confidence_live/operator-motion-terrain-edge.png)
- **Reflex lens artifact close-up.** The operator supplied a close crop of the rectangular aperture over textured ground. The still localizes the reported smear to the glass. Compare raw and resolved frames during a pan to separate the glass material's normal tint from temporal trails. [Lens crop](../evidence/fc3_phase_confidence_live/operator-reflex-lens-smear.png)

**Terrain edge in motion, live 1440p:** recorded 32 same-frame pre-HUD raw and Motion Grid pairs from an outpost road crest against dark foliage, similar to the reported edge. The weapon mask and sky guard were enabled. The 12 frames where the pose changed used Motion Grid with the stationary average inactive. For each column, the analysis sampled both sides of the first depth break above the road and compared with road pixels 8–20 pixels below it. The 15,208 edge samples averaged **60.7% historical color weight** versus **74.1%** on the road interior. Only **2.0%** of edge samples took zero history, and none hit the foreground mask. Mean rejected weight was **1.07** of up to three taps at the edge, compared with **0.047** inside the road. The zoom shows an almost unchanged stepped silhouette despite meaningful history on both sides. The evidence points toward testing coverage reconstruction across a moving depth boundary. Global history weight would give the accepted taps more influence without supplying the missing cross-edge coverage. [Same-frame zoom](../evidence/fc3_motion_edge_1440/edge-zoom.png) · [Short clip](../evidence/fc3_motion_edge_1440/pan-ab.mp4) · [Per-frame measurements](../evidence/fc3_motion_edge_1440/measurements.json)

**Motion edge coverage A/B, live 1440p, same-session bracketed (2026-12-27):** tested the never-run experimental `ResolveEdgeCoverage`/`VoteEdgeCoverage` path (bit 26, `FC3_TAA_MOTION_EDGE_COVERAGE`). Loaded SAVE 3, exited the Amanaki Outpost shop through the rust-red mesh door, and framed the road crest against the dark ridge matching the baseline terrain-edge composition. The weapon-probe recorder captured 32 same-frame pairs at 2560x1440 while `evidence/fc3_motion_cov_1440/burst.py` toggled the flag in the shared `Local\FC3TAA_Cfg` section between pan pulses: OFF pairs 0–9, ON pairs 10–15, OFF pairs 16–31 (boundaries recorded in `burst.json`). Results: history mask bit 2048 fires on **0%** of samples in both OFF windows and on 129k–162k pixels per frame in the ON window, **22.6% of the crest edge band** — the toggle and the gate behave as designed. The same-frame raw-vs-resolved delta at edge samples is **10.5** in the ON window versus **~3.0** in the OFF windows, while the interior delta stays flat (**3.7** vs **3.8**), so the blend is edge-specific with no global side effect. The silhouette step ratio (resolved/raw gradient across the depth break) is **0.925** in the ON window versus **0.952/0.954** in the OFF windows — a measurable but modest softening. No halos, ghosts or trails are visible in the resolved stills across the burst (`grid-ridge.png`), and the OFF-window fire overlay is empty. Verdict: the path works as designed and is a genuine candidate, but the still-frame softening is too small to call it the fix; the motion judgment belongs to the operator watching `pan-ab-ridge.mp4`. Operator review (same day): the effect is barely visible in the clip and zooms and is not accepted as a fix as-is; the path stays experimental and off by default. If revisited, widen the `same`/`other` history-vote gate or raise the blend weight only as a cheap probe — the blend weight is a vote ratio, not a measured coverage fraction, so a coverage estimate that synthesizes sub-pixel coverage (soft depth-interpolated or analytic gradient) is the likelier fix. Re-run the same bracketed protocol for any attempt.

**Operator direction (2026-12-27): away from the motion-derivation route.** After the coverage A/B and an industry-comparison review, the operator judged the per-pixel motion-derivation effort (Motion Grid and its gates) failed for its goal: it bought ghosting control at the price of pan smoothness, left aliasing removal barely visible in motion, and turned every downstream issue (terrain edges, foliage, sky) into a gate-tuning exercise. The direction going forward is standard TAA practice: keep the jitter + reprojection + rejection + clamp skeleton, replace object-motion derivation with simpler camera-and-depth reprojection and tuned weights, add the standard crispness compensation (a post-resolve sharpen pass, which the mod lacks entirely), and use a standard spatial post-pass (FXAA/SMAA) if residual aliasing remains. Motion Grid stays in-tree behind its flag as a diagnostic path until a replacement is validated with the same bracketed protocol and the operator's eyes. [Measurements](../evidence/fc3_motion_cov_1440/measurements-ridge.json) · [Burst log](../evidence/fc3_motion_cov_1440/burst.json) · [ON/OFF zooms](../evidence/fc3_motion_cov_1440/zoom-on-ridge.png) · [Clip](../evidence/fc3_motion_cov_1440/pan-ab-ridge.mp4)

### 15. Stable-current resolve is experimental and leaves residual jitter sources (2026-12-29)

The `STABLE_CURRENT` resolve permutation removed the stationary
Halton cable shake at 1440p: 0.066 px resolved edge span versus 1.084 px for the normal
redraw and 1.012 px raw (jitter off 0 px). See
[evidence/fc3_stable_current_1440/README.md](../evidence/fc3_stable_current_1440/README.md).
Before any default promotion:

- Two stable-path inputs still follow the jittered phase: depth is a single point sample at
  the jittered `uv` (`src/shaders/taa_resolve.hlsl:1058`), and the 3x3 history clamp samples
  raw `gCurTex` at jittered `uv` (`src/shaders/taa_resolve.hlsl:1341`). Either may explain
  the remaining 0.066 px span; not isolated.
- A new opt-in shared runtime flag is controlled by the AA HUD, `stablecurrent [0|1]`,
  or `launch_game.ps1 -StableCurrent`. The shader is created at startup; the flag avoids
  marker-file polling when enabled. The legacy capture markers remain supported for
  experiments. HUD and console toggles were verified at 1440p; an off/on capture
  showed no black flash, and the first off frame matched raw color. The on transition
  feedback weight still needs an independent check.
- Object and foliage vector shaders take precedence; stable-current does not yet combine
  with their replay paths. Measure the impact and validate transitions before promotion.
- Cost of the 16-tap Catmull-Rom reconstruction plus 9-tap clamp has not been measured.
- A preliminary walk capture exists, but moving-camera quality is not yet established;
  non-Halton patterns are untested. The no-depth fallback contract gap is tracked
  separately in section 3.

## Closed leads — do not redo

Each cost real effort and returned a negative.

- **Camera selection.** Settled by experiment: changing `GamerProfile.xml` `FOVScaleFactor`
  moved one projection 1:1 with the setting, so the projection the proxy publishes *is* the
  scene camera. Do not select by FOV; the "widest runtime FOV is the culling camera" reading
  was wrong. The engine holds scene VP + culling VP (+ a Direct variant and a water/reflection
  provider) by design.
- **Stale camera / `pos_w`.** `decode()` required `f[155] != 1.0` exactly; that float is not a
  `w` component. Relaxed to a tolerance (`FC3_TAA_POSW`, default 0.2) and the mode-5 reason
  map flipped from all-reject to ~95% accepted, with history verified feeding (the pulse
  envelope matches `0.95^n`).
- **History does not feed.** Refuted. The session-43 conclusion came from the `SHOWDEPTH=3`
  pulse, which returns *before* the reprojection and history logic — while that env var is set
  the resolve is a passthrough plus a pulse, so "mountains jitter during a mode-3 run" is
  expected, not a regression.
- **The MAD A/B from session 45.** Withdrawn: the resolve costs ~10 fps, so the two arms
  captured different frame counts and the crop coordinates were not comparable. Do not reuse
  it without equalising frame rate and capture geometry.
- **Base-VP jitter misregistration (session 54).** Disproven at the code level: `note()`
  decoding before `patch_jitter()` does not leak a base camera into `vp_prev`, because
  `take_for_present` rebuilds `cur = build_vp(&cam, jitter_ndc(k))` and bakes the offset into
  P's column 2. Reprojection error measures 3.5e-15 (`tools/probes/jitter_check.py`).
- **The blur's dominant cause.** The accumulate scheme, not misregistration: EMA + cycling
  jitter + linear history resample is an inherent low-pass with phase cycling. In-game
  controls put the misregistration component at 5–17% (jit-OFF gradient near-flat across the
  history-weight sweep, jit-ON softening monotonically 0.97→0.46).
- **Static-only cyclic accumulation.** Kills shimmer and is ~4× sharper when static, but
  degrades ~1.7× under camera motion (raw-texel smear). Only the motion-correct version wins
  both — which is what Motion Grid is.
- **Full-res depth observation moments.** Every moment inside hook-visible scope was tested —
  OM bind (0/1240), OM unbind (2/2466 at steady framerate), Present (0/120), chained
  dual-observer, clear census (`ClearDepthStencilView` fires twice per run, both at startup),
  `ExecuteCommandList` (0) — and the engine's scene clear/draw never traverses a hooked
  context. The engine calls D3D11 through register-indirect calls, so vtable hooks see ~zero
  draws. Do not re-test OMSetRT ordering or chaining.
- **QI-probe / extended-interface wrappers / hidden device creation.** 28 distinct QI pairs,
  zero to `ID3D11DeviceContext1..4` or `ID3D11Device1..4`; 25 `D3D11CreateDevice` detours, all
  returning already-seen devices. No hidden caller exists.
- **CPU-side camera recovery by buffer-content scanning**, and **searching for a full view
  matrix structurally** — the game never stores one; it stores `P*R` plus a position.
- **Static xref tracing of the CB upload/fill path.** All D3D11 calls are COM vtable
  invocations; verified dead end (`archive/GHIDRA_FINDINGS.md` §4). The runtime proxy is the
  instrument for those questions.
- **Low-level input hooks for the HUD.** `WH_MOUSE_LL` suppression cannot both freeze the
  hardware pointer and feed ImGui a moving cursor; the first in-game run locked the desktop.
  Removed outright. In `gamepatch.rs`, the mouse reader (`FUN_116094c0`) still uses
  `ret 4` while the overlay is open. The keyboard reader (`FUN_1160e140`, file RVA
  `0x160e140`) instead uses a guarded vtable hook (slot RVA `0x1f60b74`) as of 2026-12-28.
  In-game look is **polled**, not message-driven — swallowing every `WM_MOUSEMOVE`
  left the camera turning.
- **Console keystrokes replayed after close (2026-12-28).** Static diagnosis: the old
  `ret 4` keyboard patch prevented FC3 from consuming buffered DirectInput events,
  so restoring the reader could replay typed commands as gameplay presses. The new
  hook drains the device queue on FC3's input thread while either overlay window is
  open and discards one final poll after closing, then forwards normally. The console
  also swallows keyboard-family window messages regardless of ImGui focus. Slot RVA
  and original target checked against the installed DX11 PE. **Runtime-verified
  (2026-12-28):** clean build md5 `C31A0F3BF1D49858E8482891A20ED82D` (differs from the
  prior `57E9B5ED…`); launched with `-Console -FoliageVectors`, entered the world, and
  typed two `c`-bearing console commands (`foliagevec 0`, `foliagevec 1`, plus arbitrary
  `wasd cxz`). The `proxy.log` camera pose stayed rock-static at `(1461.7,1301.8,136.2)`
  throughout (no crouch, no move = no leaked presses), while the console input box took
  every keystroke (toggles logged `cfg: foliagevec = true/false`; arbitrary text reached
  the field as `unknown command`). Evidence: `evidence/fc3_console_fix/`. Mouse capture
  behavior is unchanged.
- **The missing HUD cursor.** FC3 hides the hardware cursor and draws its own; an overlay
  cannot un-hide it. Fixed by drawing the pointer (`io.MouseDrawCursor`, scale 1.5).
- **`mode=off` in the `taa: resolve` line does not mean TAA is disabled** — it is
  `diag_mode()` reporting no *diagnostic isolation shader*. This has already sent work down a
  wrong path once.
- **Injected keyboard input does not move the camera.** Use `tools/ctl/fc3_ctl.py` (VK **and**
  scancode, held, focus verified) — see `AGENTS.md` and `archive/INPUT_INVENTORY.md`.
- **The eight-frame static history experiment.** Removed after review: its taps verified
  correctly against captured inputs, but no visible difference appeared.
- **Stale `smoketest.exe`.** A pre-migration build once printed a PASS verifying nothing. All
  smoketest exes were rebuilt; `tools\smoketest\smoketest.exe` is the single canonical runtime
  location and `-Part smoke` redeploys with an md5 check every run.

## Measurement record

Headline results; each row's evidence directory holds the captures, metrics and reproduction.

| date | experiment | result | evidence |
|---|---|---|---|
| 12-15 | WARP jitter control, static triangle 64×48 | four phases → four agreeing coverage masks; fixed-grid 4-phase RMS 0.01974 vs fixed sampling 0.06004 | `evidence/jitter_audit` |
| 12-15 | live 720p convergence capture | floor crop phases differ 0.615–1.276 MAD, same-phase repeats 0.044–0.051; cabinet drifts across cycles | `evidence/fc3_static_720` |
| 12-15 | paired shipping-resolve A/B | shipping retains phase variation and adds more in the cabinet crop (0.028 → 1.001 adjacent MAD) | `evidence/fc3_resolve_ab_720` |
| 12-15 | bound depth + reprojection probe | all 211,008 samples `R_ACCEPT`; depth range 0.941139–1 (max relative diff 6.25%, below the 20% threshold); fixed-grid average far more stable than reprojection into the previous raw frame | `evidence/fc3_depth_probe_720` |
| 12-15 | `-FixedGrid` A/B | floor MAD to saved average 1.118 → 0.393, adjacent 0.935 → 0.00043; cabinet inconclusive (brightness drift) | `evidence/fc3_fixed_grid_720` |
| 12-15 | moving-camera A/B, 31.24° turn | prototype→shipping handoff verified; fixed-grid frames match the independent CPU four-phase average within 1 RGB8 level | `evidence/fc3_moving_ab_720` |
| 12-15 | Motion Grid 720p A/B | same-pose output difference 1.474 → 0.455 at 18.22°; minimap duplicated outline when reprojected with scene color | `evidence/fc3_motion_grid_720` |
| 12-15 | pre-HUD Motion Grid | world-crop frame error: shipping 1.480, post-HUD 0.473, pre-HUD 0.503; minimap regained a single outline | `evidence/fc3_pre_ui_720` |
| 12-15 | forced primary miss (`miss-pre-hud 48`) | HUD fallback resolves the same frame; settled phase variation 1.43 raw → 0.096 resolved; forced frame within neighbor noise | `evidence/fc3_daylight_720/outdoor-hud-fallback` |
| 12-15 | Amanaki ceiling fan, fixed camera | mean dark residual 2.560 → 0.075 luma (15.86% → 0.46% of blade contrast) | `evidence/fc3_amanaki_fan_720` |
| 12-15 | Amanaki turn + stationary edges | blade residual 1.511 → 0.008; window-slat variation 3.861 → 0.550 RGB8 | `evidence/fc3_amanaki_fan_720` |
| 12-15 | roof draw trace + shader disassembly | roof VS writes `SV_Position` from `cb1[0..3]` rows of `_ViewRotProjectionMatrix`; bound rows unchanged across phases → coverage gap was at the geometry stage | `evidence/fc3_daylight_720/native-draw`, `vertex-capture` |
| 12-15 | after the per-discard patch fix | ±0.25 px on both axes in all four phases; coverage mask changes 34/49/27 px; 61/74 roof columns repeatable | `evidence/fc3_daylight_720/roof-discard-fix` |
| 12-15 | same-camera static roof A/B | shipping 7.65 vs Motion Grid 7.88 median error; phase swing 20.54 raw / 19.17 shipping / 19.86 Motion Grid — no static advantage pre-adaptive | `evidence/fc3_daylight_720/roof-static-ab-windowed` |
| 12-15 | adaptive static edges | roof phase swing 19.31 → 0.003; median frame error 7.04 → 0.23; fan dark-trail residual 0.070 (clarity) vs 0.086 (adaptive) | `evidence/fc3_daylight_720/adaptive-roof`, `adaptive-fan` |
| 12-15 | 1440p foliage, four-way | Cyclic Raw edge swing 0.84 px (cable) / 0.48 px (roof); Motion Grid and TAA Off zero; successive-sample luma 3.58 MG / 8.24 CR / 0.27 off | `evidence/fc3_foliage_1440/complete` |
| 12-15 | Cyclic Raw tap trace | holding the three history taps at the output texel zeroes the swing (0.96/0.88 px → 0) — the softening is bilinear resampling, not the ring | `evidence/fc3_foliage_1440/tap-trace` |
| 12-15 | `-StaticEdgeTrial` wider phase-repeat check | foliage luma change median 2.76 → 1.41 over six alternating pairs; rigid edges stable | `evidence/fc3_foliage_1440/repeat-pairs` |
| 12-15 | weapon swap probe | older poses accepted at valid depth; tap/weight reconstruction reproduces output within 0.47 RGB8 | `evidence/fc3_weapon_1440` |
| 12-15 | foreground weapon mask | scope reflection and tattoo smear gone; 13,714,969 masked samples match raw exactly | `evidence/fc3_weapon_1440` |
| 12-15 | Gameplay DoF on/off boundary | 24 captures all `branch=motion-grid placement=pre-ui`; forced miss at pair 04 with `hud_fallback=true`; HUD drift 0.000, minimap on/off diff 0.003 | `evidence/fc3_dof_boundary_1440/verify` |
| 12-15 | resolve-off jitter | 1,453 pixels ≥5 RGB8 levels with the resolve on; zero patches and zero pixels with it off | `evidence/fc3_daylight_720/resolve-off-jitter` |
| 12-15 | depth debug range | safehouse 5th–95th percentile 3–8 at 200 units → 24–69 at the 24-unit default | `evidence/fc3_depth_debug_720` |
| 12-11 | ReShade `Generic Depth` cross-check (proxy removed) | the 1280×720 D24S8 **is** the main scene depth (493 draws / 802,290 verts); the 640×360 field is never cleared and can hold stale content indefinitely | `docs/depth_architecture_review/REVIEW.md` (archived; git history) |
| 12-10 | offline simulator + in-game control sweep | blur is an inherent low-pass; misregistration is 5–17%; shimmer is phase-driven (burst MAD 0.91 jit-ON vs 0.002 jit-OFF) | `tools/analysis/taa_sim.py`, `ctrl_sweep.py` |
| 12-19 | confidence-weighted history A/B, 1080p | inert in the safehouse interior: all metrics within 0.5% on/off, moving-phase mean diff 0.39 RGB8 | `evidence/fc3_confidence_1080` |
| 12-19 | sky accumulation + `SKYGEOM` toggle | mode-5 outdoors: accept 65.92%, skydir 30.88%, skyhit 1.61%; toggle on → skyhit 0.00%, off → 0.41%; sky crisp at the canopy edges | `evidence/skydiag` |
| 12-19 | motion-vector stage A/B, 1080p hut interior | inert as designed: off-vs-on MAD 0.4442 vs same-arm control 0.4410; HUD frame time 12.14 vs 12.25 ms avg; MV field byte-identical — no object motion in the scene to compensate | `evidence/fc3_motionvec_1080` |
| 12-19 | motion-vector stage, Amanaki save | indoor fan static (blade-box MAD 0.0000 over 0.4 s); outdoor motion present (canopy MAD 1.1407, NPC 1.5431) but depth reads 1.0 at every pixel (mode 4 white, mode 6 black) → stage depth-blind outdoors | `evidence/fc3_mv_fan` |
| 12-25 | 720p outdoor pan re-verify (build EBC49EF6) | forced miss pair 48 recovered same-frame via fallback; HUD adjacent MAD 3-5e-5 over 21,399 px; resolved edge MAD 0.0 vs raw 4.2-6.9; settled phase swing raw 8.77 -> resolved 0.0; zero boundary warnings; depth Trusted all 64 pairs; startup missing-depth -> nodepth permutation recovered next present | `evidence/fc3_hud_depth_1225/pan720` |
| 12-25 | 1440p DoF on re-verify | 12 pairs all `placement=pre-ui branch=motion-grid`; forced miss pair 04 `hud_fallback=true`; HUD adjacent MAD 0.007-0.016 (max 14) over 92,731 px, no spike across the miss; world MAD <0.7 | `evidence/fc3_hud_depth_1225/dof1440/on` |
| 12-25 | 1440p DoF off (forced mode 1) | both boundaries stopped resolving 31 ms after the gate write; recovery suspended jitter + invalidated history as designed; no re-resolve in ~9 min; 12-19 captured the same config successfully - session-dependent, documented in section 7 | `evidence/fc3_hud_depth_1225/README.md` |
| 12-27 | M1 sharpen + jitter-pattern A/B, bracketed stills 1440p | sharpen ON laplacian variance 9.8k–11.1k vs rook OFF 6.0k–7.6k at identical luma (~90) — the pass is live with no global side effect; rook vs halton stills near-identical at 2× zoom (halton 3.7k–6.2k, one scene-dynamics outlier); operator verdict: sharpen stays OFF by default | `evidence/fc3_m1_1440/run3`, `ab_*.png` |
| 12-27 | M1 motion arm, rook-vs-halton pan clips 1440p | retrace bug root-caused: the sleep-until-slot pacing fired 11 forward / 6 return pulses per window (frame grabs shifted which slots landed on the pulse side) — not SendInput drops; deadline-scheduled legs now fire 12/12 both ways and all five windows share one facing (still means 71.1–71.4); side-by-side clip rook-left / halton-right for the motion verdict | `evidence/fc3_m1_1440/run6`, `pan_rook_vs_halton.mp4` |
| 12-27 | M1 verdicts + stair-step edge A/B | operator: halton removes motion aliasing better, rook shimmers in motion → halton now default (clean build 81AFF256…, deployed, md5-differs OK); sharpen declared not needed → dormant, off by default. Stair-step silhouettes (wood-piece wall top, right of the gun) are identical in rook vs halton same-facing stills at 5× zoom (`step_zoom_wall.png`, `step_zoom_fence.png`) — unblended silhouette, not a pattern artifact. Split resolved by the operator's own 3-shot discriminator (`live1` halton-on / `live2` TAA-off / `live3` rook-on paused, HUD read at full res): TAA-off edge peak gradient 109 vs 81 (halton) / 92 (rook) — TAA *is* blending at this edge, rejection ruled out — but the stair-steps persist in all three (plateaus 7/8/11), so the residual is under-sampling/weak blend, rook leaving the most steps; history-weight sweep same day (`sweep1-7`, HUD-read, no pause): on the halton/fallback path weight 0.2→0.9 cuts fence-*top* peak gradient 103.6→84.1→44.7 but the step structure stays (plateaus 8, risers 24–31) — weight softens the edge, never erases the steps; on the rook/motion-grid path the top edge is identical across weights (96.4/95.8/96.1), weight inert there; sweep7's cyclic raw-frame ring softens mildly (80.5). (First sweep pass measured the plank seam under the top edge; corrected band is the top silhouette, `plateau_viz.py` traces it per shot.). All other params constant across the seven | `evidence/fc3_m1_1440/step_zoom_*.png` |

## Constraints

- `data_win32/` and saves are read-only; **never start a new game** (AGENTS.md, Hard limits).
- `evidence/` and `logs/` are gitignored by design — copy anything worth keeping into
  `evidence/` with a README, because the index there is not regenerated.
- The crate is a `cdylib` (+ `rlib`) targeting `i686-pc-windows-msvc`; no `winapi` crate —
  Win32 calls are hand-declared `extern "system"`. Plain host `cargo test` fails by design
  because const ABI asserts pin the 32-bit layout; always pass the target.
- Tests: `tools/build/run_tests.ps1` with `-Part rust` / `-Part smoke` / `-Part live` (exit 0 iff
  everything passes). Build: `tools/build/build.ps1` (see AGENTS.md for the clean-build and
  md5-differs rules).
- Keep disk bounded — do not write tens of GB to the NVMe. Never `rm -rf`.
