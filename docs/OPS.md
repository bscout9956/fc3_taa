# Ops manual

Finalized master reference for operating, launching, navigating and capturing Far Cry 3
for the TAA mod work. Rewritten 2026-12-27 from the merged procedure docs. This doc states
current operating truth only — rules, commands, verified numbers, known dead ends.
Research history, sweep matrices and superseded notes are kept verbatim in `docs/archive/`
(`LAUNCH_COMMANDS.md`, `INPUT_INVENTORY.md`, `EXIT_HUT.md`, `DPI_AWARENESS_FIXES.md`,
`UBI_LOGIN.md`, `MINIMAP_TRAVEL.md`); see `archive/README.md`.

Companions: `CONTROL_HARNESS.md` (input/state contract in full), `INTERNALS.md` (engine and
proxy facts), `TAA_PLAN.md` (direction), `CURRENT-ISSUES.md` (evidence log).

## 1. Launcher and process discipline

- `pwsh -NoProfile -File tools/build/launch_game.ps1` is the only launcher. It wipes
  inherited `FC3_TAA_*` env vars at startup; re-add them with its flags (`-Console` arms
  the proxy console).
- Poll for the game pid and require **two consecutive identical matches** before acting;
  the first pid after launch can be a transient bootstrap process.
- A launch that stalls with an empty `logs/proxy.log` is usually the Ubisoft Connect
  "Re-enter your password" gate, not a crash (the log only appears at D3D11 init). Clear it
  with `./harness/.venv/Scripts/python.exe tools/input/ubi_login.py --paste --submit`.
  The credential is a generic Windows Credential Manager entry named exactly `ubiconnect`
  (not "ubisoft"/"uplay"); the script reads it with `CredReadW` and never prints it. Verify
  by screenshot — filled dots, then the FAR CRY 3 sync line — and clear the clipboard
  after `--paste`. Implementation traps (40-byte `INPUT` struct, foreground-thread borrow,
  click-to-focus): `archive/UBI_LOGIN.md`.
- Game profile dir: `X:\Documents\My Games\Far Cry 3\` (`GamerProfile.xml`, `Screenshots\`).
  Saves and `data_win32/` are read-only; never start NEW GAME.
- Close the game when not actively testing: `taskkill /IM farcry3_d3d11.exe /F`.
  It shares the GPU with the agent.

## 2. Input and state

The experimental teleport command requires six values: `tp x y z yaw pitch roll`.
Angles are in degrees. To arm it, fully exit Ubisoft Connect in offline mode
with cloud saves disabled. Run `tools/ctl/fc3_save_sandbox.ps1 -Action Begin
-SaveDirectory <FC3-save-folder>` and pass that same directory to
`launch_game.ps1 -Console -TeleportSandbox <FC3-save-folder>`. After the test,
close the game and launcher and use `-Action End` on the same directory before
going back online. The command runs inside the disposable copy and the game may
autosave there. The combined command has not yet been tested in a loaded
isolated campaign. See `research/TELEPORT_FEASIBILITY.md` for the native camera
and culling measurements and the offline startup blocker.

The HUD's Diagnostics pane includes the last decoded camera XYZ and derived
yaw, pitch, and roll in degrees. XYZ is the camera position, not the player's
ground position. The readout uses the rendered Z-up camera basis and may be
stale when no new camera is decoded; it is not a teleport command. This HUD
addition has not yet been visually verified in game.

The full contract is `CONTROL_HARNESS.md`. Operating rules:

- `tools/ctl/fc3_ctl.py` is the single entry point (`status` / `enter` / `look` / `key` /
  `click` / `menu-*` / `wait-state`). Exit codes: 0 ok, 1 usage, 2 timeout or state
  unconfirmable, 3 no window or focus failed, 4 process gone, 5 menu never became live.
- SendInput only. Keys carry **VK and scancode** — VK-only is a coin flip through the
  raw-input path (a bare Esc did nothing; the same Esc with scan 0x01 opened the pause menu
  every time). `keybd_event` and `PostMessage` do not reach the game at all.
- Focus is verified via `GetForegroundWindow`, never assumed. From a background process,
  `SetForegroundWindow` needs the `AttachThreadInput` borrow trick.
- Hold keys: down and up are separate SendInput calls with a hold between them. The proxy's
  20 ms poll only observes a press held across polls.
- Poll state; never sleep fixed spans. Menu input acceptance warms up per run (measured
  ≤10.5 s to >19.7 s); `enter` absorbs it with a backed-off, state-gated press schedule —
  read the press count in its output, don't re-press by hand.
- `in-game` does not mean loaded: the screen can show LOADING for tens of seconds. Capture
  before judging rendering.
- Ground truth (verified): keyboard arrives via buffered DirectInput `GetDeviceData`, mouse
  via a per-frame `GetCursorPos` + `ScreenToClient` poll; SendInput injects into the
  raw-input stream and works; relative mouse moves turn the camera. Verification history:
  `archive/INPUT_INVENTORY.md`.
- DPI: every tool touching screen coordinates initializes awareness at module load
  (`SetProcessDpiAwarenessContext(-4)`, fallback `SetProcessDPIAware()`). Without it,
  coordinates are virtualized — at 125% scaling a 1600×900 client appears as 1280×720 and
  clicks miss. Sanity check: a correctly-aware process reports `GetSystemMetrics(0)` equal
  to the physical width. `mss`/`cap_rect` never draw the cursor; verify cursor placement
  with `GetCursorPos`.
- State, two independent routes, reported agree/disagree by `status`: an out-of-process
  memory read of the five state name objects (`tools/ctl/fc3_state.py`), and the proxy's
  in-process publish into `Local\FC3TAA_Cam` (offset 132 = state, 136 = pause latch).
  `CFCXGRStateEndOfGame` registration is the menu↔game discriminator (one-way: filled once
  the world flow has run). The pause latch is "opened at least once this process", never a
  live pause level; current-pause detection remains an open problem.

## 3. Game launch parameters

Delivery: the exe is a 2 KB stub calling `RunGame`; a case-sensitive `strstr` token scan
(first occurrence wins, not whitespace-delimited) dispatches launch modes, and every
extracted value becomes a console command queued and drained **pre-world**.

Working channel:

| Parameter | Use |
| --- | --- |
| `-execline "<cmd>"` | Queue one console command at startup; repeatable, quotes supported |
| `-exec <batchfile>` | Queue every line of a batch file; repeatable |
| `-execline "screenshot"` | Headless proof-of-execution: a new `Screenshots\ScreenshotNNNN.png` |

The queue drains before the first world frame, so only startup-safe commands land
(`SetMaxFrameRate`, cvar sets, screenshot probes). World-dependent commands
(`load_level`, `teleport_to_current_objective`) run before a world exists. Beware the
substring match: `-exec` also matches inside `-execline`.

Parsed but inert on retail SP: `-logFile` (no file created), `-perfhud` (no overlay),
`-world`/`-spawnpos`/`-spawnangle` in the normal launcher (the save flow wins),
`-quickstartup`, `-nocompile`, `-skipintro`, `-debugFramerateCameras`, the online family
(`-host`/`-client`/`-login*`/…: services dead; `-host`/`-wait` without `-login` block
launch on a validation modal), `-editorpc` (hangs before the main menu).

Dead ends, do not retry: `-norender` (consumed, startup AV 0xc0000005 — breaks all visual
validation), `-demoType` in any variant (3/3 text-less modal stall), benchmark
`spawnpoints` and `playback` (engine AV), the five-flag input stack `-nomouse
-noexmouse -noabsmousecoords -nopad -nobfnotsupportedanymore` (AV), the in-game `` ` ``
console (inert: `ConsoleUiService` exists only in the FCXConsole game mode).

Console registry (verified 2026-12-27): retail SP registers 378 cvar elements plus ~42
commands; `stats`, `draw_method`, `set_debug_fov` are genuinely unregistered (silent
no-op). `FCS_Server_ExecuteConsole` is a real PE export and runs in retail, but
frame-synchronous commands dispatched from the Present thread hang (`game screenshot`
freezes the window) — the proxy bridge was removed 2026-12-27. The startup queue is the
only working engine-command mechanism.

Benchmark subsystem: functional, but only `sectors` completes in retail SP (the other modes
AV or stall); it accepts `-spawnpos`/`-spawnangle` (verified locations:
`333.63,964.5,124.465` = beach; `-857.626,2317.1,119.752` = jungle village); a looping
benchmark writes nothing to disk; Escape closes it. Full parameter and sweep matrices:
`archive/LAUNCH_COMMANDS.md`.

## 4. Navigation

### 4.1 Getting outdoors (visual exit loop)

A loaded save drops the player inside a hut; sky/TAA/depth captures need outdoors. The
exit is a **rust-red wooden door with a small mesh window**; no waypoint or minimap mark
marks it. The step-by-step loop also lives in the `fc3-exit-loop` skill.

**Status (2026-12-29): runtime teleport is in development — the exit loop remains the
outdoors method.** Direct writes to the player's physics/transform position vector are
verified to move the player and the published camera
(`evidence/fc3_teleport/before-physics-write.png`, `after-physics-write.png`,
`ten-metre-write.png`); yaw/pitch follow from view-object fields (+0x58c/+0x584). Camera
roll is a rendering-stage probe only (`-RollProbe <deg>`, `research/ROLL_PROBE.md`) and
shows a culling mismatch. No verified teleport command exists: the legacy `tp <x> <y> <z>`
uses the editor path verified dead in retail and now rejects extra arguments. Research
record: `research/TELEPORT_FEASIBILITY.md`. Do not treat teleport as superseding this
section until a command exists and is visually validated.

1. `enter <pid>`, then capture until the hut interior is visible (`in-game` ≠ loaded).
2. Coarse sweep left (`look <pid> -2000 0`), capture, repeat — usually 1–3 steps; the
   spawn facing varies between runs.
3. Centre the door with small steps (±60–250), each followed by a **1.5–2 s settle** before
   capturing. The turn ratio is high and non-linear (~2.4–4 screen-px per mouse-px), so
   large steps overshoot. Measure the door's offset in a crop symmetric about screen
   centre; iterate until within ~±100 px.
4. Walk to it: `key <pid> 0x57 --hold 1000`.
5. When "Hold [E] to interact" appears: `key <pid> 0x45 --hold 800` — **hold, don't tap**.
6. Confirm outdoors with a fresh capture; the state readout has no interior/exterior field.

Door facts: the teal antelope icon sits *on* the door and only confirms at close range —
it confirms, it does not find. The red "GUNS FOR SALE" locker is a **false positive**
(its graffiti is brighter than the shadowed door). Colour-based detection fails on the
desaturated door — crop and eyeball, distrust sparse centroids. Pixel-perfect centre is
not required (~200 px off still interacted). Measurements: `archive/EXIT_HUT.md`.

### 4.2 Fast travel (world map)

Teleports to any **unlocked** destination but always arrives **indoors** — the exit loop
above is how you get back outdoors (runtime teleport is in development — see the §4.1
status note; not yet a replacement). Coordinates are client pixels; capture pixels equal
click coords.

1. `key <pid> 0x4D` (M) opens the map centred on the player; `key <pid> 0x1B` (Esc) closes.
2. Zoom (`menu-wheel <pid> <x> <y> <ticks>`, + = in) and pan
   (`menu-drag <pid> <x> <y> <dest_x> <dest_y>`) to bring the target away from screen
   edges. **Drag right pans west.**
3. Hover the yellow ">>" marker (`menu-hover <pid> <x> <y>`), settle ~2.5 s, capture: the
   tooltip confirms the name. The cursor must sit exactly on the marker — blob centre
   ≠ hover hotspot.
4. `key <pid> 0x0D --hold 120` → FAST TRAVEL dialog ("Fast travel to this location?");
   wait ~1.2 s for dialog warm-up, then Enter again to confirm OK (the default selection).
5. Poll + capture through LOADING until the destination scene is visible.

Pitfalls: edge hovers trigger the map's edge-scroll (view drifts to X:0.0 and darkens) —
pan the target away from edges first, recover with `menu-wheel <pid> <x> <y> 0`;
yellow-mask detection is noisy (terrain fires too), always confirm by hover + tooltip;
the top-right readout is view-centre world coords; not every ">>" blob is a fast-travel
point. Verified arrivals: **Amanaki Town** X:426.2 Y:741.9 (shop/workshop/bedroom) and
**Amanaki Outpost** X:501.7 Y:738.5 (fan room, GUNS FOR SALE) — separate locations, Town
west of Outpost; both arrive indoors, both exit via the mesh-window door. Evidence:
`evidence/minimap/`, `archive/MINIMAP_TRAVEL.md`.

## 5. Capture and evidence

- Captures are DPI-aware `mss` grabs of the pid-filtered game client
  (`evidence/*/capture.py`, `tools/probes/cap_rect.py`, `tools/scripts/capture.ps1`);
  an unfiltered grab can capture the wrong window at multi-monitor or scaled setups.
- Visual issues require visual validation: a labeled A/B zoom, a short compressed clip for
  motion issues, and measurements JSON, saved under `evidence/` and presented to the
  operator. Raw frames are kept only while analyzing.
- Bracketed same-session A/B protocol template: `evidence/fc3_motion_cov_1440/burst.py` —
  shared-section flag toggles between pan pulses, recorder pair counts mark the windows.
- Close the game after every run.

## 6. Archive tooling

`tools/gibbed_dunia2/` (gitignored) vendors Gibbed.Dunia2 r179_b116. Extract one archive's
files:

```
tools\gibbed_dunia2\bin\Gibbed.Dunia2.Unpack.exe -o -f '\.xml$' <archive>.fat <outdir>
```

The `-f` filter is a .NET regex matched against the full path, not a glob. Bundled
`bin\projects\Far Cry 3\files\*.filelist` enumerate each archive's contents, so a file's
path can be found before extracting. Archives store length-prefixed null-terminated paths;
the `2TAF`-magic `.fat` lookup indexes store hashed names (no readable paths).
