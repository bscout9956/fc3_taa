# Engineering behavior rules

- **Prefer verification over speculation.** Verification means *executing* something — a compiler, test, experiment, or screenshot — that yields an observable result. If that can answer a question, use it before investigating further.
- **Use the smallest possible search.** Start with public documentation, exports, and targeted symbol searches. Never recursively grep an entire dependency tree without a specific reason.
- **Pay attention to the separation of concerns and the single responsibility principle.** This keeps code easier to edit, manage and reason about. It's a core tenant of software engineering. This also applies to documentation.
- **Stop when the problem is solved.** Do not continue investigating alternative explanations after a fix has been verified. For non-trivial problems, ask the user what "solved" means; for trivial problems, a simple check (compilation, lint, etc.) that confirms the fix is enough.
- **Learn from corrections.** When the user corrects an approach, identify the underlying behavioral mistake and propose it as a reusable rule; edit the MD only when the user asks.
- **Avoid repeated reasoning.** Do not revisit already rejected hypotheses unless new evidence appears.
- **Prefer minimal changes.** Make one targeted change, run the relevant check, and inspect the result before expanding scope.
- **Report uncertainty honestly.** Distinguish verified facts from assumptions.
- **Do not over-investigate.** Whenever an investigation is needed, ask the user what budget to set. If the next step is obvious and reversible, take it.
- **Update the relevant MD files.** Once steps have been completed, update any relevant MD files so progress is tracked accordingly.
- **Build via `tools/build/build.ps1`** — `pwsh -NoProfile -File tools/build/build.ps1` (add `-DeployGame` to also deploy into the Far Cry 3 bin, `-NoClean` for incremental iterations, `-Diagnostic` for the crash-investigation build). It enforces the rules below: clean build, i686 release, single-`d3d11.dll` deploy, stale-`dxgi.dll` removal, and md5-differs verification. `-Diagnostic` builds the `diagnostic` cargo profile (release + debug info, `strip = "none"`, lto off) and deploys `d3d11.pdb` beside every `d3d11.dll` copy for symbolization — the release path removes a stale `d3d11.pdb` so it can never symbolize against the wrong binary. The crash trace itself is runtime-gated: runs need `FC3_TAA_CRASHLOG=1` (see `src/diag/crashlog.rs`, `logs/crash.log`).
- **Always build clean; never trust a binary's age.** A stale artifact invalidates every conclusion drawn from it. Before a diagnostic run, force a fresh build (`cargo clean` or touch the changed sources) and confirm the deployed file's md5 differs from the previous one. The proxy ships as a **single `d3d11.dll`** — if a stale `dxgi.dll` proxy copy is ever left in the game dir it shadows the real system DXGI and splits the hook chain, so delete it (the merged build detours the real dxgi.dll's `CreateDXGIFactory*` exports in-process; `tools/build/run_tests.ps1` removes stale copies in `tools/smoketest/`).
- **Close the game when not actively testing it.** Far Cry 3 and the Strata model that runs this agent share the same GPU; a running game competes for GPU resources and slows the agent down. Close the game after a measurement run (`taskkill /IM farcry3_d3d11.exe /F`) and relaunch only for the next test, not before.
- **Be mindful of instrumentation.** When adding instrumentation, make sure that the user is aware of it. If possible, attach enable/disable to the HUD. Ask the user if this instrumentation should be removed after the session or not.

## Unexpected Behavior and Diagnosis

- **Challenge the first explanation.** When an observation differs from expectations, consider at least one alternative explanation before investigating further.
- **Check the observation pipeline.** Verify that captures, measurements, coordinates, and tool outputs are trustworthy before interpreting them.
- **Check the interface itself.** For interactive applications, investigate view state, initialization, focus, zoom, and built-in recovery controls before assuming underlying application state is wrong.
- **Use discriminating tests.** Prefer cheap, reversible actions that distinguish between competing explanations.
- **Reconsider interpretations after corrections.** A user correction may invalidate the mental model behind an action, not merely the action itself.
- **Don't defend a failing hypothesis.** After two unsuccessful diagnostic attempts, explicitly reconsider the explanation before continuing.

## Commit and repository rules

- **Do not ever commit or stage files that contain secrets or API keys.** This is a hard security requirement.
- **Feel free to suggest to the user the creation of a new branch when adequate.** This is to keep the repository well organized and to better track changes to the code.

## FC3 Validation Rules

- **Issues that are visual require visual validation.** Any issue that is visual requires visual validation. (e.g: A depth buffer debug does not show up and you just implemented a fix.) Validation must go beyond just logs, it must also include visual proof. A screenshot. That evidence must be saved on the evidence directory and presented to the user.

## Driving FC3: the automation harness

`tools/ctl/fc3_ctl.py` is the one entry point for launching, inspecting and navigating the
game. It supersedes the older per-purpose scripts (`input.ps1`, `hold_key.ps1`,
`click_at.ps1`, `ui_click.py`, `get_in_game.py`, `menu_probe.py`, `menu_sweep.py`,
`taa_toggle.py`, inventoried in `docs/archive/INPUT_INVENTORY.md`) — don't use those. The living
contract (commands, exit codes, state model, timing model, failure playbook) is
`docs/CONTROL_HARNESS.md`; `docs/archive/INPUT_INVENTORY.md` is the historical record. To get
**outdoors** (sky/TAA/depth captures need it), a loaded save starts inside a hut — the
visual exit loop is the `fc3-exit-loop` skill; the verified reference is `docs/OPS.md`.

Canonical run, from a clean process:

```bash
cd /c/vibedev/fc3_taa
pwsh -NoProfile -File tools/build/launch_game.ps1     # the only supported launcher
# Poll for the process, then poll for state — never sleep a fixed span.
# The first pid right after launch can be a transient bootstrap process that dies
# seconds later: require two consecutive identical matches before acting on it.
prev=''; pid=''
for i in $(seq 60); do
  cur=$(tasklist //FI "IMAGENAME eq farcry3_d3d11.exe" //FO CSV //NH | awk -F'","' 'NR==1{gsub(/"/,"",$2); print $2}')
  if [ -n "$cur" ] && [ "$cur" = "$prev" ]; then pid="$cur"; break; fi
  prev="$cur"
  sleep 2
done
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py status "$pid"   # exit 2 until state is readable
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py enter  "$pid"   # readiness gate + press loop; polls until in-game
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py status "$pid"   # confirm in-game
```

`python` is always `./harness/.venv/Scripts/python.exe`; run scripts by path (not by
module name) so the sibling `fc3_state.py` resolves. Exit codes: `0` ok, `1` usage
error, `2` timeout/state unconfirmable (not proof of failure), `3` no window or focus
failed, `4` game process exited, `5` menu never became live (Ubisoft Connect gate
signature). A dead pid given to any command exits `4` immediately — correct, not a hang.

### If the game does not launch

Look at the screen before reading logs — `logs/proxy.log` only appears once the game
reaches D3D11 init, so its absence proves nothing. The usual wall is **Ubisoft Connect
sitting on a login prompt**, which makes the launch look like a crash. The credential
is in Windows Credential Manager as a generic entry named `ubiconnect` (verified
2026-12-19); search for that name, not "ubisoft"/"uplay" — the entry is named neither,
so a grep on those terms reports it missing when it is present. Read the password from
Credential Manager when the prompt needs it; never guess. History of this gate:
`docs/CURRENT-ISSUES.md`.

### Logging

`src/diag/logger.rs`: the `log` facade (`info!`/`warn!`/`error!`/`debug!`) writes
asynchronously to `logs/proxy.log` through a batched writer thread, so the render
thread never blocks on disk I/O. Lines are stamped `[ts_ms] LEVEL message`. Rotation
is automatic at 16 MB (`proxy.log.1`–`.4`, oldest dropped) — **no manual rotation
before a run anymore**. Verbosity: `FC3_TAA_LOG` (falling back to `RUST_LOG`), levels
`off|error|warn|info|debug|trace`, default `trace`. The crash trace (`logs/crash.log`,
gated by `FC3_TAA_CRASHLOG=1`) has its own writer thread, its own file and a 4M-line
cap (stop, no rotation), but passes through the same level filter — so
`FC3_TAA_LOG=info` drops the per-call enter/exit `clt!` firehose and keeps the
`cl!` milestones.

### Rules that came from testing, not from reading

- **Always send VK *and* scancode.** `SCANS` in `fc3_ctl.py` is the table. A VK-only
  SendInput is a coin flip through the game's raw-input path — a bare Esc did nothing,
  the same Esc with scan `0x01` opened the pause menu every time. Never add a new key
  path that skips the table.
- **Focus is verified, not assumed.** `focus()` returns the hwnd only after
  `GetForegroundWindow` confirms it. `keybd_event` and `PostMessage` do not reach the
  game at all; SendInput is the only injection method that works.
- **Hold keys.** Down and up are separate SendInput calls with a hold between them;
  input is sampled asynchronously, so a batched move+down+up can be missed entirely.
- **`enter` polls the state readout, it does not sleep a fixed span.** Polling returns
  as soon as the state confirms and only gives up at the ceiling (default 90 s, `--wait`
  to change). A timeout is not proof of failure — confirm with a follow-up `status`
  before reporting one.
- **The menu is a chain of screens and its input acceptance warms up per run.** The
  state leaves `unknown` when the menu *registers*, but the menu can ignore injected
  Enter for further seconds (measured 2026-12-26: ≤10.5 s in one run, >19.7 s in
  another). `enter` absorbs this with a backed-off press schedule and a state re-check
  between presses; if the state is already in-game it returns 0 in ~0.1 s having sent
  nothing. Don't re-press Enter by hand or retry `enter` in a loop — read the press
  count in its output and capture the screen. `wait-state <pid> ready|in-game` waits
  for a state sending no input.
- **`in-game` does not mean loaded.** `endofgame` registration means the world flow has
  *started*; the screen can still show LOADING for tens of seconds. Capture before
  judging rendering.
- **Always account for DPI awareness.** Any Python tool that touches screen coordinates
  (`GetWindowRect`, `ClientToScreen`, `SetCursorPos`, `SendInput`, `GetSystemMetrics`)
  must initialize DPI awareness at startup via `SetProcessDpiAwarenessContext(-4)` or
  `SetProcessDPIAware()`. Without this, coordinates are virtualized at non-100% scaling
  (e.g., 125% makes a 1600x900 client appear as 1280x720), causing click misses and
  coordinate mismatches with `mss` captures. `fc3_ctl.py` initializes DPI awareness at
  module load; tools that import it inherit this. See `docs/OPS.md`.

### Reading game state

Two independent routes; `status` prints both plus `(agree)` / `(DISAGREE)`:

| route | source | how |
| --- | --- | --- |
| out-of-process memory read | `tools/ctl/fc3_state.py` | `ReadProcessMemory` on the five state name objects |
| in-process publish | `src/game/gamestate.rs` | shared section `Local\FC3TAA_Cam`, offset 132 (`OFF_STATE`), 136 (`OFF_PAUSE_SEEN`) |

A disagreement means the deployed DLL is not the build that publishes state — rebuild
clean, redeploy the single `d3d11.dll`, and confirm no stale `dxgi.dll` proxy remains
in the game bin before trusting either number.

The discriminator is `CFCXGRStateEndOfGame` registration: null at the main menu, filled
once the world flow has run. **`pause` is a one-way latch** — non-zero means "the pause
menu has been opened at least once this process", never "paused right now". Do not write
automation that treats it as a live pause level; current-pause detection is an open
problem (unverified candidate: camera freeze while the proxy's frame counter advances).

### Depth acquisition: depthsys (sole authority since stage 7)

`src/depth/depthsys.rs` (`CandidateRegistry` → `CaptureManager` → `DepthSelector` →
`PublishedDepthSlot` → `read_published`) is the **only** depth authority. Stage 7
(2026-12-14) retired the legacy tracker path and the `FC3_TAA_DEPTHSEL` switch with it;
the deleted symbols and the full stage 0–7 history are in
`docs/archive/depth_architecture_review/STAGE7_REPORT.md` and `REDESIGN_SPEC.md` Rev. 4.3.
`src/depth/reshade_depth.rs` (the ReShade port, BSD-3-Clause Patrick Mours) remains **observation
only**: its `note_texture`/`note_dsv`/`on_bind`/`on_draw`/`on_viewport`/`on_clear`/
`on_execute_command_list` hooks feed diagnostics (including the `track depth-stencil …`
log line) and its descriptor/DSV-view fixers still run, but it has no selection
authority. The SHOWDEPTH marker reads the capture pool (`latest_slot`, preferring a
fresh back-buffer-sized capture), never a tracker SRV.

Per-capture validation (`ValidationManager`, stage 6) is **off by default**:
`FC3_TAA_VALIDATE=1` (launcher `-Validate 1`) arms it; when off it logs
`[dgate] validation: disabled`. Live caveats: FC3's captured depth content is a uniform
field, so contract S verdicts captures `Invalid` (excluded from publication) and the
`Valid` tier is only unit-tested; and the armed configuration costs ~+32% frame time at
2560x1440 from the mandatory per-capture validation copies. `resolve … depth=true`
proves the resolve path is active and bound to the published slot; with validation off
the slot's provenance is the K1 mechanism's TrustedProvenance, not per-capture content
verification.

### Motion vectors (opt-in, off by default)

FC3 exposes no velocity/flow buffer, so `src/cfg.rs` + `src/shaders/taa_resolve.hlsl`
estimate object motion per pixel from the history ring (`ObjectMotion` / `SearchMotion`).
Switch: `FC3_TAA_MOTIONVEC=1` (launcher `-MotionVec`, radius `-MvRad` / `FC3_TAA_MVRAD`,
runtime `tools/input/cfg_set.py motionvec|mvrad`); cbuffer word `gMotionVec`; field
diagnostic `SHOWDEPTH=6`. It early-outs on static geometry, so a static-scene A/B shows
nothing by design — only scenes with independently moving geometry exercise it. Verdict,
measurements and the re-run recipe: `docs/archive/MOTION_VECTOR.md`.

### Hard limits

Never start NEW GAME, and treat saves and `data_win32/` as read-only.
