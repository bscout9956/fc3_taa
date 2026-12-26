# LAUNCH_COMMANDS - hidden command-line parameters and console commands of Far Cry 3

Research catalog of the parameters `farcry3_d3d11.exe` accepts but the retail UI never
exposes. Everything below is **statically verified** by Ghidra 12.2 decompilation of
`FC3_d3d11.dll` (2026-12-26); per-item runtime status is tracked in the matrix at the
bottom. Address convention: image base `0x10000000`; `.rdata` rva = file_offset + `0x1a00`
(see `docs/GHIDRA_FINDINGS.md`). Raw decompilation dumps: `logs/ghidra_launchcmds.txt`,
`logs/ghidra_launchcmds2.txt` (scripts: `research/ghidra_launchcmds.py`,
`research/ghidra_launchcmds2.py`, runner `research/run_launchcmds.py`).

## How arguments reach the game

1. `farcry3_d3d11.exe` is a 2 KB CRT stub that calls `RunGame(HINSTANCE, LPCSTR)`
   (DLL rva `0x6ffb70`); the LPCSTR is the full command line.
2. The startup dispatcher is `FUN_11aa2fe0` (rva `0x1aa2fe0`, 3064 B). It token-scans the
   command line and dispatches launch modes:
   `-benchmark` -> `FUN_11aa14b0`, `-host` -> `FUN_11aa0c50`, `-client`/`-quickmatch` ->
   `FUN_11aa07e0`/`FUN_11a9fc60`, `-load` -> `FUN_11aa2af0`, `-wait` -> `FUN_11aa2540`,
   otherwise -> `FUN_11aa2630` (default world/spawn launcher).
3. Token extraction is `FUN_11a1b940` (rva `0x1a1b940`): **`strstr`-based, case-sensitive,
   substring match, first occurrence wins** - not whitespace-delimited. The value following
   the token is taken as the argument; a quoted value (`"..."`) is handled specially.
   Consequence: `-exec` is also a substring of `-execline`, and `-nomouse` would match
   inside any longer word. Beware when composing arguments.
4. **Everything becomes a console command.** Extracted values (and the built-in cvar
   presets below) are copied into a console-command queue (`FUN_10002a50` = strlen,
   `FUN_10001ec0` = copy into queue buffer, `FUN_10037dc0` = append) and executed by the
   console system once the engine is up. Error strings ("Invalid parameters for -benchmark...")
   go through the same queue.
5. `-skipintro` is additionally re-checked against the *real* command line at world start
   by `FUN_10ee6510` (rva `0x10ee6510`, vtable call -> `strstr("-skipintro")`); the
   installed `FarCry3NoIntro.asi` does its own `strstr` on the same line.

## Parameter catalog

### Console injection (the most useful group)

| Parameter | Semantics | Evidence |
| --- | --- | --- |
| `-execline "<cmd>"` | Repeatable; each value is queued as a console command. Quoted values supported. | `FUN_11aa2fe0` loop @ `0x11aa3055` |
| `-exec <batchfile>` | Batch file; each line queued as a console command (lines pass through a byte-remap table `DAT_120b8680`). Repeatable. In-game equivalent: `exec <batchfile>` / `runbatch <batchfile>`. | `FUN_11aa2fe0` @ `0x11aa3144`; console table `Game:Exec(%%)` |
| `-logFile <path>` | Redirects the game log to a file (parsed in the input-param handler, value consumed via `FUN_11a1b940` + `FUN_11aa0550`). | `FUN_11aa0670` @ `0x11aa0670` |

### Startup / cvar presets

| Parameter | Effect (queued console commands) | Evidence |
| --- | --- | --- |
| `-quickstartup` | `gfx_NoLaunchCountdown 1`, `gfx_NoPostRoundCountdown 1`, `gfx_NoPreRoundTimeOut 1`, `multi_DisableInitialSpawnDelay 1`, `hack_loadOutIsWaitingForMissionBlocks 0` | `FUN_11aa2fe0` @ `0x11aa326a` |
| `-debugFramerateCameras` | `starMatch_with_debugCameras 1`, `multi_SkipIntroMovie 3` | `FUN_11aa2fe0` @ `0x11aa32f0` |
| `-demoType Demo` | `cheat_GodMode 2` (StageDemo) + spawn profile `-world=fc3_main -spawnpos=333.63,964.5,124.465 -spawnangle=0.0,0.0,0.0` | `FUN_11aa2fe0` @ `0x11aa3731..3799` |
| `-demoType Gamescom` | spawn profile `-world=fc3_main -spawnpos=-857.626,2317.1,119.752 -spawnangle=0.0,0.0,-20.0` | same |
| `-skipintro` | Skips intro movies (consumer at world start; ASI also reacts) | `FUN_10ee6510` |
| `-tracking`, `-trackingextension`, `-forcevip`, `-closedbeta` | Launch-context flags on the game object (multiplayer/beta leftovers) | `FUN_11aa2fe0` |
| `-runscriptindebug` | Sets a debug-script flag on the launch object (checked in several handlers) | `FUN_11aa0670`, `FUN_11aa07e0`, `FUN_11aa0c50`, `FUN_11a9fc60` |

### Input / rendering flags (handler `FUN_11aa0670`, rva `0x1aa0670`)

| Parameter | Flag offset | Notes |
| --- | --- | --- |
| `-nomouse` | +0x03 | disable mouse input |
| `-noexmouse` | +0x0d | disable exclusive mouse |
| `-noabsmousecoords` | +0x0e | disable absolute mouse coords |
| `-nopad` | +0x0f | disable gamepad |
| `-nobfnotsupportedanymore` | +0x04 | - |
| `-nocompile` | +0x11 | skip shader compilation (faster startup; may break visuals) |
| `-norender` | +0x0a | **disable rendering** - breaks all visual validation; state-only runs only |
| `-disableplayersetuponquicklaunch` | +0x13 | - |
| `-zombieai` | +0x05 | - |
| `-perfhud` | +0x29 | on-screen performance HUD |

### Benchmark subsystem (launcher `FUN_11aa14b0`, rva `0x1aa14b0`, 3669 B)

Syntax (from the in-binary error string):
`-benchmark {playback|record|sectors|spawnpoints|path} -world <worldname> -map <mapname>`

| Parameter | Parse | Target field |
| --- | --- | --- |
| `-benchmark <mode>` | token validated (`FUN_10004030`); modes: `playback`, `record`, `sectors`, `spawnpoints`, `path` | benchmark config +0x18 region |
| `-world <name>` / `-map <name>` | required unless `-benchmarkinputname` present | world/map strings |
| `-spawn`, `-spawnpos x,y,z`, `-spawnangle x,y,z` | `sscanf("%g,%g,%g")`; angles deg->rad (`DAT_11f32198` = pi/180) | spawn object +0x14/+0x20 |
| `-benchmarkloop <n>` | `atoi` -> config +0x14 (loop count; default 1) | |
| `-benchmarkframeperpos <n>` | `atoi` -> config +0x1c | |
| `-benchmarkframeperturn <f>` | `atof` -> config +0x20 | |
| `-benchmarkmaxlocation <n>` | `atoi` -> config +0x24 | |
| `-benchmarkinputname <name>` | string (also relaxes the -world/-map requirement) | |
| `-benchmarkoutputname <name>` | string -> `FUN_103a1220` | |
| `-benchmarksnapshotpath <path>` | string -> `FUN_103a1220` | |
| `-benchmarkfixedframerate` | flag -> config +0x18 = 1 | |
| `-benchmarkpause` | flag -> config +0x19 = 1 **and** sets engine pause state (`DAT_12829bc0+0x58 = 1`) | |
| `-benchmarkdisableai` | flag; absence leaves `DAT_121826dd = 1` (AI on), presence clears it | |
| `-benchmarkid` | present in the string table; parsing not located in the decompiled paths | |

Playback/record artifacts land under `Saved Games\Benchmarks\` (pre-check before any
`record` run; saves and `data_win32/` stay read-only).

### Online parameters - dead on retail

`-quickmatch` (needs `-login` + (`-online` and `-password`/`-keyonline`)), `-host`
(needs `-login`), `-client` (needs `-login` or `-ip`), `-login`/`-login2..4`,
`-password`/`-password2..4`, `-keyonline` (default key string `a123456` in the table),
`-online`, `-netemulator`, `-ranked`, `-dedicated`, `-sessionuid`, `-bfname`,
`-class`, `-ip` (default `localhost`), game-mode selectors `-deathmatch`, `-coop`,
`-domination`, `-headquarters`, `-firestorm`, `-dash`. These construct network sessions
via Ubisoft services that no longer exist for retail FC3; treat as inert.
Handlers: `FUN_11a9fc60` (quickmatch), `FUN_11aa07e0` (client), `FUN_11aa0c50` (host).

## Console command catalog

Reachable in-game via the console, or headless at launch via `-execline` / `-exec`.
Table located in `.rdata` (file offsets ~`0x1fdae54`-`0x1fdc8xx`); each entry carries a
description, `Usage:` line, and a `Game:<Fn>(%%)` / `System:<Fn>(%%)` dispatcher string.

Rendering / timing:
- `SetMaxFrameRate RealFPS GameFPS` - cap update+render FPS (0 disables) - `Game:SetMaxFrameRate`
- `draw_method 1|2` - wireframe / solid - `Game:SelectDrawMethod`
- `RTSetDeltaTime dt` - bypass delta time (<=0 restores engine value) - `Game:RTSetDeltaTime`
- `SetFPCameraOffsetX/Y/Z <ammount>`, `SetWeaponCameraOffsetX/Y/Z <ammount>` - camera offsets
- `set_debug_fov <fov>` - `Game:ChangeFOV`
- `cheat_pause_toggle` - toggle cheat pause; `cheat_pause_step` - advance exactly one frame
  (candidate tool for the open pause-detection problem, AGENTS.md)
- `dumpStreams` - dump current streams; `dumpConsoleCommands` - dump registered console
  commands (useful: its output proves `-execline`/`-exec` actually executed)
- `ToggleSDKProfilingMarker`, `slowframe`, `game_status`

Game state / cheats:
- `set_health value`, `hit_me value`, `set_reinforcement_tokens value`,
  `set_weapon_reliability reliability`, `set_no_weapon_mode <0/1>`
- `teleport_to_current_objective number`
- `load_level levelname` (same as `map`), `runtests` (`System:RunTests`), `crash`
  ("crash the game (useful to test bloomberg)")
- `EndOfGame`, `InGameCredits`, `PopUpObjective <n> <msg>`
- buddy/challenge/bonus-plan commands: `add_bonus_plan`, `add_all_bonus_plans`,
  `remove_bonus_plan`, `log_active_bonus_plans`, `log_available_bonus_plans`,
  `activate_challenge`, `complete_challenge`, `set_betray_buddies`,
  `set_current_primary_buddy`, `get_current_primary_buddy`,
  `set_current_secondary_buddy`, `get_current_secondary_buddy`, `set_winning_faction`,
  `set_current_primary_buddy`
- logging: `activate_log <logname>`, `deactivate_log <logname>`
- AI debug: `aidebugtool 1` / `aidebugtool <groupID> <entity|all> 1`
- misc debug: `debug_set_player_sickness`, `debug_phonecall`, `debug_tablet`,
  `debug_SetCallVehicleType`, `debug_machetetest`, `toggle_pads`, `anim_start_recording`,
  `force_beautifier <context>`, `stats N [0|1]` (timer-group levels),
  `RTSetWindForce`, `RTGenesis`, `RTRegen`, `RTDefoliant`, `rt ??` (realtree debug help)
- batch: `exec <batchfile>`, `runbatch <batchfile>` (`Game:RunBatch`)
- capture: `screenshot`, `screenshot_with_hud`, `snapshot`, `snapshot_viewport`
  (formats png/dds/tga/hdr/jpg - `.rdata` 0x1f37614+)
- dumps: `dumpConsoleCommands`, `console_dump_elements` -> **`ConsoleElementsDump.txt`**
  (`.rdata` 0x1f3767c); `dumpStreams`

### Benchmark output artifacts (in-binary strings)

- `benchmark_sectors.log` - `-benchmark sectors` log (`.rdata` 0x204a214)
- `SpawnPoint %s (%llu)` - `-benchmark spawnpoints` report lines
- `snapshot png 1 -1 -1 %s\image_%02d.png` - `-benchmarksnapshotpath` snapshot pattern
- `%sResults\%s_%i.csv` - results CSV (`CFCXBenchmarkService`; state classes
  `CFCXGRBenchmark`, `CFCXGRStateBenchmark`, `CFCXGRStateBenchmarkWaitForLoad`)
- console help: type `?` for the full command list, `<cmd> ?` / `help` for one command

## Useful for the TAA harness (assessment)

| Candidate | Why | Risk |
| --- | --- | --- |
| `-execline "screenshot"` | **runtime-proven probe**: new `Screenshots\ScreenshotNNNN.png` in the profile dir proves startup queue execution | none (verified B2/B3) |
| `-execline "SetMaxFrameRate 60 60"` | deterministic frame pacing for capture A/B (queue executes at startup; frame cap is startup-safe) | none known |
| `-execline "cheat_pause_toggle"` / `cheat_pause_step` | frame-stepping could solve current-pause detection | untested |
| `-execline "SetFPCameraOffsetX/Y/Z ..."` | deterministic camera framing for TAA compare | none known |
| `-logFile <path>` | capture game log without the console | file path relative to game dir? TBD |
| `-quickstartup` | removes launch countdown -> faster iteration loops | none known |
| `-perfhud` | visual render-timing HUD in screenshots | none known |
| `-world <w> -spawnpos=... -spawnangle=...` | direct outdoor spawn - could replace the hut exit loop | interacts with save/load flow; must not start NEW GAME |
| `-benchmark record/playback` | frame-accurate deterministic replay = ideal TAA A/B rig | complex; writes under Saved Games\Benchmarks\ |
| `-norender` | state-only runs without GPU render | breaks ALL visual validation - do not use for capture runs |

## Game profile location

`X:\Documents\My Games\Far Cry 3\` (Documents is redirected to `X:\Documents` on this
machine - `[Environment]::GetFolderPath('MyDocuments')`):
- `GamerProfile.xml` - settings the game rewrites (RenderProfile incl. `ShowFPS`,
  resolution, quality; ProfileSpecificGameProfile; UplayProfile). The `-quickstartup`
  cvar presets are NOT persisted here - they are runtime-only console commands.
- `Screenshots\` - in-game screenshot output (jpg).
- No `Benchmarks\` folder exists yet; benchmark artifacts should create it on first
  record/playback run (pre-check before any `-benchmark record`).

## Conclusions (runtime matrix, 2026-12-26)

**argv delivery is proven alive.** `-norender` (input-flag family, `FUN_11aa0670`) is
consumed and crashes startup (0xc0000005 in a critical-section lock on an uninitialized
owner after renderer-init retries) - the parameter handlers definitely run on retail.

**But the useful knobs are inert on retail:**

| Surface | Verdict |
| --- | --- |
| Console injection `-exec <batch>` | **WORKS** - batch `screenshot` line produced `Screenshots\Screenshot0007.png` mid-run (B2) |
| Console injection `-execline "<cmd>"` | **WORKS** - `-execline "screenshot"` produced `Screenshot0008.png` mid-run (B3); queue drains at startup, before the first world frame (both captures black) |
| `dumpConsoleCommands` | executes but output is console-only - no file side effect (explains run B's "no dump") |
| `-logFile` | parsed, no file created (log subsystem inert/lazy on retail) |
| `-perfhud` | parsed, no visible overlay |
| `-world`/`-spawnpos`/`-spawnangle` | parsed, no boot-flow or spawn change (save flow wins) |
| `-norender` | consumed, startup crash (0xc0000005, `FUN_106c99b0`) - never use in visual runs |
| Online params | dead services; inert |

**Harness guidance:** `-execline`/`-exec` are a working startup console-injection
channel. Queue drains at startup (pre-world), so world-dependent commands
(`load_level`, `teleport_to_current_objective`) will not have a world yet; startup-safe
commands (`SetMaxFrameRate`, cvar sets, `screenshot` probes) are usable. Use
`-execline "screenshot"` as the headless proof-of-execution probe (new
`Screenshots\ScreenshotNNNN.png` in the profile dir). The `fc3-exit-loop` skill remains
the only reliable outdoors path. The benchmark subsystem (`CFCXGRBenchmark` state
classes) is a separate code path, untested at runtime - the only surface that could
still yield deterministic A/B rigs, but it needs a recorded input run first.

## Caveats

- Token matching is `strstr` substring: `-exec` matches inside `-execline`. When both
  concepts are needed, prefer `-exec <batchfile>` (and verify with `dumpConsoleCommands`).
- Case-sensitive; tokens are not whitespace-delimited, so argument typos fail silently
  (the dispatcher just skips unknown tokens - no error for unknown parameters).
- `-demoType StageDemo` arms `cheat_GodMode 2` - do not use for normal runs.
- The `-execline`/`-exec` queue executes *after* engine init; commands that need a live
  world (e.g. `load_level`) may run before the world exists.

## Runtime verification matrix

Driver: `research/run_launch_param.py` (launch via `launch_game.ps1 -GameArgs`, poll pid,
`fc3_ctl.py enter`, `cap_rect.py` screenshot, kill). Per-run notes append to
`evidence/launch_commands/run_log.md`. One parameter per run; game closed between runs.

| # | Args | Hypothesis | Result | Evidence |
| --- | --- | --- | --- | --- |
| A | `-perfhud` | performance HUD overlay visible in-game | **parsed, no visible overlay** - game launches and reaches in-game (hut save), but no perf stats drawn in the campaign scene; the corner "30" counter is RTSS, not the game. Flag is set on the input-param object (offset 0x29) but nothing visible consumes it in single-player. | `evidence/launch_commands/perfhud.png` (+ crops) |
| B | `-execline "dumpConsoleCommands"` | argv reaches the console queue; dump file appears | **executed, unobservable** - no `ConsoleElementsDump.txt` anywhere (bin, root, profile, ProgramData, TEMP). Superseded by B2/B3: the queue DOES execute; `dumpConsoleCommands` simply has no file side effect (console-only output). | `execline_dump.png` + file scan |
| C | `-logFile C:\vibedev\fc3_taa\logs\fc3_game_launch.log` | game log redirected to the given path | **no effect** - parsed, game reaches in-game, but no log file at the path and no new game log anywhere. | `logfile.png` + file scan |
| B2 | `-exec C:\vibedev\fc3_taa\evidence\launch_commands\probe.batch` | batch lines (`screenshot`, `dumpConsoleCommands`, `SetMaxFrameRate 60 60`) execute | **WORKS** - batch `screenshot` line produced `Screenshots\Screenshot0007.png` (black pre-world frame, mid-run). Startup console queue drains and executes batch lines on retail. | `b2_screenshot0007.png` |
| D | `-world fc3_main -spawnpos=333.63,964.5,124.465 -spawnangle=0.0,0.0,0.0` | direct outdoor spawn (hut-exit-loop alternative) | **no effect** - menu flow unchanged, same hut save spawn. Default launcher parses only `-world` (launch-context switch); spawn pos/angle belong to the benchmark/host launchers; the save-load path overrides spawn anyway. Exit loop remains the outdoors path. | `world_spawn.png` |
| E | `-norender` | flag consumed -> rendering stops | **consumed, startup crash** - game dies with 0xc0000005 in `FUN_106c99b0` (critical-section lock on an uninitialized owner) after 3 `D3D11CreateDevice` retries. Proves argv flags reach the parameter handlers; also: never use `-norender` in visual runs. | Application Error event + Ghidra symbolization |