# Engineering behavior rules

- **Prefer verification over speculation.** If a compiler, test, or small experiment can answer a question, use it before investigating further.
- **Use the smallest possible search.** Start with public documentation, exports, and targeted symbol searches. Never recursively grep an entire dependency tree without a specific reason.
- **Stop when the problem is solved.** Do not continue investigating alternative explanations after a fix has been verified.
- **Learn from corrections.** When the user corrects an approach, identify the underlying behavioral mistake and turn it into a reusable rule.
- **Avoid repeated reasoning.** Do not revisit already rejected hypotheses unless new evidence appears.
- **Prefer minimal changes.** Make one targeted change, run the relevant check, and inspect the result before expanding scope.
- **Report uncertainty honestly.** Distinguish verified facts from assumptions.
- **Do not over-investigate.** Set a small investigation budget. If the next step is obvious and reversible, take it.
- **Update the relevant MD files.** Once steps have been completed, update any relevant MD files so progress is tracked accordingly.
- **Build via `tools/build.ps1`** — `pwsh -NoProfile -File tools/build.ps1` (add `-DeployGame` to also deploy into the Far Cry 3 bin, `-NoClean` for incremental iterations, `-Diagnostic` for the crash-investigation build). It enforces the rules below: clean build, i686 release, single-`d3d11.dll` deploy, stale-`dxgi.dll` removal, and md5-differs verification. `-Diagnostic` builds the `diagnostic` cargo profile (release + debug info, `strip = "none"`, lto off) and deploys `d3d11.pdb` beside every `d3d11.dll` copy for symbolization — the release path removes a stale `d3d11.pdb` so it can never symbolize against the wrong binary. The crash trace itself is runtime-gated: runs need `FC3_TAA_CRASHLOG=1` (see `taaproxy/src/crashlog.rs`, `logs/crash.log`).
- **Always build clean; never trust a binary's age.** A stale artifact invalidates every conclusion drawn from it. Before a diagnostic run, force a fresh build (`cargo clean` or touch the changed sources) and confirm the deployed file's md5 differs from the previous one. The proxy ships as a **single `d3d11.dll`** — if a stale `dxgi.dll` proxy copy is ever left in the game dir it shadows the real system DXGI and splits the hook chain, so delete it (the merged build detours the real dxgi.dll's `CreateDXGIFactory*` exports in-process; `tools/run_tests.ps1` removes stale copies in `smoketest_bin/`).
- **Avoid subagents.** We don't have enough hardware resources to run two instances in parallel in llama.cpp, so what happens is the main agent and the subagent compete for the KV cache. They take turns and one invalidates the other, requiring multiple rounds of length prompt processing from scratch.
- **Close the game when not actively testing it.** Far Cry 3 and the Strata model that runs this agent share the same GPU; a running game competes for GPU resources and slows the agent down. Close the game after a measurement run (`taskkill /IM farcry3_d3d11.exe /F`) and relaunch only for the next test, not before.

## Commit rules

- **Do not ever commit or stage files that contain secrets or API keys.** This is a hard security requirement.

## FC3 Validation Rules

- **Issues that are visual require visual validation.** Any issue that is visual requires visual validation. (e.g: A depth buffer debug does not show up and you just implemented a fix.) Validation must go beyond just logs, it must also include visual proof. A screenshot. That evidence must be saved on the evidence directory and presented to the user.

## Driving FC3: the automation harness

`tools/fc3_ctl.py` is the one entry point for launching, inspecting and navigating the
game. Do not reach for the older per-purpose scripts (`input.ps1`, `hold_key.ps1`,
`click_at.ps1`, `ui_click.py`, `get_in_game.py`, `menu_probe.py`, `menu_sweep.py`,
`taa_toggle.py`) — they are inventoried in `docs/INPUT_INVENTORY.md` and `fc3_ctl.py`
supersedes them.

Canonical run, from a clean process:

```bash
cd /c/vibedev/fc3_taa
pwsh -NoProfile -File tools/launch_game.ps1     # the only supported launcher
sleep 55                                        # wait before polling state
tasklist //FI "IMAGENAME eq farcry3_d3d11.exe" //FO CSV //NH   # get the pid
./harness/.venv/Scripts/python.exe tools/fc3_ctl.py status <pid>
./harness/.venv/Scripts/python.exe tools/fc3_ctl.py enter  <pid>   # polls until in-game
./harness/.venv/Scripts/python.exe tools/fc3_ctl.py status <pid>   # confirm in-game
```

### Logging

The proxy logs through the `log` crate facade (`info!`/`warn!`/`error!`/`debug!`) with an
async file backend in `taaproxy/src/logger.rs`: a writer thread batches records over an
mpsc channel into `logs/proxy.log`, so the render thread never blocks on disk I/O. Lines
are stamped `[ts_ms] LEVEL message`. Size-based rotation is automatic — at 16 MB the active
file becomes `proxy.log.1` (generations `.1`–`.4`, oldest dropped); **no manual rotation
before a run anymore**. The line-count budget, marker-line exemption, and HUD
budget-generation reset from the old hand-rolled logger are preserved in `logger.rs`.
Verbosity is runtime-settable: `FC3_TAA_LOG` (falling back to `RUST_LOG`) with
`off|error|warn|info|debug|trace`; default is `trace` (everything, as before). The crash
trace (`logs/crash.log`, `FC3_TAA_CRASHLOG=1`) keeps its own file, its own 4M-line cap
(stop, no rotation), and its own gate, but is emitted through the same facade: records
with `target: "crashlog"` route to a second writer thread, so `RUST_LOG` also filters
them. Milestones use `cl!` (info); per-call enter/exit traces use `clt!` (trace) —
`RUST_LOG=info` drops the enter/exit firehose and keeps the milestones.

`python` is always `./harness/.venv/Scripts/python.exe`; run the script by path (not by
module name) so its sibling `fc3_state.py` resolves. Exit codes:
`0` ok, `2` state unavailable/unknown, `3` no window or focus failed.

### Rules that came from testing, not from reading

- **Always send VK *and* scancode.** `SCANS` in `fc3_ctl.py` is the table. A VK-only
  SendInput is a coin flip through the game's raw-input path — a bare Esc did nothing,
  the same Esc with scan `0x01` opened the pause menu every time. Never add a new key
  path that skips the table.
- **Focus is verified, not assumed.** `focus()` returns the hwnd only after
  `GetForegroundWindow` confirms it; `keybd_event` and `PostMessage` do not reach the
  game at all. SendInput is the only injection method that works.
- **Hold keys.** Down and up are separate SendInput calls with a hold between them; the
  proxy polls `GetAsyncKeyState` every 20 ms, and a batched move+down+up only hovers.
- **`enter` polls the state readout, it does not sleep a fixed span.** Polling returns
  as soon as the state confirms and only gives up at the ceiling (default 90 s, `--wait`
  to change). A timeout is not proof of failure — confirm with a follow-up `status`
  before reporting one.

### Reading game state

Two independent routes, and the harness reports whether they agree:

| route | source | how |
| --- | --- | --- |
| out-of-process memory read | `tools/fc3_state.py` | `ReadProcessMemory` on the five state name objects |
| in-process publish | `taaproxy/src/gamestate.rs` | shared section `Local\FC3TAA_Cam`, offset 132 (`OFF_STATE`), 136 (`OFF_PAUSE_SEEN`) |

`status` prints both plus `(agree)` / `(DISAGREE)`. A disagreement means the deployed DLL
is not the build that publishes state — rebuild clean, redeploy the single `d3d11.dll`, and
confirm no stale `dxgi.dll` proxy remains in the game bin before trusting either number.

The discriminator is `CFCXGRStateEndOfGame` registration: null at the main menu, filled
once the world flow has run. **`pause` is a one-way latch** — non-zero means "the pause
menu has been opened at least once this process", never "paused right now". Do not write
automation that treats it as a live pause level; current-pause detection is an open
problem (unverified candidate: camera freeze while the proxy's frame counter advances).

### Depth acquisition: the ReShade port (legacy path) and the depthsys system (stages 3–6)

The legacy depth path is `taaproxy/src/reshade_depth.rs`: a Rust port of ReShade's
D3D11 depth tracking (`source/d3d11/d3d11_impl_state_block.cpp`,
`examples/09-depth/generic_depth_addon.cpp`, BSD-3-Clause, Patrick Mours) that scores every
depth-stencil resource by the workload drawn into it, keeps a backup copy across clears, and
publishes the selected one's SRV through `taa::publish_depth_source`. `on_present` calls
`reshade_depth::run` every frame; the resolve samples the published SRV once the tracker has
settled (`DEPTH_MODE == 2`). The depth rewrite's replacement system (`taaproxy/src/depthsys.rs`,
`FC3_TAA_DEPTHSEL`) is described below; until stage 7 the tracker remains the publisher the
legacy resolve path consumes.

The original in-tree enumerator (`probe_depth`) was removed on 2026-12-12, together with the
`-reshade-depth` command-line switch, the `FC3_TAA_RESHADE_DEPTH` env var and
`tools/launch_game.ps1 -ReshadeDepth`. Log lines are
prefixed `[reshade-depth]`, with the `SELECTED depth <ptr> WxH origfmt=… typelessfmt=…
draws=… verts=…` milestone when the tracker settles on a buffer. Two FC3-specific
adaptations are documented in the module header: the port follows ReShade's design rather
than adapting it to the proxy's (so the per-resource stats, DSV-binding tracking and
typeless rewrite stay as upstream has them and only the proxy's consumers adapt), and
because FC3's geometry never traverses a hooked context, ReShade's draw-call counters stay
at zero here — the OM-state-change count per depth-stencil feeds the same `better_than`
comparison, so the selection still runs on ReShade's heuristic with the workload signal this
game actually exposes.

The SHOWDEPTH marker does **not** read the tracker's SRV. The depth rewrite (stages 0–6,
2026-12-14, per `docs/depth_architecture_review/REDESIGN_SPEC.md` Rev. 4.3 and the
`STAGE2_REPORT.md`–`STAGE6_REPORT.md` checkpoints) removed the stage-2-era synchronous
readback machinery from `taaproxy/src/taa.rs` and replaced it, stage by stage, with the
`depthsys.rs` system: device/candidate registry (stage 3), unified budgeted capture pool
(stage 4), deterministic `DepthSelector` + `PublishedDepthSlot` publication boundary behind
`FC3_TAA_DEPTHSEL` (stage 5), and the stage-6 `ValidationManager` — a staging ring
(R ≥ 2 slots per size class, stagingC leased from the ring), one EVENT query per capture
(signaled with `End`, polled with `GetData` at Present only), contracts S/C/I ingested at
Present, contract R a fail-closed gate that never runs while the §1.7 issuance gate is
unresolved (stage-1 V10 inconclusive), and the exact-byte 83,886,080 B budget across pool +
ring. Validation is **off by default**: `FC3_TAA_VALIDATE=1` (launcher `-Validate 1`, pair
with `-Depthsel 1`) arms it; the off line logs `[dgate] validation: disabled`. Live caveat
(stage 6): FC3's captured depth content is a uniform field, so contract S verdicts captures
`Invalid` (excluded from publication) and the `Valid` tier is only unit-tested; and the
armed configuration costs ~+32% frame time at 2560x1440 from the mandatory per-capture
validation copies (§1.8 event 2) — the default configuration matches the stage-0 frame-time
reference. The tracker (`reshade_depth.rs`) remains the depth publisher for the legacy
resolve path, and TAA reprojection still uses its binds heuristic — `resolve … depth=true`
proves only that the resolve path is active, not that its depth input holds valid scene
depth.

### Hard limits

Never start NEW GAME, and treat saves and `data_win32/` as read-only.
