# CONSOLE - the proxy-side ImGui console (backtick)

An in-game overlay console for the TAA proxy, toggled with the **backtick** key
(`` ` ``, VK_OEM_3 / scan 0x29). **Off by default:** the console is absent unless
launched with `FC3_TAA_CONSOLE=1` (startup-latched, `cfg::console_enabled`). Use
`tools/build/launch_game.ps1 -Console` to set it: the launcher wipes inherited
`FC3_TAA_*` values at startup, so a shell-set variable is cleared unless the flag
re-adds it. It
lives in `src/console.rs` and shares the
F10 HUD's single Dear `ImGui` session (one context, one draw pass on the Present
thread), but is a **separate window**: the overlay stays up while either window
is visible and tears down when the last one closes.

## Scope: proxy knobs + engine command bridge

The console drives the **mod's own** knobs (`cfg` shared section, resolve /
gamepatch runtime toggles) and prints proxy state. Since 2026-12-27 it also
bridges to the engine's console command manager through the explicit
`game <cmd...>` command (see `src/game/console_bridge.rs`).

What research established (Ghidra, 2026-12-27, `logs/ghidra_console_exec*.txt`):

- The FC3 in-game console UI is a developer/editor surface gated behind the
  `FCXConsole` game mode; retail single player never loads `ConsoleUiService`
  (see `docs/FCXCONSOLE.md`). The Lua `DoConsoleCommand` native is stubbed in
  the retail bin (`33 c0 c3`).
- **But the command machinery underneath is fully present and runtime-callable:**
  `FCS_Server_ExecuteConsole(const wchar_t*)` is a real PE export of
  `FC3_d3d11.dll` (ord 455) that hands the string to the console command
  manager's executor `FUN_1163f760`. The executor runs in retail SP — the
  startup queue drain (`-execline`/`-exec`, proven working with `screenshot`)
  calls it per line, in-game callers exist (59 call sites), and it has no
  execution-side developer gating (its only strings are `help` and
  `Unknown command: %s`). The dev-only flag is consumed at *registration*,
  not execution. See `docs/LAUNCH_COMMANDS.md` for the full record.

Bridge contract (fail-closed, `daylight.rs` pattern) — **removed 2026-12-27**:
resolve the export via `GetProcAddress` (no hardcoded RVA), verify the 16-byte
prologue against the researched build, and require the manager global
(`DAT_12829ba8`, RVA `0x2829ba8`) to hold a readable object pointer — anything
else was an error, never a direct call. The call is synchronous and void: the
engine's console output is hidden in retail SP, so the proxy could only report
*dispatch*, not the command's result. Live testing confirmed dispatch returns
cleanly but produces no observable engine effect (below), so the bridge
(`src/game/console_bridge.rs` + the `game` command) was deleted; the
startup-queue path remains the only working engine command mechanism.

**Runtime status (2026-12-27): dispatch verified, but no verified engine-side
effect in-game.** In-game test (pid 19492, evidence `evidence/console/02_run2.png`,
`03_frozen.png`): an unknown command (`game screen`) dispatched and returned
immediately; `game screenshot` echoed into the console but **never returned** -
no result line, the proxy log cadence stopped mid-frame (frame 5560), the
window froze, and the process stayed alive and nearly idle until killed. The
engine's frame-synchronous commands (at least `screenshot`) appear to require
the logic/main thread, which the Present thread is not; the startup queue
drain works because it runs pre-Present.

**Command registry & dispatch architecture (2026-12-27, Ghidra passes 5-8 +
live walk - resolves the earlier "screenshot family only" error):** the retail
SP console manager (ctor `FUN_1163d160`) holds commands in **two containers**,
populated by **two registration paths**:

1. **Cvar elements - 378, sorted list at `mgr+0x54`.** The global list
   (`DAT_12829bac`) is walked by the manager ctor; each node's `vt[1]`
   (`FUN_10069240` int / `FUN_100693f0` double) calls the get-or-create
   `FUN_1163c8b0`/`FUN_1163cac0`, which inserts into the sorted list
   (`FUN_10132a30`) and stores an int/double value + help string. Live walk
   (`research/walk_console_commands.py` -> `logs/walk_console_commands.txt`)
   counts **378**: `gfx_*`/`dbg_*`/`snd_*` debug cvars plus commands like
   `dumpConsoleCommands`, `dumpStreams`, `cheat_pause_step/toggle`, `crash`,
   `lightUI`, `EnableAllAbilities`, `gfx_Wireframe`, `gfx_disableFog`,
   `gfx_disableLighting`, `debug_GlobalTimeScale`. Node layout: vtable @+0x00
   (int `vtA` @0x11f3d9e0 / double `vtB` @0x11f3d9e8 - overlapping windows on
   one array), name @+0x04, refcount @+0x08, above @+0x0c, next @+0x10,
   payload @+0x14.

2. **Commands - ~42, BST at `mgr+0x3c`.** Registered by `FUN_1163d890` (thin
   wrapper) -> `FUN_1163c630`, which inserts via `FUN_10132780` into the BST
   at `mgr+0x3c` (lookup `FUN_1014bc70`, dispatch `FUN_1163f140` with argument
   conversion). Each command node carries its own vtable+handler pair. The
   catalog (registration sites `FUN_1176b760` + the IGE/AI/quit groups):
   - **capture:** `screenshot`, `screenshot_with_hud`, `snapshot`,
     `snapshot_viewport`, `render_menu_only`, `console_dump_elements`, `clear`
   - **gfx toggles:** `gfx_disable_ssao`, `gfx_disable_ambient`,
     `gfx_disable_shadow`, `gfx_disable_water_reflection`,
     `gfx_disable_artistic_post_fx`, `gfx_disable_motion_blur`,
     `gfx_disable_DOF`, `gfx_showfps`, `showFps`
   - **cheats:** `cheat_godmode`, `cheat_UnlimitedAmmo`
   - **debug/QC:** `qc_showmem`, `qc_showmemvram`, `qc_showbudget`, `budget`,
     `qc_showsectors`, `secto`, `qc_showplayerpos`, `g_minimapFOWActive`
   - **realtree:** `rt_leavesratio`, `rt_leavesshadowratio`
   - **resources:** `evict_resources`
   - **session:** `quit`, `quitToMainMenu`
   - **IGE (in-game editor):** `ige_render_collection_thumbnails`,
     `ige_render_object_thumbnails`, `ige_import_map`, `ige_fix_bbox_bug`,
     `ige_generate_full_maps`, `ige_gamemode`, `ige_generate_minimap`,
     `ige_highlight`
   - **AI:** `ai_recastdyn_cmd`, `ai_radar`, `ai_recast_cmd`

**Why the silent no-ops happen:** names like `stats`, `draw_method`,
`set_debug_fov`, `screen`, `set_health` exist as strings/dispatcher entries in
the binary's dev command table (`.rdata` ~0x1fdae54, cataloged in
`docs/LAUNCH_COMMANDS.md`) but are **not registered** in either retail SP
container - the executor's lookup finds nothing and returns quietly (the
"Unknown command: %s" line goes to the hidden console). `stats` has zero code
references anywhere in the binary (pass 6 xref scan), confirming it is dead.
The earlier claim that "the registry holds only the screenshot family" was
wrong; the registry is rich, those specific names are simply not in it.

**Dispatch & the screenshot hang:** the executor (`FUN_1163f760`, reached via
`FCS_Server_ExecuteConsole` and the startup-queue drain) tries, in order: flat
array prefix lookup (`FUN_1163bcd0`, reads `mgr+0x8c`), a `#`-prefixed branch
(`FUN_11626090`), the `mgr+0x3c` BST (`FUN_1163f140`), the `mgr+0x54` list
(`FUN_1163d710` help), then "Unknown command". `screenshot` is in the BST and
its handler (`FUN_1176a000`, vt slot `FUN_10579590`) is frame-synchronous, so
dispatching it from the Present thread deadlocks (evidence `03_frozen.png`);
the startup-queue drain works because it runs pre-Present on the init thread.

**Live test (2026-12-27, pid 8876, evidence `evidence/console/live_before.png`,
`live_after.png`, `live_after_crop.png`):**
(a) the flat array `mgr+0x8c` is **empty** in retail SP (arr=0x101075c8,
count=0) - the `FUN_1163bcd0` prefix-lookup path is vestigial; real dispatch
falls through to the BST (`mgr+0x3c`, commands) and the sorted list
(`mgr+0x54`, cvars).
(b) `game gfx_Wireframe 1` **dispatched and returned** from the Present thread
(console line `engine command dispatched: gfx_Wireframe 1`, no hang - unlike
`screenshot`), but produced **no visible effect**: the scene rendered
identically before/after. (c) `game gfx_showfps 1` (a BST command, `mgr+0x3c`)
likewise **dispatched and returned with no visible effect** - no FPS counter
appeared (`evidence/console/live_showfps.png`). So neither the cvar path
(`mgr+0x54`) nor the BST command path applies an observable engine effect from
the Present thread, even though dispatch returns cleanly. The executor reaches
its lookup/dispatch machinery (hence the clean return) but the effect is not
applied - the commands are registered yet gated/no-op in retail SP, or the
`mgr+0x54` path is help/lookup rather than value-setting.
**Verdict: the bridge is safe (no hang) but produces no observable engine
effect in-game; the only proven engine side-effect remains the startup-queue
`-execline`/`-exec` path (the screenshot family wrote files that way). The
bridge was therefore removed (2026-12-27, user decision): `console_bridge.rs`
and the `game` command are deleted. The startup-queue path remains the only
working engine command mechanism.**

## Threading contract

Same as the HUD (`src/hud.rs`): all `ImGui`-adjacent state is a `thread_local` on
the Present thread; `console::draw` is called from `hud::frame` while the context
is current, and commands execute synchronously on that thread (which is also
where the `gamepatch` overrides must run). The only cross-thread surface is
`CONSOLE_VISIBLE`, an atomic written by the key-poll thread and read by
`render_frame`'s session gate. The backtick toggle is gated on the game window
being the foreground window (`game_foreground()`), because `GetAsyncKeyState` is
global and a backtick typed in another app must not toggle the console.

## Input handling notes (verified 2026-12-26)

- **Text** arrives as WM_CHAR. The game's message pump does translate keys, so
  the proxy must *not* call `TranslateMessage` itself (doing so doubled every
  character - the "dduummpp" bug).
- **Up/Down history** is intercepted at the message drain
  (`console::intercept_history_key`) *before* the WM_KEYDOWN reaches the ImGui
  backend, so the focused text field can't eat the arrows as caret movement.
  History works while the input box is focused.
- **Recall display**: `ImGui::InputText` caches its own text and only reads the
  caller's buffer when it first sees a widget id. A history recall therefore
  bumps a generation counter (`gen`) used in the widget id, forcing the widget to
  re-read the buffer so the recalled entry actually displays.
- **Focus**: Enter re-arms keyboard focus on the input (the caret stays on the
  blinking marker after a command), and opening the console focuses it via
  `FOCUS_NEXT`.
- **Auto-scroll**: an `auto-scroll` checkbox toggles it; scrolling the output by
  hand (wheel/drag) turns it off so the reading position is respected, with no
  snap-back on the detection frame.
- **History is per-session** (not persisted across launches), by design.
- Startup-only env flags (`FC3_TAA_CONSOLE`, `FC3_TAA_CRASHLOG`, `FC3_TAA_DUMP`,
  `FC3_TAA_HUDTEST`, `FC3_TAA_NOHOOKS`) are latched at launch and are *not*
  console commands; `FC3_TAA_CONSOLE` arms the console itself, and the others are
  listed in `help` instead.

## Commands

Toggle commands accept `name [0|1|on|off|true|false|yes|no]`; with an argument
they set it, without one they flip it. Result lines are coloured by value
(`true` green, `false` red).

| command | arg | effect |
| --- | --- | --- |
| `help` / `?` / `h` | `[cmd]` | list commands, or usage for one |
| `clear` | - | clear the output ring |
| `dump` | - | print all cfg values + proxy state |
| `hud` | - | toggle the F10 HUD |
| `pause` | - | pause/resume the resolve (F9 equivalent) |
| `taa` | bool | enable/disable TAA (clears history on change) |
| `cyclic` | bool | cyclic resolve mode |
| `weaponmask` | bool | weapon-mask acceptance |
| `forceaccept` | bool | force-accept depth candidates |
| `ringlog` | bool | ring-log diagnostics |
| `validate` | bool | per-capture validation (costly) |
| `jitter` | bool | jitter toggle |
| `cam` | bool | camera watch |
| `diag` | bool | general diagnostics |
| `vsample` | bool | velocity-sample toggle |
| `fxaa` | bool | FXAA override (game override) |
| `motionclarity` | bool | motion-clarity toggle |
| `staticedge` | bool | static-edge trial |
| `motionedge` | bool | motion-edge coverage diagnostic |
| `jpat` | `halton`\|`rook` | select a jitter pattern |
| `showdepth` | `<0-5>` | depth debug field |
| `skygeom` | `<float>` | sky-onto-geometry history acceptance |
| `hw` | `<0-1>` | history weight |
| `dt` | `<float>` | depth threshold |
| `posw` | `<float>` | position-weight tolerance |
| `depthrange` | `<5-200>` | depth debug range (reopens counter) |
| `logbudget` | arg | proxy log line ceiling |
| `motionvec` | `[0\|1] [radius 1-8]` | object motion vectors (opt-in) |
| `postfx` | `<effect 0-3> <mode 0-2>` | post FX override (blur/DoF/FXAA) |
| `game` | `<cmd...>` | run an engine console command (e.g. `game screenshot`, `game stats 3`) |

## Validation

Visual evidence in `evidence/console/`: open state, checkbox row, output fill,
and the history-recall display (`14_gen_fix.png`, `15_final.png`). Build via
`tools/build/build.ps1 -DeployGame` (single `d3d11.dll`, md5-differs check).

**Engine-bridge session (2026-12-27, pid 5668 / 19492):**

| # | What | Result | Evidence |
| --- | --- | --- | --- |
| 1 | `game screenshot` with a wrong prologue const (transcription bug: `c7 45 fc …` written as `c7 00 00 …`) | **fail-closed gate fired**: "does not match the verified build — refusing to call"; live-module probe (`research/probe_console_export.py`) confirmed the true bytes and a non-null manager slot; const fixed | `01_console_crop.png` |
| 2 | `game screen` (garbled by interleaved user keystrokes) | dispatched and returned immediately (unknown command to the engine) | `02_run2.png`, `02_console_crop.png` |
| 3 | `game screenshot` (user-typed, clean) | **hung the Present thread**: echo shown, no result line, proxy log cadence stops at frame 5560, window frozen, process alive/idle until killed | `03_frozen.png` |
| 4 | `game stats 3`, `game draw_method 1`, `game set_debug_fov 120` (user-typed, in-world) | all dispatched and returned (no hang), **no visible effect** — registration hypothesis pending the `console_dump_elements` file probe | user-provided paste in session (not archived; the `04` capture missed a silent mid-frame process exit, see row 5) |
| 5 | session end (pid 26976) | silent mid-frame exit (proxy log ends at frame 6029, no WER) — same signature as the first spontaneous death (pid 5668, frame 14430); environment instability, not bridge-related (the three dispatches returned before it) | `logs/proxy.log` tail |

Open item: whether a safe non-Present-thread dispatch exists for
frame-synchronous commands (`screenshot`). The registration half is settled
(2026-12-27): the retail SP registry holds only the screenshot family; the
cataloged dev commands are not registered and the executor silently no-ops on
unknown names through every dispatch path. Both tracked in `docs/CONSOLE.md` /
`docs/LAUNCH_COMMANDS.md`.