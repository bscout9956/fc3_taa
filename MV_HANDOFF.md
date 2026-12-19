# MV_HANDOFF — motion-vector stage, branch `motion-vec`

Handoff for the motion-vector work on the FC3 TAA proxy, 2026-12-19. Read
`docs/MOTION_VECTOR.md` first (investigation, design, measurements, verdict), then this
file for state, what is blocked, and what to do next.

## State of the branch

- `master` fast-forwarded from `taa-fix` at `d390171`; `motion-vec` branched from it.
- `806c994` — the stage (cfg words, cbuffer, shader, launcher, cfg verbs) + the report.
- `b9a13e4` — the Amanaki-save attempt recorded (docs + issue-8 instance).
- Nothing pushed. Working tree clean except the pre-existing untracked `.worktrees/`.

**Binary drift — read this before any live test.** The game bin's `d3d11.dll` is
md5 `f356ad4c95c82a6868ee3279e8fdb855`, the build the measurements below were made on.
`target/i686-pc-windows-msvc/release/taaproxy.dll` and `smoketest_bin/d3d11.dll` now hold
`dc851abfaa89ae476b7486b1b937b99f`, a later rebuild that was never deployed. Per
`AGENTS.md`: clean rebuild via `tools/build.ps1 -DeployGame`, re-verify the md5 differs and
matches in all three locations, confirm no stale `dxgi.dll` in the game bin, before
trusting any new run.

The game is closed (operator closed it to free the GPU). No live state exists; the shared
section is gone.

## The stage, in one paragraph

FC3 exposes no velocity/flow buffer (string census in `docs/MOTION_VECTOR.md` §1), so the
resolve estimates object motion per pixel: `ObjectMotion` reprojects into history ring slot
0 and early-outs when that position already holds geometry at matching depth; otherwise
`SearchMotion` scans a `(2r+1)²` window of ring-0 colour+depth and returns the winning
offset, applied to slots 1–3 scaled 1/2/3. Off by default: `FC3_TAA_MOTIONVEC=1` /
`-MotionVec`, radius `FC3_TAA_MVRAD` / `-MvRad` (clamp 1–8, default 3), runtime
`tools/input/cfg_set.py motionvec|mvrad`, field diagnostic `SHOWDEPTH=6`. Files:
`taaproxy/src/cfg.rs`, `taaproxy/src/taa.rs`, `tools/taa_resolve.hlsl`,
`tools/launch_game.ps1`, `tools/input/cfg_set.py`.

## Measurements so far

| scene | result | evidence |
|---|---|---|
| hut interior, 1080p | inert as designed: off-vs-on MAD 0.4442 vs same-arm control 0.4410; HUD frame time 12.14 vs 12.25 ms; MV field byte-identical olive | `evidence/fc3_motionvec_1080` |
| Amanaki Town interior, 1440p, fan in frame | fan **static**: blade box MAD 0.0000 over 0.4 s; field olive; second fan also static | `evidence/fc3_mv_fan` |
| outdoor village, 1440p | real object motion (canopy MAD 1.1407, NPC 1.5431 over 0.4 s) but depth reads `1.0` at every pixel (mode 4 white, mode 6 black) while the log says `depth=true` and two capture sources copy into one slot per frame → stage and depth rejection both blind | `evidence/fc3_mv_fan`, `docs/CURRENT-ISSUES.md` issue 8 |

## Scene location labels (operator correction, 2026-12-19)

- The ceiling-fan trials — `evidence/fc3_amanaki_fan_720` and the 2026-12-19 fan reload —
  are **Amanaki Town**, reached by driving there in game.
- The foliage trials (`evidence/fc3_foliage_1440`, including its misleading
  `amanaki-daylight/` subdirectory name) and the weapon-smearing trials
  (`evidence/fc3_weapon_1440`) were done in **another outpost east of the town**, from a
  different save spot. They are no longer labelled Amanaki in the docs.

## What blocks a real verdict

Two independent conditions, each sufficient to block the measurement:

1. **No usable depth outdoors.** The published depth slot reads `1.0` at every geometry
   pixel in the outdoor village while the log reports `depth=true` and two capture sources
   (`0x6d50f064`, `0x6d509624`) copy into the same slot (`dst=0x6df790e4`) every frame.
   `SearchMotion` skips every candidate as sky and returns zero. This is the depth-capture
   rotation of `docs/CURRENT-ISSUES.md` issue 8 — and it also means the shipping resolve
   runs depth-blind outdoors in that scene, so fixing it has payoff beyond motion vectors.
2. **No moving geometry indoors.** Every indoor scene reachable so far (hut, Amanaki Town
   shop) is static; the fan does not spin in the reload that was tested.

A verdict needs a scene with **both**: independently moving geometry and a readable depth
buffer. Until then the stage stays off by default (`docs/MOTION_VECTOR.md` §5).

## Next steps, in order

1. Rebuild clean and redeploy (binary drift above); confirm md5.
2. Chase issue 8 outdoors: why two sources copy into one slot per frame and the slot reads
   `1.0`. Verify with `SHOWDEPTH=4` (a sane depth ramp, not white) before touching MV again.
3. Then run the A/B where motion and depth coexist: `burst_stats.py` over 12+ consecutive
   captures per arm, box-cropped on the moving object; compare mean consecutive-frame MAD
   (shimmer/ghosting) off vs on, plus the `SHOWDEPTH=6` field (nonzero on the moving object
   is the proof the search fires) and HUD frame time for the cost.
4. Visual validation per `AGENTS.md`: screenshots under `evidence/` with a README, presented.

## Tooling inventory

- `tools/build.ps1` — clean i686 build + deploy (`-DeployGame`, `-NoClean`, `-Diagnostic`).
- `tools/launch_game.ps1` — launcher; `-MotionVec`, `-MvRad` arm the stage (it clears
  inherited `FC3_TAA_*`, so env must come from switches).
- `tools/fc3_ctl.py` — state, keys, `look` (needs both dx and dy; dy positive pitches down).
- `tools/input/cfg_set.py` — shared-section words; `motionvec`, `mvrad`, `show`.
- `tools/input/cfg_showdepth.py` — `SHOWDEPTH` modes; 6 = MV field.
- `evidence/fc3_motionvec_1080/` — hut A/B: `grab.py`, `analyze_ab.py`, `hud_fps.py`
  (OCR the HUD Frame Time window; F10 opens the HUD), `thumb.py`.
- `evidence/fc3_mv_fan/` — fan/village attempt: `fan_ab.py` (pair MAD + diff map),
  `field_stats.py` (nonzero-MV fraction), `burst_stats.py` (temporal-stability metric).

## Rules that bind the next session

Build only via `tools/build.ps1`; clean, md5-differs, single `d3d11.dll`, no stale
`dxgi.dll`. `python` is `./harness/.venv/Scripts/python.exe`, run by path. Visual issues
need visual validation with screenshots under `evidence/`. Never start NEW GAME; `data_win32/`
and saves read-only. Close the game when done — it shares the GPU with the agent.