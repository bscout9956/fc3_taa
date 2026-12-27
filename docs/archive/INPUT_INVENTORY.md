# INPUT_INVENTORY — every harness/script that sends input to FC3

Compiled 2026-12-09 for the input-automation consolidation goal. Each entry: mechanism,
what is *verified* to reach the game, and the failure modes already hit. Sources are
inline; "verified" means recorded in this repo's docs/evidence, not assumed.

> **2026-12-10 (refactor step 7):** the superseded input scripts and the state-reading RE
> probes (`memscan.py`, `stateprobe.py`, `vtscan.py`) named below were moved from `tools/`
> to `research/` (see `research/README.md`). `tools/` paths in this document refer to their
> pre-archive location. The live harness is `tools/ctl/fc3_ctl.py` + `tools/ctl/fc3_state.py`.
>
> **2026-12-26:** the living contract for the harness (commands, exit codes, state model,
> timing model, pointer-path verification status) is `docs/CONTROL_HARNESS.md`. This file
> remains the historical record of how each input method was verified; where it and the
> living doc disagree, the living doc wins.

## How FC3 actually receives input (the ground truth everything else keys off)

From `GHIDRA_FINDINGS.md` §9 and `CURRENT-ISSUES.md` §"input leak" (both verified in Ghidra):

- `FC3_d3d11.dll` imports **no `GetAsyncKeyState` and no RawInput**. Keyboard arrives via
  buffered `IDirectInputDevice8::GetDeviceData` (20-byte `DIDEVICEOBJECTDATA` × 256);
  mouse via a per-frame `GetCursorPos` + `ScreenToClient` poll.
- DirectInput's ring is filled by the raw-input path, so **SendInput reaches the game**
  (it injects into the raw-input stream); message-based injection (`PostMessage`,
  `keybd_event` in practice) does not.
- Keyboard reader function: `FUN_1160e140`, file RVA `0x160e140` (image base `0x10000000`).
  The proxy's `gamepatch.rs` stubs it with `ret 4` while the HUD is open — proof the
  address is real and writable.
- Input class strings in `.rdata`: `CInputDriverKeyboard` (push @ `0x000c0489`),
  `CGSFInputManager` (`0x00db9e41`), `CMouseInputData` (`0x011ba39`→`0x0011b539` in
  FC3.dll; RVAs are per-module — use FC3_d3d11.dll values from GHIDRA_FINDINGS §9 table).
- Keyboard/mouse are DirectInput; gamepad is XInput ordinals 2/3.

## The scripts

### tools/get_in_game.py — vision-driven menu path (the incumbent)
- Mechanism: pure Python `ctypes` SendInput. `focus()` = EnumWindows→SetForegroundWindow.
- Mouse-only: STORY row hit-box swept by x (470–620) with screenshot-diff change
  detection against a no-input baseline (menu column box only — the news carousel
  animates and out-diffs real changes). CONTINUE → fallback hover + SELECT button.
- Hard-won rules encoded in it:
  - Move must be **separated** from button down/up (a batched move+down+up only ever
    *hovered*; the game samples cursor position on its own frame).
  - Clicking CONTINUE directly does not select; hover + SELECT does (older note) — but
    newer runs select CONTINUE directly once the cursor is parked first.
  - F10 press: down and up in **separate** SendInput calls (proxy polls at 20 ms).
- Status: works, but needs vision (sweeps + diffs).

### tools/ui_click.py — click + capture helper
- Three click paths in one file:
  - `click()`: SetCursorPos + `mouse_event` (down/up 50 ms apart, no-op move first).
  - `click_post()`: PostMessage WM_LBUTTONDOWN/UP — **ignored by the game**
    (get_in_game.py header; DirectInput ring is filled upstream of the queue).
  - `click_sendinput()`: absolute normalized over virtual desktop; `settle_ms` splits
    move from buttons.
- `press_key()`: `keybd_event` — **does not reach** the game (raw-input comment).
- SendInput key path uses hardware **scancodes** (e.g. 0x0D Enter).
- **Verified working**: `ui_click.py <PID> 0 0 --key 0x0D --mode sendinput --settle 800`
  presses Enter; "The menu is flaky — press twice. Enter works if the window is focused"
  (CURRENT-ISSUES.md, Navigate-into-the-world section). STORY click at (707, 292).

### tools/input.ps1 — generic SendInput wrapper
- Modes: key (VK names/hex), mouse (absolute), move (relative deltas), focus.
- Focus path includes `AttachThreadInput` trick to make SetForegroundWindow stick.
- Note: `-Mode key` sends down+up in one batch — fine for the game's DirectInput path
  (buffered), but **not** for the proxy's 20 ms `GetAsyncKeyState` poll (see hold_key).

### tools/hold_key.ps1 — held-key press for proxy polling
- Sends key-down, sleeps HoldMs, key-up as separate SendInput calls, so the proxy's
  marker thread (20 ms `GetAsyncKeyState` poll) observes the press.
- Exists because batched down+up in one SendInput is never seen pressed by that poll.

### tools/click_at.ps1 — SetCursorPos + mouse_event click
- Chosen after `input.ps1 -Mode mouse` (SendInput absolute over SM_CXVIRTUALSCREEN,
  4480 px wide multi-monitor) landed clicks elsewhere; SetCursorPos verified accurate.
- Emits a raw `mouse_event(MOVE)` because FC3 reads raw input for menu hovering —
  SetCursorPos alone moves the pointer without generating input the game polls.
- Note the tension with get_in_game.py's header ("mouse_event ... ignored outright"):
  both claims are recorded; menu_sweep.py exists to settle modes empirically. Treat
  mouse-as-click-path as *unresolved*, SendInput as *verified*.

### tools/probes/look_around.py — camera drive
- Relative (non-absolute) SendInput mouse moves — absolute coords are ignored by a
  captured mouse — plus held scancode keys (w/a/s/d/shift/ctrl/space) in batches.
- Verified to change the view matrix (cbuffer contents differ frame to frame).

### tools/menu_sweep.py — input-method A/B harness
- Tries post / sendinput / mouse_event against menu points, each measured vs a
  no-input baseline diff in the menu-column region. The tool built to answer
  "which method actually changes the menu" — results not archived; rerun if needed.

### Non-input neighbors (context, not input senders)
- tools/menu_probe.py — window geometry + full-res capture (coordinate-space reference).
- tools/taa_toggle.py — writes the shared section `Local\FC3TAA_Cam` (OFF_TAA_OFF=128);
  same section the new harness can use to publish state outward.
- tools/build/launch_game.ps1 — launch only; rotates nothing, sets env, Start-Process.

## Confirmed-reliable vs flaky (summary table)

| Method | Reaches game? | Evidence |
|---|---|---|
| SendInput keyboard (VK+scancode), window focused | **Yes** — Enter navigates menu; press twice (flaky) | CURRENT-ISSUES.md nav section |
| SendInput mouse, move parked before down/up | **Yes** — menu selects | get_in_game.py header |
| SendInput batched move+down+up | Hover only, no select | get_in_game.py click() docstring |
| keybd_event | **No** | ui_click.py comment |
| PostMessage WM_LBUTTON* | **No** | get_in_game.py header |
| mouse_event click | Contested (click_at.ps1 says works, get_in_game.py says ignored) | needs menu_sweep rerun |
| Injected keys vs proxy GetAsyncKeyState poll | Works **only** if held ≥ poll interval, separate calls | hold_key.ps1 |
| Relative mouse move | Yes (camera turns) | look_around.py |

## RE findings: engine game-state machinery (2026-12-09, static pass)

All offsets below are **file offsets** in `FC3_d3d11.dll`; `.rdata` RVA = file off + `0x1a00`,
`.text` RVA = file off + `0xc00`, Ghidra address = `0x10000000` + RVA. Delta `0x1a00`
validated against the known `CInputDriverKeyboard` push xref (GHIDRA_FINDINGS §9).

State class / API names found in `.rdata`:

| name | file off | code xref (push imm32, file off) |
|---|---|---|
| `CGRQueryIsGameInMainMenu` | `0x1f8a630` | `0x264869` → Ghidra `FUN_10265450` |
| `CGRQueryIsGameInProgress` | `0x1f8b454` | `0x2685d9` |
| `CGRQueryIsGameInLobby` | `0x1f8b2b0` | — |
| `CFCXGRStatePause` | `0x2013360` | `0x5248f9` → Ghidra `FUN_105254e0` |
| `CFCXMainMenu` | `0x1fb2ad4` | `0x41ba39` (not in a defined function) |
| `CPauseService` / `CFCXPauseService` | `0x1fdab68`/`0x1fdab78` | `0x3a09e9` / `0x3a0a29` |
| `CGRState` / `CGRStateIdle` | `0x1f43fc4` / `0x1f43fdc` | `0xa5853` |
| `CGRStateSingle`, `CGRStateLoad`, `CGRStateLoadWorld` | `0x1fd5fe4`, `0x1f94f4c`, … | `0x38dd49`, `0x294519` |
| `CFCXGRStateLobby`, `CFCXGRStateMultiMenu`, `CFCXGRStateLoadPlayer` | `0x1f94ff8`, `0x1f9505c`, `0x1fdabc4` | — |
| `enumGameState` / `selGameState` | `0x1feffd0` / `0x1feffc0` | `mov eax` sites `0x11873e2` |
| `IsPaused` | `0x1f5f400` | `mov eax` sites `0x1382c5c`, `0x1604208` |

Reading so far (**inferred**, pending decompile confirmation):

- `CGRQueryIsGameInMainMenu` / `InProgress` are GSF API bindings — the engine already
  exposes exactly the queries the harness needs; the push site is the API registration
  function, and the registration table entry next to it holds the implementation pointer.
- The `CGRState*` hierarchy is the game's state machine: `CGRStateIdle` (menu-ish),
  `CGRStateLoad`/`LoadWorld` (loading), `CGRStateSingle` (singleplayer world),
  `CFCXGRStatePause` (paused). A live instance of one of these classes is a direct
  runtime state signal — its vtable pointer is static in the DLL's `.rdata`, so process
  memory can be scanned for instances (memscan.py approach) once the vtable addresses
  are pinned down.
- `IsPaused` has two `mov eax, <ptr>` sites — likely CGFuel/property accessors.

Tooling added: `tools/ghidra_state.java` (headless trace of the sites above),
`tools/ghidra_diag.java` (layout probe). Ghidra 12.2 headless runs fine on JDK 25 with
Java postScripts; `DecompInterface` uses `dispose()`, not `close()`.

### Phase 2–3 results (Ghidra, verified)

- The name-push sites are **GSF name-object accessors**, not implementations:
  `FUN_10265450` (IsGameInMainMenu), `FUN_102691c0` (InProgress), `FUN_105254e0`
  (CFCXGRStatePause) each lazily register the class name via the registrar
  `FUN_10038870` (which hashes the string with `FUN_11798fc0`) and return a static
  name object (`0x1287ee5c`, `0x1287ef58`, `0x1288bed0`).
- `enumGameState` / `IsPaused` string sites are **Lua enum-registration** functions
  (`FUN_11187b30`, `FUN_11383760`, `FUN_11604d90`) — binding-table plumbing, no state reads.
- **No MSVC RTTI** for the state classes: no `.?AV...@@` strings exist, so the
  type_info→vftable path is dead. The engine uses its own GSF/CClass system.
- The full state machine (`.rdata`, file offsets): `CGRStateMenu` `0x1ff43ac`,
  `CFCXGRStatePause` `0x2013360`, `CFCXGRStateSingleInGame` `0x1fdce7c`,
  `CFCXGRStateMain` `0x1fdabdc`, `CGRStateLoad`/`LoadWorld` `0x1f94f4c`/`0x1f94f5c`,
  `CFCXGRStateGameLoad` `0x1ff43bc`, `CGRStateIdle` `0x1f43fdc`, `CGRStateSingle` `0x1fd5fe4`.
- Accessor callers (phase 3): IsGameInMainMenu used by `FUN_10265570`, `FUN_10265660`,
  `FUN_10f69780`; CFCXGRStatePause name used by `FUN_10ee8b50` (likely the state
  factory/registry) — phase 4 decompiles these.
- `gibbed/Gibbed.Dunia2` (checked 2026-12-09): file-format tooling only; `bin/projects/
  Far Cry 3/binary objects/classes/` holds 422 `.binaryclass.xml` level-data class
  layouts — no runtime `CGRState*` classes; not useful for the detector.
- Phase 4: `FUN_10265570`/`FUN_10265660` are generic GSF API dispatchers (hash-tree
  lookup + vtable call), not the query implementations. `FUN_10f69780` posts events
  gated on the IsGameInMainMenu name — mission/tutorial plumbing.
- Phase 5: **`FUN_10ee8b50` is a pending-state-name query on a controller object**:
  flags `+0x60`→`CFCXGRStateEndOfGame`, `+0x61`→`CFCXGRStateGameLoad`,
  `+0x62`→`CFCXGRStatePause`; returns the state-name object's field `+0x10`.
  Its only reference is a function-pointer slot at `.rdata` rva `0x2048d20`, inside a
  run of 53 consecutive `.text` pointers starting file `0x2047278` (rva `0x2048c78`,
  Ghidra `0x12048c78`) — a candidate vtable for the state-controller class.
- Phase 6 (running): decompiling `0x10525560`, `0x10525480`, `0x105254D0` (vtable
  slots paired with state-name accessor calls) — if they are constructors they store
  the class vtable pointers, giving runtime scan targets for `tools/vtscan.py`.

### Runtime probe baseline (2026-12-09, game pid 14204, at main menu)

`tools/stateprobe.py` (new; psapi-based module lookup, WOW64-aware region walk):

| candidate | menu value | meaning |
|---|---|---|
| `DAT_1282a5bc` | `0x100dcb80` | dispatch global, non-ASLR value — suspicious, watch the diff |
| `DAT_1282a640` | `0x102ccd40` | same |
| pause name obj `DAT_1288bed0` | `0x0` | **unregistered at menu** |
| endofgame name obj `DAT_12889034` | `0x0` | **unregistered at menu** |
| mainmenu name obj `DAT_1287ee5c` | `0x68dcc030` | registered |
| inprogress name obj `DAT_1287ef58` | `0x68dcce54` | registered |
| gameload name obj `DAT_12887768` | `0x68e35dbc` | registered |
| candidate table @rva `0x2048c78` | loaded ptrs match module base | table real |
| heap ptrs to candidate table | **0** | H1 (controller object) refuted at menu |

Reading — **verified 2026-12-09** on pid 14204 (`evidence/sp_menu.json`,
`sp_ingame.json`, `sp_paused.png`, `sp_resumed.png`, `sp_pause_dump.json`):

| signal | menu | in-game | after first Esc (pause) |
|---|---|---|---|
| `endofgame` name obj | `0x0` | registered | registered |
| `pause` name obj | `0x0` | `0x0` | registered |
| `mainmenu`/`inprogress`/`gameload` | registered | registered | registered |
| `DAT_1282a5bc` / `DAT_1282a640` | `0x100dcb80` / `0x102ccd40` | unchanged | unchanged |

So the menu↔game discriminator is **`endofgame` registration** (one-way: registered
once the world flow has run). Esc was confirmed to open the real pause menu
(`sp_paused.png`) and to register the `pause` name object; registration never
un-registers, so `pause != 0` means "pause menu opened at least once", not "currently
paused". The 24 dwords around both name objects do **not** toggle across
pause/resume (`sp_pause_dump.json`), so current-pause detection needs a different
signal (candidate, unverified: camera freeze while the proxy's frame counter
advances). Keyboard path verified separately: focus + Enter×2 reached the world;
Esc/Esc opened and closed the pause menu, both via SendInput with scancodes.

Detector implemented in `tools/ctl/fc3_state.py` (read_names/classify/pause_seen) and
wired into `tools/ctl/fc3_ctl.py status|enter`.

Bitness traps hit and fixed in the probe tools (both cost a debugging round):
Toolhelp module entries and `MEMORY_BASIC_INFORMATION` both use 32-bit layouts when a
64-bit caller enumerates the 32-bit game; use `psapi.EnumProcessModulesEx` and
`IsWow64Process`-selected layouts.

## What the new harness (tools/ctl/fc3_ctl.py) inherits

1. Focus first: EnumWindows→SetForegroundWindow (+ AttachThreadInput fallback), verify
   GetForegroundWindow == game hwnd before every send.
2. SendInput only; scancodes for keys; split move from click; press Enter twice
   (superseded 2026-12-26: `enter` now runs a backed-off, state-gated press schedule —
   the menu is a chain of screens whose input acceptance warms up per run; see
   `docs/CONTROL_HARNESS.md`).
3. State detection is the missing piece — see GHIDRA_FINDINGS §9 entry points and the
   proxy's existing gamepatch on FUN_1160e140 as the RE starting point.

## End-to-end verification (2026-12-09, fresh launch, game pid 24320)

The whole chain ran on a brand-new game process, with **no vision and no mouse
fallback** — the mouse-fallback escape clause was not needed.

| step | command | result |
|---|---|---|
| launch | `pwsh -NoProfile -File tools/build/launch_game.ps1` (proxy.log rotated to `logs/proxy_e2e_prev.log` first) | pid 24320, proxy.log growing |
| menu detect | `fc3_ctl.py status 24320` | `state=main-menu`, exit 0 (`endofgame=0x0`, `pause=0x0`), shot `evidence/e2e_menu.png` |
| navigate | `fc3_ctl.py enter 24320 --wait 180` | `focused; pressing Enter x2` → `state after nav: in-game`, exit 0 |
| confirm | `fc3_ctl.py status 24320` | `state=in-game`, exit 0 (`endofgame=0x68e54c0c`), shot `evidence/e2e_ingame.png` |

`evidence/e2e_ingame.png` was inspected: real 3D world with HUD compass, no menu or
pause overlay — so the in-game classification is corroborated visually, not just by the
memory read. The earlier single-session observation (pid 14204) is therefore
**reproduced on a second process**: `endofgame` registration is a stable menu↔game
discriminator, and Enter×2 from the main menu is a stable keyboard path into the world.
## Scancode is mandatory, not optional (verified 2026-12-09, pid 14896)

The `key` command originally sent `wScan = 0`. An Esc sent that way did nothing — no
pause menu, `pause` name object stayed `0x0` (`evidence/e2e2_afteresc.png`). The same
Esc sent with scan `0x01` registered the pause object immediately
(`0x68e54d60`) and opened the real pause menu (`evidence/e2e2_paused.png`: SKILLS /
CRAFTING / LOOT RUCKSACK / …). So the flakiness reported for keyboard navigation is
**partly this**: VK-only events are unreliable through the raw-input path, VK+scancode
is not. `tools/ctl/fc3_ctl.py` now carries a US set-1 scancode table (`SCANS`) and every
send supplies both fields; `press_key` is the only path that injects keys.

## The proxy publishes the state too (verified 2026-12-09, pid 14896)

`src/game/gamestate.rs` reads the same five name objects **in process** via
`GetModuleHandleA("FC3_d3d11.dll")`, classifies with the same rule, and writes two
words into the existing shared section `Local\FC3TAA_Cam`:

| offset | word |
|---|---|
| 132 | `OFF_STATE` — 0 unknown, 1 main menu, 3 in-game |
| 136 | `OFF_PAUSE_SEEN` — 1 once the pause menu has been opened |

132/136 sit in the free gap between `OFF_TAA_OFF` (128) and `OFF_DSV` (200), so no
existing layout moves. Polled every 30th Present, and logged on change:

```
[1796978480912] gamestate: state=unknown   mainmenu=0         inprogress=0 ...
[1796978481234] gamestate: state=main-menu mainmenu=68dcc030 ... endofgame=0
[1796978485456] gamestate: state=in-game   mainmenu=68dcc030 ... endofgame=68e54c0c
```

`fc3_ctl.py status` reads both paths and reports whether they agree; on the run above
both said `in-game` (`proxy-published state=in-game (agree)`). Two independent routes to
the same answer — the section from the proxy, the memory read from outside — is the
strongest form of the confirmation the goal asks for.
