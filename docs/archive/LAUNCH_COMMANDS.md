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
   `FUN_11aa07e0`/`FUN_11a9fc60`, `-load` -> `FUN_11aa2af0`, `-wait` -> `FUN_11aa1260` (host/client launcher -> host handler `FUN_11aa0c50`; **not** the normal launcher `FUN_11aa2540`, which is the no-network-token fallback),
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

### Editor / developer surface - dead on retail

`-editorpc` (string 0x11f31c24, second argv region beside `-language`/`-affinity`)
switches the gamer profile to `GamerProfileIGE` (`FUN_11215990`), routes the
dispatcher (0x11aa386e) to the editor launcher `FUN_11aa2310` (launch-context
flag +0x14 = 1, `multicommon` world, parses `-bfname`), and sets engine global
`DAT_1218852e`, which drives editor init in `InitDuniaEngine` (`FUN_1150d280`).
Runtime probe 2026-12-26: the engine reaches D3D11 init and then **hangs before
the main menu** (idle CPU ~0.05 s/3 s, state `unknown` on both routes, window
created but never presented); the control run without the flag reaches in-game in
~27 s, so the hang is attributable to the flag - the retail bin lacks the IGE
toolchain. The matching mode `FCXEditor` (Alias `EditorIGE`) also uses
`DefaultUiService`, so it would not arm the console even if it launched. The
in-game console exists only in the `FCXConsole` mode (`ConsoleUiService`); no
launch parameter selects it. Full study: `docs/FCXCONSOLE.md`.

## Console command catalog

**Registration status (2026-12-27, important):** the table below is the
**in-binary** command surface - strings and `Game:`/`System:` dispatcher
entries present in the dev command table (`.rdata` ~`0x1fdae54`). Most of these
are **NOT registered** in the retail SP console manager and therefore
**no-op silently** in-game (the executor's lookup finds nothing; the
"Unknown command" line is hidden). The two containers that ARE populated in
retail SP, and the exact registered names, are documented in
`docs/CONSOLE.md` ("Command registry & dispatch architecture"): 378 cvar
elements (`gfx_*`/`dbg_*`/`dumpConsoleCommands`/`cheat_pause_step`/…) plus
~42 `FUN_1163d890` commands (screenshot family, `cheat_godmode`,
`gfx_disable_*`, `qc_*`, IGE, AI, `quit`). Names such as `stats`,
`draw_method`, `set_debug_fov`, `set_health`, `teleport_to_current_objective`
below are in the binary but unregistered in retail SP - treat them as
dead unless a live walk says otherwise.

Reachable in-game via the console, or headless at launch via `-execline` / `-exec`
(where registered). Table located in `.rdata` (file offsets ~`0x1fdae54`-`0x1fdc8xx`); each entry carries a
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
| Online params | services dead, but **not inert**: the dispatcher routes `-host`/`-wait` to the host handler `FUN_11aa0c50` and `-client` to `FUN_11aa07e0`; the host handler requires `-login` and **blocks launch** with an "Invalid parameters for -host, missing (-login)" modal when it is absent (proven by `wait_bfname`, see matrix). A hardcoded `a123456` sits next to `-login` in the string table (likely a default/test password). |
| `-editorpc` | **hangs before the main menu** (D3D init OK, then idle; IGE toolchain absent in retail) - see `docs/FCXCONSOLE.md` |
| In-game console (`` ` ``) | **inert on retail SP** - only the `FCXConsole` mode loads `ConsoleUiService`; no launch parameter selects it; the Lua `DoConsoleCommand` native is stubbed (`33 c0 c3`). See `docs/FCXCONSOLE.md` |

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

## Full sweep matrix (2026-12-26)

Driver: `research/run_sweep.py` (sequential, guaranteed taskkill per run, per-run file
diff of profile + game bin + Screenshots count). Notes: `evidence/launch_commands/sweep_log.md`.
Scope: every cataloged parameter except the categorically-dead online family and
`-norender` (already proven, run E). Excluded: `-quickmatch`, `-host`, `-client`,
`-login*`, `-password*`, `-keyonline`, `-online`, `-netemulator`, `-ranked`, `-dedicated`,
`-sessionuid`, `-class`, `-ip`, game-mode selectors (`-deathmatch`/`-coop`/`-domination`/
`-headquarters`/`-firestorm`/`-dash`).

**Re-run note (2026-12-26):** the first sweep's runs 9-25 were invalidated by two
environment faults, not by the parameters: (a) a Unicode bug in `run_launch_param.py`
(a no-op `read_text`/`write_text` on `run_log.md` re-encoded em-dashes as cp1252 byte
0x97, crashing runs 10-25 on `UnicodeDecodeError`) - fixed and the log repaired; (b) a
corrupted Ubisoft Connect session (Gamestarter FATAL, `upc.exe` crash) that made the game
exit before D3D11 init for launches after 11:29:57 - `load_fake` (11:30:47) caught this
and is marked confounded above. Runs 1-8 predate both faults and stand. The 16 affected
runs were re-run after the fixes; demoType runs are deliberately not re-run (finding
stands: 3/3 modal stall). **However, 8 of those re-runs (stats3, sickness, all 6
benchmarks) are STILL confounded**: `upc.exe` kept crashing 2-3 s into their launches
(5 crash reports in the 12:55-13:05 window; 16 on 12/26 alone), so those games exited
before stabilizing (rc=4, no WER). They are marked INVALID above and need a further re-run
once Connect is healthy. The 7 runs that reached a definitive state are valid.

### Phase 1 - argv sweep

| # | Tag | Args | Hypothesis | Result | Evidence |
| --- | --- | --- | --- | --- | --- |
| 1 | `input_flags` | `-nomouse -noexmouse -noabsmousecoords -nopad -nobfnotsupportedanymore` | input flags consumed, game boots normally | **AV crash (0xc0000005)** - game process (pid 3128) dies before state becomes readable; WER dump `farcry3_d3d11.exe.3128.dmp` faults at RVA `0x15d0ba6`. All 5 flags consumed together; bisection pending to find the faulting flag. | WER dump, `sweep_log.md` |
| 2 | `nocompile` | `-nocompile` | shader compile skipped; faster boot or missing-shader visuals | **in-game (rc=0)** - boots to the hut save normally, no crash, no file artifacts; screenshot captured (visual diff not yet analyzed). | `nocompile.png` |
| 3 | `skipintro` | `-skipintro` | re-checked at world start (FUN_10ee6510); ASI masks it anyway | **in-game (rc=0)** - boots normally; intro-skip not observable in the capture (consistent with the ASI-mask hypothesis). | `skipintro.png` |
| 4 | `quickstartup` | `-quickstartup` | countdown cvars queued; no launch countdown | **in-game (rc=0)** - boots normally; no launch countdown observable. | `quickstartup.png` |
| 5 | `demostage` | `-demoType StageDemo` | `cheat_GodMode 2` + Demo spawn profile queued | **blocking modal, boot stalls** - black screen with a text-less dialog (faint FC3 logo art + lone OK button); state never became readable (`unknown` through the 120 s enter ceiling, never reached main-menu), `wait-state` timed out, harness Enter did not dismiss the dialog. Capture + kill proceeded as designed. StageDemo's GodMode/spawn-profile path breaks the retail boot flow. | `demostage.png` |
| 6 | `demodemo` | `-demoType Demo` | Demo spawn profile queued | **same stall as #5, internally verified** - identical modal; live inspection of the process (pid 12596) shows an *internal logic stall with a live renderer*, not a crash: process alive (95 threads, 148 MB, no WER event), proxy.log a steady `get_imm_ctx` cadence at ~33 ms (~30 fps, ~0.5 cores), state never registers. **Injected** Enter/clicks had no effect (first SendInput click didn't even move the cursor), but a **real physical click cleared the dialog content** - so the modal is interactive, the harness's injection just can't reach it. State still never advanced to in-game before the sweep timeout killed the process. Cursor-smear artifact observed until the OK press; whether it is TAA ghosting or frozen-loop stamp accumulation is unresolved (needs a TAA-off comparison). | `demodemo.png`, `demodemo_after_click.png` |
| 7 | `demogamescom` | `-demoType Gamescom` | Gamescom spawn profile queued | **same stall as #5/#6** - 3/3 demoType variants stall on the same text-less OK modal; state `unknown` through the ceiling, rc=0 (capture + kill proceed). Not re-run (user decision). | `demogamescom.png` |
| 8 | `debugframeratecams` | `-debugFramerateCameras` | `starMatch_with_debugCameras 1` + `multi_SkipIntroMovie 3` queued | **in-game (rc=0)** - boots normally; no debug-camera overlay observable in the capture. | `debugframeratecams.png` |
| 9 | `load_fake` | `-load <nonexistent path>` | error path of the -load launcher (FUN_11aa2af0) | **HANGS AT SPLASH (manual run)** - user-supervised: `-load <nonexistent>` freezes on the FC3 splash; Windows shows "Far Cry 3 is not responding". A real `-load` failure mode (observed with Connect healthy), not the old Connect blocker. | user run + screenshot (session) |
| 10 | `wait_bfname` | `-wait -bfname TESTBuddy` | inert on retail | **blocks on validation modal - NOT inert** - `-wait` routes to the host handler `FUN_11aa0c50` (same handler as `-host`, sets flag `0x23c`), whose first check is `strstr(cmdline,"-login")`; absent -> "Invalid parameters for -host, missing (-login)" dialog, launch aborted, state never in-game (`unknown` through the 120 s ceiling). Capture shows the dialog over the FC3 logo. `-bfname` is a real host-mode param (parsed by the same handler). | `wait_bfname.png`, `error_dialog_crop.png` |
| 11 | `tracking_group` | `-tracking -trackingextension -forcevip -closedbeta` | online/dev flags, inert | **in-game (rc=0)** - boots normally; no visible effect from the online/dev flags. | `tracking_group.png` |

### Phase 2 - console commands via `-execline` (queue drains pre-world)

| # | Tag | Args | Hypothesis | Result | Evidence |
| --- | --- | --- | --- | --- | --- |
| 12 | `draw_method` | `-execline "draw_method 1"` | wireframe visible in final screenshot (cvar persists past world load?) | **in-game (rc=0)** - boots normally, 2560x1440 capture saved; wireframe visibility not yet visually analyzed. | `draw_method.png` |
| 13 | `debug_fov` | `-execline "set_debug_fov 120"` | FOV change visible | **in-game (rc=0)** - boots normally; FOV change not yet visually analyzed. | `debug_fov.png` |
| 14 | `fp_camera_offset` | `-execline "SetFPCameraOffsetZ 1.5"` | camera offset visible (subtle) | **in-game (rc=0)** - boots normally; camera offset not yet visually analyzed. | `fp_camera_offset.png` |
| 15 | `screenshot_with_hud` | `-execline "screenshot_with_hud"` | new Screenshots file (file probe) | **in-game (rc=0) + file-probe HIT** - boots normally AND wrote `Screenshots\Screenshot0009.png` (screenshots 9->10): `screenshot_with_hud` executes and writes a file. | `screenshot_with_hud.png` |
| 16 | `stats3` | `-execline "stats 3"` | timer-group overlay visible | **command REAL, no visible effect (manual run)** - `stats` exists in the retail DLL ("Usage: stats 3 - Toggles the first 3 levels"), but the user saw no overlay. Likely timing: -execline drains the queue pre-world, before the in-game HUD exists. See console-findings section. | user run |
| 17 | `aidebugtool` | `-execline "aidebugtool 1"` | AI debug overlay visible | **in-game (rc=0)** - boots normally (5 presses, 24.1 s); overlay not yet visually analyzed. | `aidebugtool.png` |
| 18 | `runtests` | `-execline "runtests"` | System:RunTests - file probe | **in-game (rc=0)** - boots normally; no new Screenshots file (no file-probe hit), so `runtests` has no observable file side effect. | `runtests.png` |
| 19 | `sickness` | `-execline "debug_set_player_sickness 2"` | sickness FX visible | **command REAL, no visible effect (manual run)** - `debug_set_player_sickness` exists in the retail DLL ("Sets a player's sickness level / Usage: ... sicknessLevel [terminalNumber=0]"), but no FX seen. Likely timing: needs a player entity; -execline runs pre-world. See console-findings section. | user run |

### Phase 3 - benchmark subsystem

| # | Tag | Args | Hypothesis | Result | Evidence |
| --- | --- | --- | --- | --- | --- |
| 20 | `bench_sectors` | `-benchmark sectors -world fc3_main -map fc3_main` | benchmark world loads without menu; `benchmark_sectors.log` artifact | **SUBSYSTEM CONFIRMED WORKING** (manual run, see note below) - boots straight into test scenes, no menu. Sweep run itself was rc=4 (Connect crash), but a clean-session manual launch loaded scenes 1-3. | `benchmark_sectors_scene1.png` / `_scene2.png` / `_scene3.png` |
| 21 | `bench_spawnpoints` | `-benchmark spawnpoints -world fc3_main -map fc3_main` | `SpawnPoint %s (%llu)` enumeration | **ENGINE AV (re-run 2026-12-26 14:39, Connect healthy)** - WER 1000: `0xc0000005` in `FC3_d3d11.dll` @ offset `0x01579136`, faulting pid 0x43B0 = sweep pid 17328. Symbolized: `FUN_11578f30` +0x206 - spawn-candidate enumeration/selection over the world spawn registry (iterates a candidate vector, bounds-checks coords at +0xf8/+0xfc and flags at +0x13c/0x13d/0x148, appends 0x60-byte records to an output list); likely the retail benchmark boot has no registered spawn points, so the walk dereferences a null/garbage candidate (inference from the fault offset, not directly verified). No window ever appeared (capture fell back to fullscreen). | `bench_spawnpoints.png`, WER event |
| 22 | `bench_path` | `-benchmark path -world fc3_main -map fc3_main` | path mode runs | **HANGS PRE-STATE, NOT A CRASH (re-run 2026-12-26 14:40)** - process alive for the full 75 s ceiling, world rendering (user observed the game live behind the desktop windows), state `unknown` throughout, no WER crash; killed by the driver. Path mode boots and renders but never completes or registers state within the ceiling. | `bench_path.png` |
| 23 | `bench_modifiers` | `... -benchmarkloop 1 -benchmarkframeperpos 2 -benchmarkdisableai -benchmarksnapshotpath <evidence>` | modifiers consumed; snapshots written to snapshotpath | **modifiers consumed, Jason stuck drowning, NO snapshots (manual run)** - game launched with the modifiers; the character got stuck drowning (likely a water/default spawn) and no snapshot files were written to `bench_snapshots\` (dir exists, 0 files). Re-run with `-spawnpos` on land (e.g. Gamescom forest coords) to isolate. | user run; bench_snapshots empty |
| 24 | `bench_playback_missing` | `-benchmark playback -benchmarkinputname nonexistent_input` | error path for missing input | **ENGINE AV (re-run 2026-12-26 14:43, Connect healthy)** - WER 1000: `0xc0000005` in `FC3_d3d11.dll` @ offset `0x016fd3d6`, faulting pid 0x5490 = sweep pid 21648. Symbolized: `FUN_116fd3d0` +0x6 - the very first memory load of a refcounted object-pool recycle loop (`LOCK()`/refcount +/-1, `0xdeadbeef`-hash re-insert into pool slots, free-chunk range checks). With the input file nonexistent the pool/context is never built, so the recycle path runs against a null context pointer (inference from the +6 offset, not directly verified). Capture caught the live 1920x1080 window (bridge scene) moments before the process died. | `bench_playback_missing.png`, WER event |
| 25 | `bench_record` | `-benchmark record -world fc3_main -map fc3_main -benchmarkoutputname sweep_record` | record writes `%sResults\%s_%i.csv` (write-target pre-checked) | **STALLS, NO ARTIFACT (re-run 2026-12-26 14:45)** - process alive through the 75 s ceiling, window rendering the night jungle hut scene at 1920x1080 (the same hut the user recalled from testing these switches years ago), state `unknown` throughout, no WER crash, and no `sweep_record_*.csv` / `Results\` / `Benchmarks\` artifact anywhere on disk afterwards; killed by the driver. Record mode boots into the world but never completes or writes its result file. | `bench_record.png` |

**Phase-3 confounding note:** all 6 benchmark modes returned rc=4 ("no stable game pid",
no WER crash, no files written). 3 of them (spawnpoints, modifiers, record) have a
`upc.exe_*.breport` crash 2-3 s after launch - direct evidence that Ubisoft Connect
crashed mid-launch and took the game with it. The other 3 (sectors, path,
playback_missing) failed with no crash report. `upc.exe` has 16 crash reports on
2026-12-26 alone (recurring since 12/7); every successful launch in the sweep had no
crash report, every Connect-crash launch failed. **No per-mode benchmark verdict from
this sweep is reliable** - but see the confirmation below. (Superseded for rows
21/22/24/25 by the 2026-12-26 14:38 clean-session re-run below.)

**Phase-3 confirmation (manual run, 2026-12-26 13:17):** the benchmark subsystem is
**functional**. A manual `-benchmark sectors` launch after the user re-authenticated
Connect (typed the password at its prompt - giving it a clean session) booted straight
into real world test scenes with no menu, cycling through them with fade transitions:
scene 1 = beach/boat intro with full HUD + subtitle "I need to get back to the boat",
scene 2 = underwater sector, scene 3 = black fade. Captures:
`evidence/launch_commands/benchmark_sectors_scene{1,2,3}.png`. This proves the rc=4
sweep failures were purely Connect instability, not the benchmark code. The individual
modes (spawnpoints/path/modifiers/playback/record) still each need a clean-session run,
but the subsystem itself is confirmed working. The user observed "a bunch of test
scenes" live, matching the "static scene" they remembered from an earlier test.

**Phase-3 re-run (2026-12-26 14:38-14:47, Connect healthy, automated via
`research/run_launch_param.py`, one launch per mode, capture + kill):** the four
confounded rows were re-run. Verdicts split into **two engine AVs** (`spawnpoints`,
`playback_missing`: WER `0xc0000005` in `FC3_d3d11.dll`, symbolized with
`research/ghidra_bench_crash.py` -> `logs/ghidra_bench_crash.txt`) and **two
no-crash stalls** (`path`, `record`: world renders - the user saw `path` live behind
the desktop windows, `record` shows the night hut at 1920x1080 - but state never
confirms and nothing completes or writes within the 75 s ceiling). With `sectors`
(the only mode that runs to completion) and `modifiers` (consumed, but spawns in
water): **only 1 of 6 benchmark modes completes in retail single-player.** The
failures reference benchmark/editor infrastructure retail SP boot never initializes
- the same gating theme as the console (`ConsoleUiService` is FCXConsole-only).
Every AV faulting module is `FC3_d3d11.dll` (retail engine), not the proxy
`d3d11.dll`, so the proxy is not implicated in any of them.

Untested modifiers (cataloged only): `-benchmarkframeperturn`, `-benchmarkmaxlocation`,
`-benchmarkfixedframerate`, `-benchmarkpause`, `-benchmarkid`. Map value `fc3_main` is a
runtime probe (no plain map names exist in the DLL; world archive is the only candidate).

---

## Benchmark subsystem - archive & scene findings (2026-12-26, manual observation + archive reversal)

**Manual observation (user watching live):** `-benchmark sectors` cycles through many test
scenes - first varied terrain scenes, then progressively less-detailed terrain, then
underwater, then sky scenes (likely sunray/cloud perf), then loops. The user confirmed
**Escape closes the benchmark manually**. No input was sent by the harness (capture-only).

**Result-file probe:** the looping benchmark writes **nothing** to disk - no `Benchmarks\`
dir, no CSV, no `benchmark_sectors.log`, no screenshots (searched game root, Pictures,
Documents, APPDATA, LOCALAPPDATA; zero `Screenshot*.png` in the game dir). The DLL does
contain the string `benchmark_sectors.log`, so sectors mode is *meant* to write a log -
presumably only on clean completion; a looping benchmark never "finishes".

### Archive reversal (`fc3_main.dat`, 3.4 GB)

- **Format:** files stored as **length-prefixed, null-terminated paths** (length byte =
  strlen+1, e.g. `0x24`=36 precedes `worlds\fc3_main\minimaps\1\5136.xbt`). The `2TAF`-magic
  `.fat` is the lookup index (version 9) and stores **no readable names** (hashed/encoded).
- Extracted **14,456 unique paths** via a streaming scan. Readable names exist for
  textures/resources; **sector geometry is not readable**.

### World contents (named, enumerable)

- **4 biomes** (terrain types): `cavern`, `coastal`, `grassland`, `jungle` - matches the
  observed terrain -> underwater -> sky progression.
- **~10 vista locations** (scenic viewpoints; suffix = world-grid coordinate):
  `vista_amanaki_c4`, `vista_badtown_c7`, `vista_citratemple_d5`, `vista_hoyt_hq_g3`,
  `vista_loggingcamp_d4`, `vista_ricevillage_c7`, `vista_southtown_f5`, `vista_vaas_c7`,
  `vista_g2`, `vistad5hotel` (+ `fakevista_01`). Vista resources are generated under
  `Worlds\%s\Levels\%s\generated\Vistas` with type prefixes `G_`/`D_`/`N_`/`S_`.
- `worlds\fc3_main\` readable subdir: `minimaps` only.

### Not enumerable by name (hashed)

- **Sector geometry:** `worldsector_NN.desc.fcb`, `worldsector_NN.data.fcb`,
  `sectorsdep.fcb`, `metasectorinfos.fcb`, `sector%d.srl`, `zonesector%d.zsr` - patterns
  exist in the DLL but no readable paths in the archive. The world is a grid
  (`SectorCountX` x `SectorCountY`); the full sector list needs FAT-hash reversal.
- **Benchmark camera points:** class `CCameraBenchmarkPoint` exists; the actual scene
  sequence lives in DLL code or hashed sector data, not in readable paths.

### Weather / time-of-day cycling (user hypothesis - CONFIRMED)

The engine exposes `FCE_Engine_SetTimeOfDay`/`GetTimeOfDay` and
`FCE_Engine_SetCloudType`/`GetCloudTypeCount`; classes `CEnvironmentWeather`/`Sky`/`Cloud`/
`Fog`/`Lighting`, `CTimeOfDay`; `CheckWeatherFilter`/`CheckTimeOfDayFilter`;
`SetSkyOverride`/`SetCloudOverride`. **4 cloud textures:** `fc3_cloud_001_clear`,
`002_medium`, `003_dense`, `004_cumulonimbus`; plus `CLOUD_QUALITY_LOW/MEDIUM/ULTRAHIGH`.
The benchmark cycles **time-of-day x cloud/weather** - this explains the sky/sunray/cloud
variation and the "looping" feel (same terrain, different lighting each pass).

### Does `-benchmark` accept a vista name? (No)

The authoritative error string is
`-benchmark {playback|record|sectors|spawnpoints|path} -world worldname -map mapname`
- `-benchmark` takes a **mode**, not a vista. No `-vista`/`-sector`/`-location` parameter
exists (verified against the full launch-param string table). `-map` takes a map identifier
(`fc3_main` confirmed working). Vista names are generated *resource* names, not CLI targets.
To target a spot, use **numeric** `-spawnpos=x,y,z` / `-spawnangle=x,y,z` - the demoType
runs prove the pattern: `Demo` = `-world=fc3_main -spawnpos=333.63,964.5,124.465
-spawnangle=0,0,0`; `Gamescom` = `-spawnpos=-857.626,2317.1,119.752 -spawnangle=0,0,-20`.
(Open question: whether `-map` accepts a level/sector name is untested.)

**Bottom line:** the "benchmark maps" are world sectors + vistas (4 biomes, ~10 named
viewpoints) rendered under cycling weather/time-of-day/cloud. The named, identifiable set
is the biomes + vistas; the exhaustive sector/camera-point list is hashed and would need
deeper reversal (FAT hash scheme or the DLL benchmark code).

### spawnpos + benchmark: CONFIRMED working & location map (2026-12-26, user-supervised)

**`-spawnpos` / `-spawnangle` ARE accepted by the benchmark launcher** (space syntax works;
`FUN_11aa14b0` parses them - ghidra_launchcmds2.txt:278-310). Confirmed by user-supervised
manual runs. Two coordinates mapped to real locations:

| demoType | spawn coords (x,y,z) | angle | observed location (user screenshots) |
| --- | --- | --- | --- |
| `Demo` | `333.63, 964.5, 124.465` | 0,0,0 | **beach / water** - turquoise surf, sun glare on water, palms, sandy shore, rocky outcrops (coastal biome) |
| `Gamescom` | `-857.626, 2317.1, 119.752` | 0,0,-20 | **forest / jungle village** - lush trees, red-roof buildings, palms, green hills (jungle biome) |

Working command:
`-benchmark sectors -world fc3_main -map fc3_main -spawnpos 333.63,964.5,124.465 -spawnangle 0.0,0.0,0.0`

**User hypothesis (plausible, unconfirmed):** `sectors` spawns at `-spawnpos` (or a default),
then rotates the camera and teleports between predefined positions every N coords/frames. The
earlier "looping" (beach -> underwater -> sky) may have been the default cycle, possibly
influenced by starting at sea. Switches that likely control this (untested):
`-benchmarkmaxlocation`, `-benchmarkframeperpos`, `-benchmarkframeperturn`, `-benchmarkpause`.

**Evidence:** user-supervised run; the two location screenshots (Demo=beach, Gamescom=forest)
were provided in-session but not archivable from the client (not on disk) - re-capture on the
next supervised launch recommended. Prior sector captures: `benchmark_sectors_scene{1,2,3}.png`.

---

## Console system & `-execline` findings (2026-12-26)

**Is `-execline` active in retail? YES - proven.** Run #15 `-execline "screenshot_with_hud"`
wrote a real file (`Screenshot0009.png`, screenshots 9->10). Irrefutable: `-execline` is
parsed, accepted, and executed in retail. (`-exec` runs a batch file: "Runs a console command
'batch' file", `exec <batchfile>`.)

**Are the console commands real? YES.** Found in the retail DLL with help/usage text:
- `debug_set_player_sickness` @0x1fdb840 - "Sets a player's sickness level / Usage:
  debug_set_player_sickness sicknessLevel [terminalNumber=0]"
- `stats` - usage strings "stats 3 - Toggles the first 3 levels", "stats 2 0 - Forces the
  first two levels off", "stats 4 1 - Forces the first 4 levels on" (no standalone
  null-terminated name; stored within usage strings)
- `screenshot_with_hud` @0x1f37620, `dumpConsoleCommands` @0x1fdaeec, `runtests` @0x1fdb7b0.
- Infrastructure: `CDominoConsoleCommandManager`, `RegisterConsoleCommand`/
  `UnregisterConsoleCommand`, `DoConsoleCommand`, `CFCXConsoleService`, `CFCXGRConsole`.

**Why `stats`/`sickness` "did nothing" via `-execline`: TIMING (hypothesis).** `-execline`
drains the startup console queue **pre-world** (B2/B3). `debug_set_player_sickness` needs a
player entity (none exists pre-world); the `stats` overlay needs the in-game HUD. The commands
run but have no target/effect at that point. To confirm: run them from the **in-game console**
(see below) after the world loads.

**In-game console: the key is `` ` `` / `~` (RESOLVED 2026-12-26).** Extracted
`actionmaps\inputactionmapconsole.xml` from `common.dat` with Gibbed.Dunia2.Unpack (tool now
vendored at `tools/gibbed_dunia2/`, gitignored - see Archive tooling below). It ships a full
console input map: `` kb:~ `` and `` kb:` `` -> `signal="toggle_console"` (open/close). Once
open it is a complete text console: `Enter`/`Return` -> `console_execute_buffer` (run command),
`Escape` -> `console_clear_input`, `Tab`/`Shift+Tab` -> autocomplete, `Ctrl+C`/`Ctrl+V`/
right-click -> copy/paste, arrows + `Home`/`End` + `PgUp`/`PgDn` + mouse wheel -> cursor/scroll,
every printable char -> `console_char_*`. **Proper test for state-dependent commands:** reach
in-game (player present), press `` ` ``, type the command, press Enter. Note:
`UI\Controls\ActionMapKeyServiceMapping.xml` is *gamepad-only* (maps controller buttons/sticks
to virtual console-key service names like `Button1` for operating the console on a controller)
- it is NOT the keyboard toggle. The DLL's `consoleKey`/`OPTIONS_CONTROLS` reference is the
rebindable control-mapping plumbing; the shipped default PC binding is `` ` ``.

**Retail gating caveats (corrected 2026-12-27).** Console commands carry a
`ConsoleDeveloperOnly` flag, but it is consumed at **registration** time only:
the executor `FUN_1163f760` has no execution-side developer gating (its only
string references are `help` and `L"Unknown command: %s"` -
`logs/ghidra_console_exec3.txt`). A command executes if it is dispatched and
registered in the retail bin; dev-only commands simply never register.
`LogConsole`/`LogConsoleRetail` exist (retail console logging).
`console_dump_elements` writes `ConsoleElementsDump.txt`. `dumpConsoleCommands` enumerates
all registered commands (useful to confirm what is actually available in retail).

**Open question - binding resolved, but the console is gated OFF in retail (tested
2026-12-26).** The `` ` ``/`~` `toggle_console` binding ships in **three** action maps
(`inputactionmapcommon.xml` 16-17, `inputactionmapconsole.xml` 71-72,
`inputactionmapchat.xml` 74-75). **User test: pressing `` ` `` in-game opens nothing, and
Options -> Controls does not list a console key as editable.** Gating traced via
`gamemodesconfig.xml`: `ConsoleUiService` is instantiated in exactly one game mode -
`FCXConsole` (Alias="Console", an editor/dev mode) - while retail single-player
(`Single`/`FCXSingle`) uses `DefaultUiService` (main menu `MainMenu`, benchmark
`BenchmarkUiService`, coop/multi their own). With no console UI service in the retail mode,
the `toggle_console` signal has no handler, so `` ` `` is inert and `consoleKey` is never
surfaced in the controls menu. No launch parameter enables it: the full param table
(`0x1fda188`-`0x1fda4c4`) has no `-console`/`-developer`/`-debug`; the only debug-flavored
ones (`-debugFramerateCameras`, `-runscriptindebug`) do not arm the console UI.
`ConsoleDeveloperOnly` is a per-cvar/command attribute (in the `CNomadConfigObject` property
table `UseInConsole/ConsoleHelp/.../ConsoleDeveloperOnly/ConsoleInt/...`), not a global gate.
**Net (superseded 2026-12-27 - see resolution below):** the interactive console
UI is unavailable in retail single-player; `-execline`/`-exec` drain pre-world,
so state-dependent commands (`stats`, `debug_set_player_sickness`) could not be
exercised interactively on retail without running the FCXConsole/editor mode.

**Resolution (2026-12-27): the command manager IS runtime-callable in retail.**
Ghidra passes 1-4 (`research/ghidra_console_exec.py` .. `ghidra_console_exec4.py`,
`logs/ghidra_console_exec.txt` .. `_exec4.txt`) established the execution path:

- `FCS_Server_ExecuteConsole(const wchar_t*)` is a **real PE export** (ord 455,
  VA `0x10eeb400`, undecorated name): it copies the wide string into an engine
  buffer and calls the console command manager's executor
  `FUN_1163f760(manager, &cmd_obj)`. Same family: `FCS_Server_ConsoleAutoComplete`,
  `FCS_Server_Create/DeleteConsoleObserver`, `FCE_Engine_IsConsoleOpen`
  (reads `manager+0x89`).
- The executor runs in retail, not just at startup: the startup queue drain
  `FUN_10f9a4d0` loops queued lines through it (the proven `-execline` path),
  and in-game callers exist - `FUN_11320530` executes `entity %llu hier` behind
  an `"FCXSingle"` game-mode check, `FUN_11a7c1b0` executes `gfx_disableFog 1`
  and friends. 59 E8 call sites total.
- Manager global `DAT_12829ba8` (rva `0x2829ba8`); executor access is internally
  locked (critical sections + reentrancy counter at `manager+0xc4`), so calling
  it from the frame/Present thread matches the engine's own thread affinity.
- The proxy console's `game <cmd...>` bridge (`src/game/console_bridge.rs`) was
  **removed 2026-12-27**: live testing (pid 8876) showed dispatch returns cleanly
  but produces no observable engine effect in retail SP - registered cvars
  (`gfx_Wireframe`) and BST commands (`gfx_showfps`) change nothing, and
  `screenshot` hangs from the Present thread. The console UI and the Lua
  `DoConsoleCommand` stub remain gated exactly as above. The startup-queue
  `-execline`/`-exec` path remains the only working engine-command mechanism.
  See `docs/CONSOLE.md` for the full registry/dispatch architecture and verdict.
- **Runtime caveat (2026-12-27):** dispatch from the Present thread is verified
  for commands the engine answers immediately (unknown commands return), but
  `game screenshot` **hangs the Present thread** (console echoes the command,
  never returns a result; proxy log cadence stops; window freezes; process
  alive and idle until killed - `evidence/console/03_frozen.png`). Frame-
  synchronous engine commands evidently need the logic/main thread; the startup
  drain is safe because it runs pre-Present.
- **Registration status (2026-12-27, corrected by live walk + Ghidra passes 5-8):**
  the retail SP registry is rich - **378 cvar elements** (`mgr+0x54`) plus
  **~42 commands** (`mgr+0x3c` BST), not "screenshot family only".
  `console_dump_elements` *is* registered (FUN_1163d890 catalog) yet wrote no
  dump file via either the queue path or the bridge - registration does not
  imply an observable effect. `stats`, `draw_method`, `set_debug_fov` are
  genuinely unregistered (zero code references; silent no-op). The `game`
  bridge was removed (dispatch safe but no observable effect); see
  `docs/CONSOLE.md` for the full registry/dispatch architecture and verdict.

**Archive tooling.** `tools/gibbed_dunia2/` (gitignored) vendored Gibbed.Dunia2 r179_b116
(Unpack / Pack / ConvertBinaryObject + reference filelists). Extract one archive's files:
`tools\gibbed_dunia2\bin\Gibbed.Dunia2.Unpack.exe -o -f '\.xml$' <archive>.fat <outdir>`
(the `-f` filter is a **.NET regex** matched against the full path, not a glob). The bundled
`bin\projects\Far Cry 3\files\*.filelist` enumerate each archive's contents, so a file's path
can be found before extracting (e.g. `actionmaps\inputactionmapconsole.xml`,
`ui\controls\actionmapkeyservicemapping.xml` are in `common.fat`).