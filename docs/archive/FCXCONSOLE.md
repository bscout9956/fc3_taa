# FCXCONSOLE - the Far Cry 3 developer console and how it is gated in retail

Investigation date: 2026-12-26. Method: Ghidra static analysis of the retail
`FC3_d3d11.dll` (project `C:\vibedev\ghidra_fc3`, scripts
`research/ghidra_fcxconsole.py`, `research/ghidra_fcxconsole2.py`, runner
`research/run_launchcmds.py`), archive recon of `fc3_main.fat`, and runtime
probes via `tools/build/launch_game.ps1` + `tools/ctl/fc3_ctl.py`.
Evidence: `evidence/fcxconsole/`.

## 1. What FCXConsole is

`FCXConsole` is a **game mode** defined in `engine\gamemodes\GameModesConfig.xml`
(extracted from the archive; a copy sits in the temp dir used for this study):

```xml
<Desc Name="FCXConsole" GameModeEntityArchetype="" DisableDynLoad="0"
      SpecialLodKillScale="1" Alias="Console" Mask="1"
      ActionMapSourceFile="InputActionMapSingle.xml" RequiresNavMesh="0" />
...
<Service ClassName="CFireUiService" Properties="ConsoleUiService" NetPresence="AllPeer" />
```

It is the **only** game mode whose `CFireUiService` carries
`Properties="ConsoleUiService"`. Every other mode uses `DefaultUiService`,
`EditorUiService`, `CoopUiService`, `MultiUIService`, `MainMenu` or
`BenchmarkUiService` (the trailing `<!-- UiService -->` section of the same file
lists them; `ConsoleUiService` there is an empty marker that triggers
`CMagmaUiService::LoadFromXml()`).

The console UI is the Fire-UI console: `` ` `` toggles it, and
`inputactionmapconsole.xml` binds its editing keys (Ctrl-C/V copy/paste, Tab
autocomplete, Ctrl-Backspace word-delete, right-mouse paste). The gameplay
action map for the mode is `InputActionMapSingle.xml` (same as SP).

**Retail single player therefore has no console**: the SP mode (`Single`,
Alias `SinglePlayer`, archetype `engine:GameMode/FCXSingle`) uses
`DefaultUiService`, which does not register the console toggle - `` ` `` is
inert. This was already documented in `docs/LAUNCH_COMMANDS.md` and is
confirmed by the XML above.

`FCXConsole` has **zero code references** to its name as a standalone string
(needle `FCXConsole\x00` at 0x11ff76d1 - the only hit is the substring inside
the class name `CFCXConsole` at 0x11ff76d0). Mode selection is fully
config-driven: the engine loads `engine\gamemodes\GameModesConfig.xml`
(`FUN_11767820`, sites 0x11767836/0x11767850) and registers modes by name;
`SetGameMode` is exposed to Lua/events (`FUN_10317c10` -> `ExecuteEvent`).
No launch parameter selects a game mode by name (`-class` in the default
launcher `FUN_11aa2630` parses an entity class, and `FCXConsole` has an empty
`GameModeEntityArchetype`, so it is not reachable that way).

## 2. The console command system

Three registration surfaces:

1. **C++ native tables.** `FUN_11b31fc0` registers the Lua-callable natives
   (`CreateCRC`, `GetStringID`, `DoConsoleCommand`, `TogglePause`, ...).
   Console *commands* themselves (`stats`, `cheat_*`, `debug_*`, `screenshot`,
   `dumpConsoleCommands`, ...) live in the C++ console command manager, reached
   through the console UI service.
2. **Lua DOMINO bridge nodes** (in `fc3_main.fat`):
   - `domino\system\consolecommand_v3.lua` - registers a level-logic callback
     via `CDominoConsoleCommandManager_GetInstance():RegisterConsoleCommand`
     (binds a world-scripted command name to a callback).
   - `domino\system\systemconsolecommand.lua` - calls `DoConsoleCommand(cmd)`
     and carries `<Hack/>` plus the comment *"Do a system console command.
     Exact same as typing it. This wont work in RETAIL. k thx."*
3. **Config cvars.** `FUN_1004e290` / `FUN_11628900` read per-cvar metadata
   `UseInConsole`, `ConsoleHelp`, `ConsolePrefix`, `ConsoleGroup`,
   `ConsoleInt`, `ConsoleFloat`, `ConsoleDeveloperOnly` during registration -
   i.e. the dev-only flag is consumed at registration time. **Correction
   (2026-12-27, `logs/ghidra_console_exec3.txt`):** the executor
   `FUN_1163f760` itself has **no execution-side developer gating** - its only
   string references are `help` and `L"Unknown command: %s"`. A command
   registered in retail executes if it is dispatched; dev-only commands simply
   never get registered in the retail bin.

**The Lua execution path is stubbed in retail.** The native registered as
`DoConsoleCommand` is `FUN_106f6940`, three bytes: `33 c0 c3`
(`xor eax,eax; ret`) followed by int3 padding. It returns 0 and does nothing.
This is the binary confirmation of the `systemconsolecommand.lua` comment:
even if a world script called `DoConsoleCommand`, nothing would execute in
retail.

## 3. `-editorpc` - what it actually does

`-editorpc` is a live launch parameter (string at 0x11f31c24, in the second
command-line region beside `-language`, `-affinity`, `-host`, `-norender`,
`-xpos/-ypos/-xres/-yres`, `-client`, `-splitscreen`, `-dedicated`,
`-forceLoadAllSectors`). Effects found statically:

| Site | Effect |
| --- | --- |
| `FUN_11215990` | profile selector: `-editorpc` present -> load `GamerProfileIGE` instead of `GamerProfile` (`%s%s.xml`) |
| `FUN_11aa2fe0` (dispatcher) | branch at 0x11aa386e -> launcher `FUN_11aa2310` |
| `FUN_11aa2310` | sets launch-context flag **+0x14 = 1**, queues world **`multicommon`**, parses `-bfname` |
| `InitDuniaEngine` (0x117b64f0) | 0x117b6b14: sets engine global `DAT_1218852e = 1` (and `DAT_12188530 = !editorpc`); 0x117b76e4/0x117b7960: display/window flag bytes (`CONCAT21(0x101, ...)`) and editor init `FUN_1150d280`; 0x117b6c53: allocates a 0xc4-byte object into `DAT_128293a0` |
| default launcher `FUN_11aa2630` | adjacent flag **+0x15 = 1** for the default-world path (editor flag is +0x14) |

Crucially, `-editorpc` arms the **IGE (in-game editor) profile**, not the
console: the corresponding game mode `FCXEditor` (Alias `EditorIGE`) also uses
`CFireUiService` with `Properties="DefaultUiService"` - no console UI service.
There is no launch parameter that selects `FCXConsole`.

## 4. Runtime verdict (2026-12-26)

Probe: `launch_game.ps1 -GameArgs '-editorpc'` (game pid 14088, command line
verified). The engine reached D3D11 init (proxy log: `D3D11CreateDevice hr=0x0`,
depth-stencil tracked, frame 0) and then **hung before the main menu**: CPU
delta 0.047 s over 3 s (idle), state `unknown` on both read routes, window
created but never presented/frontmost (`focus()` fails). Screenshots show the
desktop only. Evidence and full observation table:
`evidence/fcxconsole/editorpc_probe.md`, `evidence/fcxconsole/launch_01_fullscreen.png`,
`launch_02_fullscreen.png`.

Interpretation: the editor launch path waits on editor-toolchain components the
retail bin does not provide (the retail bundle ships only `FC3Editor.Core.dll`;
the full IGE stack is not present). Even had it reached the menu, `FCXEditor`
would not have armed the console (DefaultUiService).

CONTROL RUN (same environment, no `-editorpc`): main menu ready at 2.5 s,
`enter` confirms **in-game** at 26.9 s after 5 presses, both state routes agree -
the environment is healthy, so the hang above is attributable to `-editorpc`.
In that session `` ` `` (vk 0xC0, scan 0x29, held 250 ms) was sent in-game:
no console overlay appears (`evidence/fcxconsole/control_before_backtick.png`,
`control_after_backtick.png` - hut scene + HUD, no console), confirming the
`DefaultUiService` gating visually.

## 5. Conclusion

- The FC3 in-game console is a **developer/editor surface** gated by the
  game-mode system: only the `FCXConsole` mode loads `ConsoleUiService`, and no
  retail launch parameter selects that mode.
- Retail SP (`` ` `` inert) is the shipped behaviour; the Lua console-execution
  native is stubbed (`33 c0 c3`), closing the script-side route too.
- State-dependent console commands (`stats`, `debug_set_player_sickness`,
  `cheat_pause_step`, `dumpConsoleCommands`, ...) are therefore **not reachable
  in retail** through any launch parameter. They remain reachable in principle
  only through a mode with `ConsoleUiService` (editor toolchain) or through a
  proxy-side enablement.
- **Resolved (2026-12-26):** the proxy-side enablement was implemented as a
  **proxy-only** ImGui console (backtick toggle, `src/console.rs`) that drives
  the mod's own cfg knobs and proxy diagnostics.
- **Resolved (2026-12-27):** Ghidra passes 1-8 established that the command
  machinery is runtime-callable in retail despite the gated UI, and an engine
  command bridge (`game <cmd...>` -> `FCS_Server_ExecuteConsole`,
  `src/game/console_bridge.rs`, fail-closed) was implemented. Live testing
  (pid 8876) then showed the bridge **dispatches safely but produces no
  observable engine effect** in retail SP: registered cvars (`gfx_Wireframe`)
  and BST commands (`gfx_showfps`) return cleanly yet change nothing, and
  `screenshot` hangs from the Present thread. Only the startup-queue
  `-execline`/`-exec` path (the screenshot family) has a proven side-effect.
  The bridge was therefore **removed** (user decision, 2026-12-27). The console
  UI and the Lua native remain gated/stubbed exactly as described above. See
  `docs/CONSOLE.md` for the full registry/dispatch architecture and verdict,
  and `docs/LAUNCH_COMMANDS.md` for the queue/executor record.

## 6. Reproduction notes

- Ghidra venv: `C:\Users\bsbla\AppData\Roaming\ghidra\ghidra_12.2_PUBLIC\venv\Scripts\python.exe`
- Runner: `research/run_launchcmds.py <module>` (project `C:\vibedev\ghidra_fc3`, program `/FC3_d3d11.dll`)
- VA mapping: `.text` VA = foff + 0x10000000 + 0xC00; `.rdata` VA = foff + 0x10000000 + 0x1A00
- Key string VAs: `-editorpc` 0x11f31c24; `CFCXConsole` 0x11ff76d0;
  `CFCXConsoleService` 0x11fe9678; `DoConsoleCommand` 0x1208b7f8;
  `ConsoleDeveloperOnly` 0x11f3a280; `GameModesConfig.xml` 0x11f39e1c;
  `SetGameMode` 0x11fb4fc8
- Archive recon: `tools/gibbed_dunia2/bin/Gibbed.Dunia2.Unpack.exe -o -f <regex> fc3_main.fat <outdir>`
  (`-f` is a full-path .NET regex)
