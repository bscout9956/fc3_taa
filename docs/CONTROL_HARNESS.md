# CONTROL_HARNESS — living reference for `tools/ctl/fc3_ctl.py`

The one entry point for launching-adjacent game work: state detection, menu navigation,
and input injection for Far Cry 3 through the TAA proxy. `archive/INPUT_INVENTORY.md` is the
historical record of how the input methods were verified; this document is the current
contract. Every claim below was re-verified live on 2026-12-26 (runs B–E, evidence in
`evidence/ctl_overhaul/`) unless marked otherwise.

Run everything with the harness venv, by path (AGENTS.md):

```bash
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py <cmd> <pid> [args]
```

The pid is the **game** process (`tasklist /FI "IMAGENAME eq farcry3_d3d11.exe"`), not
the pid printed by `launch_game.ps1` (that is the launcher). The first pid seen right
after launch can be a transient bootstrap process that dies seconds later — a pid must
survive two consecutive observations before you act on it. A harness command given a
dead pid exits 4 immediately; that is correct behavior, not a hang.

## Commands

| Command | Sends input? | Semantics |
| --- | --- | --- |
| `status <pid> [--json]` | no | Both state routes (memory read + proxy section), agreement verdict, pause latch. Exit 0 when a state is readable, 2 otherwise. |
| `wait-state <pid> <main-menu\|in-game\|ready\|unknown> [--wait S] [--json]` | **no** | Poll until the state matches (`ready` = main-menu or in-game). Returns the moment it matches. Use instead of hand-rolled `status` loops. |
| `enter <pid> [--wait S]` | yes | Readiness gate → backed-off activation loop → confirm. The navigation command; see §"Navigation". |
| `key <pid> <hex-vk> [--hold MS]` | yes | One held key press, VK **and** scancode. Refuses (exit 1) any VK not in `SCANS`. |
| `click <pid> <x> <y>` | yes | SetCursorPos + parked left down/up, client-relative pixels. The verified click path. |
| `look <pid> <dx> <dy>` | yes | One relative mouse move in **pixels** (not degrees). Requires in-game (exit 2 otherwise). |
| `menu-click / menu-drag / menu-wheel / menu-hover <pid> …` | yes | Absolute-normalized SendInput pointer path. See §"Pointer paths" for its verification status. |
| `turn-capture <pid> <dir> [dx]` | yes | Paced relative turn paced against a capture recorder's pair counts. |
| `geometry <pid>` | no | Window DPI, awareness, monitor scale, client size/origin in physical pixels. |
| `wait-idle <pid> [seconds]` | no | Wait for a desktop input gap of `seconds`; 90 s search ceiling. |

## Exit codes and what to do for each

| Code | Meaning | Agent rule |
| --- | --- | --- |
| 0 | success / state confirmed | proceed |
| 1 | usage error (bad args; `key` vk not in `SCANS`) | fix the call; extend `SCANS` if the key is genuinely needed — never send VK-only |
| 2 | timeout / state unconfirmable | **a timeout is not failure.** Capture the screen and look before retrying. For `enter`, the message includes the press count. |
| 3 | window not found / focus failed | `focus()` now steals focus programmatically (ALT tap, verified 2026-12-26); a surviving refusal is rare — check what holds the foreground, do not loop |
| 4 | game process exited | check `logs/proxy.log` / `logs/crash.log`; the process is gone, nothing to retry |
| 5 | `enter`: menu never became live | the Ubisoft Connect gate signature (AGENTS.md). Look at the screen; do not spam `enter` |

## State model — what the readout can and cannot tell you

The engine registers five state-class name objects lazily, and registration is
one-way. Two independent routes read them: out-of-process (`fc3_state.py`,
`ReadProcessMemory`) and in-process via the proxy (`src/game/gamestate.rs`, published
to shared section `Local\FC3TAA_Cam` offsets 132/136). `status` reads both and reports
`agree` / `DISAGREE`. A disagreement means the deployed DLL is not the build that
publishes state — rebuild clean and redeploy (AGENTS.md).

Exactly **three** values exist. There is no `loading` and no `paused`:

| value | means |
| --- | --- |
| `unknown` | the engine has not registered the menu names yet (pre-menu, or stuck at the UbiConnect gate) |
| `main-menu` | the menu is registered — **includes every menu screen** (main menu, STORY submenu, …); says nothing about which screen is on screen |
| `in-game` | `endofgame` registered = the world flow has **started** |

Consequences you must not misread:

- **`in-game` ≠ loaded.** Verified 2026-12-26 (run B): `enter` returned 0 with
  `state=in-game` while the screen still showed the LOADING overlay
  (`evidence/ctl_overhaul/runB_ingame.png`). If you need an interactive world, wait and
  capture (`evidence/ctl_overhaul/runB_world.png` shows the loaded hut ~15 s later).
  The readout has no loading value; vision or a settle wait is the only load-complete
  signal.
- **`pause` is a one-way latch**: "pause menu opened at least once this process",
  never "paused right now". Current-pause detection remains an open problem.
- **The menu state does not distinguish screens.** `main-menu` covers the main menu
  *and* the STORY submenu *and* anything else menu-side. The harness cannot tell which
  screen is on screen; only a capture can.

## Timing model — poll first, ceilings are ceilings

- Every wait in the harness is a **poll with a ceiling**, never a fixed sleep. The
  command returns the moment its condition confirms; the ceiling (`--wait`, default
  90 s) is the budget for the *worst* run, not the expected one.
- **Run-to-run timing fluctuates and must not be assumed stable.** Measured 2026-12-26:
  the menu's *input acceptance* warm-up was ≤10.5 s in run C and >19.7 s in run D;
  `enter` confirmed in-game at 10.4 s (run B, warm menu) and 25.7 s (run E, 4 presses).
  A timing that worked in one run proves nothing about the next.
- **Menu registration ≠ menu input acceptance.** The state leaves `unknown` when the
  names register, but the menu can ignore injected Enter for further seconds
  (runs C/D). `enter` therefore does not treat "menu ready" as "press now works"; it
  presses on a backed-off schedule and re-checks state between presses.
- The fast path is real: if the state is already `in-game`, `enter` returns 0 in ~0.1 s
  having sent **nothing** (run B). If you can independently confirm the menu or the
  world, do not pay for navigation.
- Poll intervals are 0.5 s for the first 10 s of a command, then 1.5 s.

## Navigation (`enter`)

Phases, one shared `--wait` ceiling:

1. **Readiness gate** — poll until state ∈ {main-menu, in-game}. Already in-game → 0,
   no input. Never live by the ceiling → 5 (UbiConnect gate; look at the screen).
2. **Focus** — verified foreground (poll-confirmed, see §"Focus").
3. **Activation loop** — the menu is a **chain of screens** (main menu → STORY submenu
   → world); each screen needs its own activation. Presses land on
   `PRESS_SCHEDULE_S` = 0/3/7/12/20/30/45/60 s after menu-ready, with a state re-check
   between presses, stopping the moment the state leaves main-menu. Dropped presses
   during warm-up and the extra screen are absorbed by the same loop; every press is
   logged with its elapsed time and state.
4. **Confirm** — poll until in-game or the ceiling; exit 2 with the press count and a
   "capture the screen, see where the menu is parked" instruction.

**Precondition:** a save must exist. The submenu's default highlight is CONTINUE
(verified: `runC_menu_now.png`), so the loop's presses advance CONTINUE → world. On a
save-less install an extra press could activate NEW GAME — never run the loop blindly
there (AGENTS.md hard rule).

## Input rules (the hard-won ones)

- **VK *and* scancode, always.** `SCANS` is the table; `key` refuses unmapped VKs
  (exit 1) instead of silently sending `wScan=0`, which is a coin flip through the
  raw-input path. Extend the table; never bypass it. (Fixed 2026-12-26: the old digit
  row was off by one and Shift/`]`/`-`/`=` were wrong; `look_around.py`'s space scancode
  was the backtick scan.)
- **Hold keys.** Down and up are separate SendInput calls with a hold between (the
  proxy's 20 ms poll and the game's buffered ring only see held presses).
- **Focus is verified, not assumed.** `focus()` polls `GetForegroundWindow` for up to
  2 s and re-asserts once after that window — activation can lag. The mechanism that
  actually steals focus is a **synthetic ALT tap** (`keybd_event` 0x12 down+up), which
  releases the foreground lock for one `SetForegroundWindow` call; it is sent
  unconditionally whenever the game is not already foreground (and again on the
  re-assert). `AttachThreadInput` alone is *not* sufficient: verified 2026-12-26,
  against a desktop foreground the attach succeeded but `SetForegroundWindow` returned
  False, while ALT-tap + `SetForegroundWindow` returned True. End-to-end, `focus()`
  stole focus back from the desktop in 0.26 s. The ALT tap travels the system input
  stream, so it is visible to whatever app owns the foreground. A refusal that survives
  the re-assert is a real failure (exit 3) — do not retry in a loop.
- **SendInput only.** `PostMessage` and `keybd_event` do not reach the game's input
  path (archive/INPUT_INVENTORY.md). Home (HUD toggle) is the cheapest live proof that injected
  keyboard input arrives (verified 2026-12-26, `dbg_f10_hud.png`).
- **DPI awareness** is set at module load (PER_MONITOR_AWARE_V2); all coordinates are
  physical pixels matching `mss`/`capture.ps1`. `geometry` prints the live mapping.

## Pointer paths — verification status (2026-12-26)

- `click()` (SetCursorPos + parked down/up): the historically verified click path
  (archive/INPUT_INVENTORY.md). Still the recommended way to click when you know coordinates.
- `menu-*` (absolute-normalized SendInput move): **inert at the main menu; verified on
  the in-game world map (2026-12-26).** At the main menu, injected absolute moves moved
  the hardware cursor (`GetCursorPos` confirmed exact targets) but produced no menu
  highlight, cursor or selection change; a SetCursorPos click on STORY likewise did
  nothing; arrow keys did not move the selection; Enter did. The main menu appears
  keyboard-driven with fixed default highlights, so navigate it with `enter`/`key`/`click`
  and confirm with captures. On the **in-game world map** all three `menu-*` paths are
  **verified** (`evidence/minimap/`): `menu-hover` yields a name tooltip after a ~2.5 s
  settle, `menu-wheel` zooms (+ in / − out / 0 re-centres on the player), and `menu-drag`
  pans (drag right = pan west) — full procedure in `docs/OPS.md`.

## Recipes

```bash
P=<stable game pid>
# cold start -> world, one command, no agent-side retries:
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py enter "$P"
# already in the world? fast path returns 0 in ~0.1 s having sent nothing.
# waiting for a save load to finish (no input):
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py wait-state "$P" in-game --wait 180
# waiting for the menu to exist before anything else:
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py wait-state "$P" ready
# machine-readable state:
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py status "$P" --json
# in-game camera/walk (pixels, held keys):
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py look "$P" 400 0
./harness/.venv/Scripts/python.exe tools/ctl/fc3_ctl.py key "$P" 0x57 --hold 800   # W
```

After `enter` returns 0, the world may still be loading (§"State model") — capture
before judging rendering.

## Evidence index (`evidence/ctl_overhaul/`, 2026-12-26)

| file | proves |
| --- | --- |
| `run1_enter_earlyfire.txt` | dead/transient pid → exit 4 in 0.1 s, no spam |
| `runB_enter.txt`, `runB_ingame.png` | enter confirms at 10.4 s; readout says in-game while screen still LOADING |
| `runB_world.png`, `runB_world_after_look_walk.png` | world loaded ~15 s later; `look` + held W visibly change the view |
| `runB_status_ingame.json` | both state routes agree in-game |
| `runC_enter_earlyfire.txt`, `runC_menu_now.png` | menu registered at +2.5 s but ignored Enter; parked in STORY submenu after two presses |
| `runD_enter_earlyfire.txt`, `runD_menu_after_presses.png`, `runD_after_key_enter.png` | four presses ≤+19.7 s all dropped; a later single Enter reached in-game (per-run warm-up variance) |
| `runE_enter_earlyfire.txt`, `runE_ingame.png`, `runE_status_ingame.json` | backed-off schedule absorbs warm-up: in-game at 25.7 s after 4 presses; world confirmed visually |
| `dbg_f10_hud.png` | injected keyboard input reaches the process (HUD opens) |
| `dbg_after_abs_hover.png`, `dbg_after_rel_move2.png`, `dbg_click_story.png`, `dbg_hover_story.png` | main-menu mouse inertness: hardware cursor moves exactly, menu never reacts |
| `menudiff_A/B` (temp copies) | arrow keys do not move the menu selection |