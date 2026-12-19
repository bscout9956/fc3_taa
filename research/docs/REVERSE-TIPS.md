# REVERSE-TIPS — how to reverse FC3 in a fresh session

Instructions for a new session that needs to learn something about the game by reading
its binaries. General method, but aimed at what this project actually needs.

Read `docs/CURRENT-ISSUES.md` first, then `research/docs/TAA_MOD_NOTES.md` (archived — its
"Durable rules" and "Dead ends" sections are the parts worth reading) — most of the obvious
questions are already answered, and re-deriving them is the most common waste of a session.

---

## 1. When to use this at all

Static RE answers questions the proxy cannot:

- *Which* buffer the game uploads, and who writes it.
- Whether a value the game computes is what we assume it is.
- Where in the engine a behaviour happens, so instrumentation can target it.

It does **not** answer "what does the GPU actually do". The proxy answers that. Use
static analysis to form a hypothesis, then confirm it at runtime — a static finding
that never gets confirmed is a story, not a result.

Before starting, write the question down as one sentence with a checkable answer.
Sessions that started with "understand the camera" produced nothing; sessions that
started with "does the game jitter the projection before upload?" produced answers.

---

## 2. The targets, in the order to try them

| module | size | what it is |
|---|---|---|
| `FC3_d3d11.dll` | ~40 MB | **the module the DX11 game actually runs.** Renderer *and* game logic *and* input. Start here. |
| `FC3.dll` | ~40 MB | the **DX9** build. `farcry3.exe` loads it; `farcry3_d3d11.exe` never does. Do not analyse it for a DX11 question. |
| `farcry3_d3d11.exe` | 200 KB | thin launcher. Imports only `FC3_d3d11.dll` (`RunGame`). Only strings. |

**Verify the module before spending an analysis on it.** `farcry3_d3d11.exe` imports exactly one game
module — `python tools/research/peimports.py <path>/farcry3_d3d11.exe`. A session that assumed "FC3.dll is game
logic, FC3_d3d11.dll is the renderer" analysed the wrong 40 MB binary. Both are near-identical engine
builds, so conclusions transfer *structurally* but **RVAs never do** — they are per-module.

Only `FC3_d3d11.dll` is in the analysed Ghidra project (`/c/vibedev/ghidra_fc3/`, `fc3.gpr` +
`fc3.rep`, 1.3 GB), so it is also the cheap one to query.

Full path prefix: `Y:/SteamLibrary/steamapps/common/Far Cry 3/bin/`

Use forward slashes in REA paths — the daemon passed `Y:/SteamLibrary/...` and it worked.

---

## 3. REA (preferred) — the warm daemon

`rea-agents` is an MCP server wrapping Ghidra. The cost that matters is import +
analysis, which is minutes. The CLI re-imports per command; `tools/research/rea_mcp_daemon.py`
exists purely to amortize it — one import serves every query in the session.

### Starting it

```bash
cd /c/vibedev/fc3_taa
python tools/research/rea_mcp_daemon.py          # long-running; leave it alone
```

It spawns `npx -y rea-agents@latest --mcp` and talks over a file mailbox in
`rea_mbox/` (gitignored):

- write `rea_mbox/cmd_NNNN.json` → `{"tool": "<name>", "args": {...}, "timeout": 3600}`
- read `rea_mbox/out_NNNN.json` → `{"ok": true, "result": ...}` or `{"ok": false, "error": ...}`
- `rea_mbox/daemon.log` records every call with its duration
- special tool `"exit"` shuts the daemon down

Numbering is sequential; the daemon unlinks a `cmd_` when it claims it.

### One-shot, for a single query

```bash
python tools/research/rea_mcp_once.py list                    # discover tool names
python tools/research/rea_mcp_once.py call <tool> '<json>'
```

The session dies with the process, so anything stateful must go through the daemon.

### What is known to work

Verified in this repo (`rea_mbox/daemon.log`):

```
open_binary     {"path": "Y:/SteamLibrary/.../bin/farcry3_d3d11.exe"}   1.5 s
search_strings  {"pattern": "RunGame", "detail": "agent"}               0.0 s
search_strings  {"pattern": "RunGame", "detail": "summary"}            25.2 s
```

`detail: "agent"` is the cheap one and returned instantly. Use it to decide whether a
string is even worth pursuing before paying for `"summary"`.

Warm repeat queries came back in ~0 s. That is the whole reason for the daemon.

### Limits worth knowing before you plan around them

- REA imports into a **temporary** project. It cannot attach to an existing Ghidra
  project or to one you have already analysed. If you need a persistent project with
  your own labels, use PyGhidra (§4).
- Its Ghidra JVM heap honours `GHIDRA_HEADLESS_MAXMEM`, default 2G. A 40 MB module
  can need more; raise it if analysis dies.

---

## 4. PyGhidra headless — **broken on this box as of 2026-12-08**, use a Java script

`analyzeHeadless` with a `# @runtime PyGhidra` postScript now dies with:

```
SCRIPT ERROR: ghidra_input.py : Ghidra was not started with PyGhidra.
Python is not available (GhidraScriptLoadException)
```

Cause: `JAVA_HOME` is `C:\Program Files\OpenJDK\jdk-25`, and PyGhidra does not initialise on 25. The
other JDKs installed are OpenJDK **22.0.2** (`C:\Program Files\OpenJDK\jdk-22.0.2`), Adoptium
**17.0.17** and a JRE 8; Ghidra 12.2 ignores a
`JAVA_HOME_OVERRIDE` pointing at a Java home it does not support — so exporting 17 changes nothing and
there is no 21 to fall back to. Do not spend time on this; `support/launch.properties` has an empty
`JAVA_HOME_OVERRIDE=` and setting the env var has no effect.

**Write the script in Java instead.** Ghidra compiles `.java` postScripts natively and needs no Python
bridge. `tools/ghidra_input.java` is a working example: `extends GhidraScript`, `run()`,
`DecompInterface` + `ConsoleTaskMonitor`, `getReferencesTo`. Run it exactly as §5's command but with
`-postScript ghidra_input.java`.

Everything below still describes the PyGhidra API for anyone who gets Python working again.

### PyGhidra headless (when you need your own labels to persist)

Re-run against an existing project **without re-analysing**:

```bash
AnalyzeHeadless <projdir> fc3 -process FC3_d3d11.dll -noanalysis \
  -scriptPath tools -postScript <script.py> -max-cpu 6
```

`-noanalysis` is the point — analysis is the expensive part and it is already done.

Six CPU cores is the ceiling that has worked here; do not raise it without reason.

### PyGhidra API gotchas, all already hit and fixed

- The postScript `monitor` global is undefined — use `ConsoleTaskMonitor`.
- `DecompiledFunction.getC()`, **not** `.getCCode()`.
- `Memory.getBytes` needs a real `byte[]` (JPype `JArray`), not `(Address, long)`.
- `getReferencesTo` needs a real `Address`, not a Python int.

These cost real time the first time. Check here before debugging them again.

---

## 5. Method: structure first, signatures last

**Byte-pattern signatures have already failed on this project.** Do not start there.
What worked, in order:

1. **Imports.** `python tools/research/peimports.py` lists the IAT. `UpdateSubresource`, `Map`,
   `CopyResource` and friends are the handles into the renderer.
2. **Callers of those imports.** Who calls them is the upload path.
3. **Strings in `.rdata`.** The engine has a shader-parameter registry with readable
   names — `CViewportShaderParameterProvider` and friends. `tools/research/fix_rva.py` is the
   authoritative string→RVA map (it does a correct PE section parse).
4. **Registry string → code.** `tools/ghidra_phase_e.py` traces a registry name to its
   constructor/vtable. This is how the camera CB was found.
5. **Decompile and read.** Cross-references plus the decompiler beat pattern matching
   every time on a binary this size.
6. **Only then, dynamic confirmation** from the proxy.

Blocks that look like "fill a constant buffer" can be found by block-base-global xref
tracing; `tools/ghidra_phase_f.py` is that tracer, and it came back **negative** for
reaching the fill function directly. A negative result is worth keeping — it stops the
next session from repeating it.

---

## 6. Recording a finding

Every finding gets, in the doc it lands in:

- module and RVA
- function name or the label you assigned
- the relevant pseudocode, not a paraphrase
- **verified vs inferred**, explicitly
- how the proxy could test it

That last line is the one that gets skipped and it is the one that matters. A finding
with no runtime test is a hypothesis wearing a lab coat.

---

## 7. Already established — do not re-derive

From `docs/GHIDRA_FINDINGS.md`, all verified:

- The camera constant buffer is `CViewportShaderParameterProvider` @ `0x11f698c4`.
- There is no single camera. The viewport provider holds **scene VP + culling VP**, and
  there is also a `CViewportShaderParameterProviderDirect` variant and a
  `WaterCameraPlaneParameterProvider`. Several view cameras are expected by design, so
  "find *the* camera" is the wrong framing — four camera-shaped buffers get jitter-patched
  per frame at runtime and all four move together.
- **The game never applies projection jitter.** Nothing in the engine offsets the
  projection for temporal sampling. Any jitter on screen is ours.
- `FC3_d3d11.dll` has no reachable direct call to the CB fill function (§4 of the
  findings) — it goes through the registry/vtable path instead.

### Superseded: do not trust `docs/GHIDRA_FINDINGS.md` §6's FOV reasoning

§6 originally said *"the widest FOV (102.4°) is almost certainly the culling camera"*. That
inference was **tested and is wrong**, and is now struck through and marked superseded in §6
itself. The runtime experiment (session 42) showed the
projection the proxy publishes moves 1:1 with the user's `FOVScaleFactor`, so it *is*
the main scene camera. Camera selection is closed — do not build FOV-based selection, and
do not re-run that experiment.

The rest of §6 (that multiple cameras are expected) still stands; only the "which one is
the culling camera" deduction was wrong.

Also settled offline, do not reopen:
- The `vp_prev` jitter bookkeeping was traced by hand and is correct.
- Resource aliasing, SRV binding, double-run-per-frame and cbuffer layout were each
  ruled out by direct measurement, not by argument.

---

## 8. Open questions static RE could actually settle

Ranked by how much they would unblock:

1. **Does the jitter we inject reach the scene pass's CB, or only a probe/culling copy?**
   Four camera-shaped buffers get patched per frame and all four move together. If the
   scene one is not among them, the resolve is cancelling a jitter the scene never had.
2. **What writes `vp_prev` on the game side, and at what granularity** — once per frame
   or several times. Session-44 saw the game's camera upload fire on some runs and
   not others; knowing the trigger would explain the intermittency.
3. **Which depth resource is the final scene depth, and when is it cleared** (Q4 of the
   findings). Would remove guesswork from the rejection path.

Everything above has a proxy-side test. Do the static pass and the runtime pass in the
same session; a static answer with no runtime confirmation has repeatedly turned out to
be an interpretation rather than a fact.

---

## 9. Constraints that will bite you

From `AGENTS.md` and the project's own history:

- **No subagents.** Two instances contend for the llama.cpp KV cache and invalidate
  each other, forcing repeated full prompt processing.
- **Never `rm -rf`.** It trips the harness. `rm -f` on single files.
- **Saves are read-only. Never start a NEW GAME.** `data_win32/` is read-only.

- **Build clean, verify the md5.** Never trust a binary's age. The proxy ships as
  `d3d11.dll` *and* `dxgi.dll` — both copies must be overwritten and both md5s verified,
  or two proxies with different code interleave into one log.
- **`logs/proxy.log` appends across runs.** Rotate it before every run.
- **A null result is meaningless until `decodes > 0`.** Camera upload is intermittent per
  run; a run that decoded nothing proves nothing.
- **`WebSearch` is broken (403). `FetchURL` works.** No `objdump`, `dumpbin`, `strings`,
  or `bc` on this box.
- Bash runs through Git Bash — Unix syntax. `taskkill //PID <pid> //F`, `tasklist //FI "..."`.

---

## 10. Running the game, if you need runtime confirmation

```bash
cd /c/vibedev/fc3_taa
mv -f logs/proxy.log logs/proxy_<tag>.log          # rotate first
pwsh -NoProfile -File tools/launch_game.ps1        # diagnostics are HUD controls (F10);
                                                   # the script clears inherited FC3_TAA_* env
sleep 90
tasklist //FI "IMAGENAME eq farcry3_d3d11.exe" | tail -1        # get the PID
./harness/.venv/Scripts/python.exe tools/ui_click.py <PID> 0 0 --settle 800 --out evidence/x.png
```

`ui_click.py` reports the window rect — **use it**; a hardcoded capture box has silently
captured the wrong area twice, once after the desktop geometry changed and once after the
window was moved.

**F9 toggles the resolve pass, not the jitter.** It polls `GetAsyncKeyState`, so an
injected keypress does not register — drive it from a real keyboard, or ask the operator.

**Do not set `FC3_TAA_SHOWDEPTH` unless you mean to.** Any value above 0 makes the shader
return from a diagnostic branch *before* the reprojection and history logic, so the real
TAA path does not run at all. Several sessions were spent drawing conclusions about TAA
while it was switched off.