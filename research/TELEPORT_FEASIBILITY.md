# FC3 Player Teleport — Feasibility Report (research, read-only)

**Goal:** teleport the player to arbitrary (x,y,z) **plus view orientation**, triggered from
the proxy's own console/HUD, to jump to scenes (e.g. a beach with grass) without walking or
fast travel. View parameters are a hard requirement, not optional.

**Method:** 7 Ghidra decompile passes (project `C:\vibedev\ghidra_fc3`, program
`/FC3_d3d11.dll`, image base `0x10000000`) plus a corrected PE export-table parse. Scripts and
output live in `C:\Users\bsbla\AppData\Local\Temp\opencode\` (`ghidra_tp.txt` … `ghidra_tp7.txt`,
`pe_exports.py`, `pe_bytes.py`, `exports_all.txt`). No game launch, no live memory access, no mod
files touched.

## Export table (anchor-verified)

A parser bug was found and fixed mid-research: the name-ordinal table holds a **0-based index**
into the address table; the true ordinal is `OrdinalBase + raw`. Anchor check
`FCS_Server_ExecuteConsole` → ord=455, va=0x10eeb400 ✓ matches the established docs.

| export | ord | va | note |
|---|---|---|---|
| `FCE_Object_SetPos` | 341 | `0x10cbfd70` | writes obj+0x2c/0x30/0x34 + physics sync |
| `FCE_Object_GetPos` | 334 | `0x10cbb580` | reads obj+0x2c/0x30/0x34 |
| `FCE_Object_DropToGround` | 327 | `0x10cc0100` | ground snap |
| `FCE_Camera_SetPos` | 25 | `0x10cc0340` | camera object `DAT_1282ae94` |
| `FCE_Camera_GetPos` | 17 | `0x10cbb780` | reads cam+0xc/0x10/0x14 |
| `FCE_Camera_SetAngles` | 24 | `0x10cc0300` | **sets** cam+0x90/0x94/0x98 (args via EAX reg — §Q4) |
| `FCE_Camera_GetAngles` | 14 | `0x10cbb2f0` | reads cam+0x90/0x94/0x98 |
| `FCE_Editor_IsIngame` | 145 | `0x10cbb400` | in-game gate candidate |

Reference scans (pass 5 I4): every `FCE_*` setter has **zero internal callers** — only the
export table references them. They are editor API; runtime behaviour in retail SP is unverified.

## Ranked options

**1. `FCE_Object_SetPos(playerObj, x, y, z)` + camera-angle write — RECOMMENDED (validate first).**
The only primitive that takes arbitrary 3D directly. Pass-6 raw disasm of `0x10cbfd70`:
null-check obj → `FUN_10cc7200` / `FUN_10cc7b40` / `FUN_10ccad60(obj, &xyz, obj+0x38)`
(bounds/wake/physics-body update) → writes x/y/z to `obj+0x2c/0x30/0x34` → if `obj+0xc >= 0`
calls `FUN_10cc7d00` (physics sync). Clean and self-contained.
- *View:* camera object is `DAT_1282ae94`; angles live at `+0x90/0x94/0x98`. **Correction (pass 7):**
  `FCE_Camera_SetAngles(a0,a1,a2)` **does set the angles** — the earlier "discards its args" reading
  was wrong. Mutator `FUN_10cf9cf0` takes the new position from stack `param_2` but the new angles
  from the **EAX register** (a hidden register arg); `FCE_Camera_SetAngles` passes its 3 args via
  EAX, the mutator clamps them, and writes `cam+0x90/0x94/0x98`. View can be set with this export
  (persistence caveat in §Q4 verdict).
- *Blockers:* player-object pointer (Q1), persistence vs the character controller (Q3),
  view persistence (Q4), Present-thread race (§thread safety).

**2. Engine move request `FUN_119a6cc0` → `FUN_119a65d0` (1776 B) — engine-consistent fallback.**
The engine's own teleport path, used by the Lua native `TeleportToCurrentObjective`
(`FUN_111d1100`); 7 callers (pass 4 H3). Request struct (~0x28 B) mapped from three callers
(pass 1 T1, pass 5 I3): `+0x00/+0x04` = context/entity ptrs, `+0x08/+0x0c` = ints,
`+0x10` = float coord, `+0x14` = int (zone), `+0x18` = float coord, `+0x1c` = flag, `+0x24` = -1.
Validator `FUN_10055070`; current-position accessor `FUN_1130b750` (returns the context object,
`DAT_12829bf0`). `FUN_11174fe0` derives the context ptrs from `FUN_1130b750()` — a C++ port can
do the same.
- **Carries two float coords + one int, not clearly (x,y,z)** — arbitrary z is unconfirmed (Q5).
- *Thread-safe by design:* it queues refcounted events (`LOCK`/`UNLOCK`) processed by the logic
  thread, so it avoids the Present-thread race that option 1 has.

**3. Camera-only override (`FCE_Camera_SetPos` + angle write) — expected to fail as a teleport.**
The camera is player-driven; it snaps back, and it moves neither the player physics entity nor
the minimap. A momentary "look" hack at best.

**4. Fast-travel automation (existing, `docs/OPS.md` §4.2) — works today, wrong tool.**
Verified arrivals (Amanaki Town/Outpost) but only **unlocked** destinations, always arrives
**indoors**, UI-dependent. Not arbitrary coordinates; excluded by "without fast travel."

**5. Relaunch with benchmark `-spawnpos`/`-spawnangle` — verified, not runtime.**
Beach `333.63,964.5,124.465`; jungle `-857.626,2317.1,119.752`
(`docs/archive/LAUNCH_COMMANDS.md:447-462`, `docs/OPS.md:107-111`). Requires a restart; the
normal launcher ignores it (save flow wins). Fits "jump to a scene on relaunch," not console/HUD.

## Recommended minimal implementation (option 1)

New console arm in `src/console.rs:371` `execute()`: `tp <x> <y> <z> [yaw pitch roll]`.
Reuse the fail-closed engine-call pattern from `src/game/daylight.rs:24-96`:

1. `GetModuleHandleA("FC3_d3d11.dll")` → module base; add the export offsets (`0x10cbfd70`, …).
2. Verify prologue bytes against the verified build (as `daylight.rs:34-45`); **fail closed** on
   mismatch; guard every deref with `region_readable` (`daylight.rs:87-96`).
3. Resolve the player object (Q1 — see open questions).
4. Gate on in-game state (`src/game/gamestate.rs` endofgame registration); refuse before a world
   exists (precedent: `docs/OPS.md:83-85`, world-dependent commands run before a world).
5. Call `FCE_Object_SetPos(obj, x, y, z)`; optionally `FCE_Object_DropToGround` to settle z.
6. View: call `FCE_Camera_SetAngles(a0,a1,a2)` @`0x10cc0300` (sets cam+0x90/0x94/0x98, clamped).
7. Verify: read back `cam_pos` from `Local\FC3TAA_Cam` (`src/camera.rs:858-862`, OFF_CAM+52/56/60)
   and take a screenshot.

## Thread safety

- The proxy console runs commands **synchronously on the Present thread** (`src/console.rs:371`).
  Precedent: frame-synchronous engine commands dispatched from Present **hang** (`game screenshot`
  freezes the window; the bridge was removed 2026-12-27 — `docs/OPS.md:103-104`, commit `4fe9e8c`).
- `FCE_Object_SetPos` writes engine physics globals from Present while the logic thread simulates
  the player every frame → a **torn-state data race** (a multi-field update is not atomic). This is
  the top risk; run with `FC3_TAA_CRASHLOG=1` and treat any hang/crash as a verdict against option 1.
- The move request (option 2) is queued and processed by the logic thread → inherently safer. If
  option 1 proves unstable, option 2 is the thread-safe path (subject to Q5).
- Mitigations: one-shot command, in-game gate, fail-closed prologue check, `region_readable` guards.

## Verification plan

Per the FC3 validation rules (a visual issue needs visual proof, not just logs):

1. Launch, `enter`, reach outdoors (exit loop).
2. Record baseline `cam_pos` (`Local\FC3TAA_Cam`) + screenshot.
3. `tp 333.63 964.5 124.465 0 0 0` (the beach benchmark coords).
4. Re-read `cam_pos` → must match the target within tolerance; screenshot → beach scene.
5. Repeat for the jungle coords and a view-angle variant.
6. Evidence → `evidence/teleport/`.

## PASS 7 — Q1 resolved: runtime player-object pointer recipe

**Player identification (verified).** The engine's own teleport native `FUN_111d1100`
(`TeleportToCurrentObjective`) enumerates entities and picks the player with the filter
`*p != 0 && *(char*)(p+0x40) != 0`; it teleports only when **exactly one** entity matches
(pass-1 T1). So **the byte at `obj+0x40 != 0` uniquely marks the player.**

**Route A — ObjectManager (clean C API, global `DAT_1282aec4`).** `FCE_ObjectManager_GetObject`
(`0x10cbb530`) / `GetObjectCount` (`0x10cbb560`) decompile to a flat pointer array:

```c
int*  base = module_base;                    // FC3_d3d11.dll, image base 0x10000000
int   mgr  = *(int*)(base + 0x282aec4);      // ObjectManager singleton  (DAT_1282aec4)
int   cnt  = *(int*)(mgr  + 0x78);           // object count   (GetObjectCount)
int*  arr  = *(int*)(mgr  + 0x74);           // object-pointer array
void* player = NULL; int hits = 0;
for (int i = 0; i < cnt; i++) {
    void* obj = (void*)arr[i];               // GetObject(i) = arr[i]
    if (obj && *(unsigned char*)((int)obj + 0x40)) { player = obj; hits++; }
}
// expect hits == 1
```

CAVEAT: the ObjectManager API is editor-only (zero internal callers, pass-5 I4). Its runtime
population, and whether its objects carry the `+0x40` flag, are **unverified** — log `cnt`/`hits`
on the first live run.

**Route B — runtime entity list (verified to contain the player).** The list `FUN_11161b10` walks
is a circular intrusive list: head at `ctx+0x28`, entity pointer at `node+0x18`, advance via
`FUN_106bdd10`. The player is the unique `+0x40` entity. CAVEAT: the list lives in the Lua/game
context the proxy must obtain — harder to reach from the proxy than Route A.

**Position-offset discrepancy — the one thing a live run must settle.**
- Lua entity (feeds the engine move request): X = float@`+0x28`, zone = int@`+0x2c`, Y = float@
  `+0x30`, each coord `+50.0` (`DAT_11f2a930`). **2D + zone, no Z.**
- FCE object (`FCE_Object_GetPos` `0x10cbb580` / `SetPos` `0x10cbfd70`): X/Y/Z = floats@
  `+0x2c`/`+0x30`/`+0x34`. **3D.**

`+0x2c` is an int in one layout and a float in the other, so the Lua entity and the FCE object are
**not the same layout**. Before wiring `FCE_Object_SetPos`, dump the `+0x40`-flagged object's
`+0x20..+0x40` and confirm (a) which fields hold the 3D position and (b) that this object is the one
`FCE_Object_SetPos` expects.

**Validation offsets.** Position floats (per the dump above); `obj+0xc` = physics-body id (`>= 0`
gates `FCE_Object_SetPos`'s physics sync `FUN_10cc7d00`); sanity-check the position against world
range (beach ≈ `333.6, 964.5, 124.5`).

**In-game gate alternative.** `FCE_Editor_IsIngame` (`0x10cbb400`) reads `DAT_1282ae8c` and tests a
bounds-checked array element `== 3` — a second gate candidate besides the endofgame registration
(exact semantics unconfirmed).

## Q4 verdict — camera angles (pass 7, with a CORRECTION)

**`FCE_Camera_SetAngles(a0,a1,a2)` @ `0x10cc0300` SETS the angles.** The earlier "appears to discard
its args" was wrong. Raw disasm (pass 6): the export stores its 3 float args (`[EBP+0x8/0xc/0x10]`)
into a local, then calls mutator `FUN_10cf9cf0` with the new **position** on the stack
(`param_2 = cam+0xc`, the current position) and the new **angles via the EAX register**
(`EAX = &local`). The mutator reads position from `param_2`, angles from `EAX`, clamps the angles
(`FUN_10cf9350`), and writes `cam+0xc/0x10/0x14` (pos) + `cam+0x90/0x94/0x98` (angles), setting
dirty flag `cam+0x69 = 1`. Ghidra typed the export `void FCE_Camera_SetAngles(void)`, hiding the
register arg — that is why it looked like the args were dropped.

- **Angle order:** `a0→+0x90`, `a1→+0x94`, `a2→+0x98`. Each clamped to its own range:
  `[cam+0xc4, cam+0xd0]`, `[cam+0xc8, cam+0xd4]`, `[cam+0xcc, cam+0xd8]`. `a1` has a distinct range
  → likely pitch.
- **Persistence:** a write to `cam+0x90` holds until the next mutator call or camera update. The
  camera object is referenced by 49 distinct functions incl. runtime code (pass-7 K5), so it is
  plausibly the game camera — but whether the player look-controller rewrites the angles each tick
  (snap-back) is a **live-experiment** question. For a stable teleport view you may need the
  player's look orientation, not just the camera.
- **Units:** unconfirmed for the FCE API. Launch `-spawnangle` uses deg→rad (`DAT_11f32198` = π/180);
  dumping the clamp values at `cam+0xc4..0xd8` on a live run would reveal the convention.

## Prologue bytes — `FCE_Object_SetPos` @ `0x10cbfd70` (fail-closed check)

From the retail PE (file offset `0xcbf170`), the null-check prologue is **17 bytes** (the quoted
"16-byte" string actually runs through the `JZ` displacement):

```
55 8b ec 83 e4 f8 83 ec 0c 56 8b 75 08 85 f6 74 6f
PUSH EBP | MOV EBP,ESP | AND ESP,8 | SUB ESP,0xC | PUSH ESI |
MOV ESI,[EBP+8] | TEST ESI,ESI | JZ +0x6f        ; null-object early exit @0x10cbfdf0
```

- **Fixed prefix (offsets 0–14, 15 B):** `55 8b ec 83 e4 f8 83 ec 0c 56 8b 75 08 85 f6`
  — standard `PUSH EBP/MOV/AND/SUB/PUSH ESI` frame + arg load + null test.
- **Function-specific discriminator (offsets 15–16):** `74 6f` = `JZ rel8` with displacement
  `0x6f` (target `0x10cbfdf0`, the null-object exit). This displacement is unique to this build/
  function — verify it as the second window, exactly like `daylight.rs:34-45` (fixed prefix window
  + discriminator window). **Fail closed** on mismatch; guard the call with `region_readable`.

## Open questions (need live experiments)

- **Q1 (RESOLVED statically, pass 7):** player-pointer recipe in §"PASS 7". Player = unique
  `obj+0x40 != 0` entity; enumerate via ObjectManager `DAT_1282aec4` (Route A) or the entity list
  (Route B). **Remaining live check:** the Lua-entity vs FCE-object position-offset discrepancy
  (`+0x28/+0x2c/+0x30` vs `+0x2c/0x30/0x34`) — dump the player object to confirm the 3D position
  fields and that `FCE_Object_SetPos` targets it.
- **Q2/Q3:** does `FCE_Object_SetPos` **persist** in retail SP, or does the character controller
  overwrite it next tick? (Editor API, no internal callers.) Cheap test: one `tp` + `cam_pos`
  readback + screenshot.
- **Q4 (CORRECTED, pass 7):** `FCE_Camera_SetAngles` does NOT discard its args (they reach the
  mutator via EAX) — see §"Q4 verdict". **Remaining live check:** does the per-frame player
  look-controller overwrite `cam+0x90` (snap-back), and the angle units/order.
- **Q5:** does the move request (option 2) carry a **third** coordinate, or is it 2D+zone? This
  decides whether it can meet the arbitrary-3D requirement at all.
- **Q6 (save persistence — hard limit):** a runtime position change is likely written to the save
  on the next autosave/manual save. **Saves and `data_win32/` are read-only per project hard
  limits.** Teleport must be treated as **session-only** — do not save afterwards, or the position
  persists and violates the limit. Flag this before any live test that saves.

## Verdict

### Follow-up: limits of the bulk-write search

#### Live controller and physics trace (2026-12-29)

**Native roll and culling.** The startup hook at RVA `0x18ac8cc` modifies the
up vector before engine normalization. Filtering views by proximity to the
player selected the gameplay views that the earlier single-caller test missed.
At 30 degrees, the screenshot and published camera both rolled. The six native
frustum planes at camera `+0x230` were read in the same run. Side-plane normals
had dot products near zero with rolled up, while top and bottom normals had
dot products near zero with rolled right. See `evidence/fc3_teleport/`
`native-hook-player-views.png` and `discovery/native-frustum-basis.txt`.

**Isolated campaign prototype.** The console accepts `tp x y z yaw pitch roll`
with angles in degrees. It was developed against an isolated save session
(`-TeleportSandbox`, since removed — see the note below). It queues to the
native look update, resolves the controller in that
call, checks the physics position against the engine's player position, and
sets the view roll before camera and frustum construction. Position and angle
writes through this combined command still require a live test. Long-distance
streaming, collision recovery, and position at a destination that is unloaded
remain unverified.

**Sandbox gate removed (2026-12-29).** At the operator's request the
`FC3_TAA_TELEPORT_SANDBOX` requirement was dropped: the launcher switch was
more friction than the risk, autosave writes to the real saves during
teleport testing are accepted as easily revertible, and a changed save is
straightforward to revert. `tp` now installs on any campaign session whose
engine build matches the verified prologues; `fc3_save_sandbox.ps1` remains
an optional tool. The AGENTS.md save read-only rule is left for the operator
to update.

The save isolation tool copied and verified six files with Ubisoft Connect
closed, then swapped the copies into the active folder. On launch the client
reset offline mode and logged ownership-connection failures before starting
the game. The original folder was restored and all six hashes matched the
backup. Cloud sync and the launcher mode were restored after the originals
were back in place.

**Engine camera roll.** A later breakpoint probe at `FC3_d3d11.dll + 0x18ac8cc`
rotated the up vector at `ESI + 0x40c` around the forward vector at
`ESI + 0x400`, after `FUN_118ac710` populated those vectors. The probe filtered
on the observed gameplay source and destination objects. It logged 375 matches
with zero reported write failures, and the scene visibly tilted in
`evidence/fc3_teleport/roll-view-source-active.png`. This runs before native
view-matrix construction: `FUN_11503f60` uses these vectors to build an
orthogonal basis. This confirms a native render-camera input for roll. It does
not establish which basis culling uses, or provide a persistent proxy hook.
The heap and stack addresses in the probe logs are specific to that process.
The captured return address resolves to `FUN_1175cc00` at call site
`0x1175cfad` (Ghidra image base `0x10000000`). Ghidra found eight direct
callers of `FUN_118ac710`, so a hook on the shared function needs a gameplay
caller or camera identity check. See `research/ghidra_tp_camera_callers.py`
to reproduce the caller list and decompile the observed gameplay caller.

The current project instructions keep saves read-only. Before any further live
position writes, establish a verified way to prevent those writes from reaching
the real saves through autosave. The prior backup is recovery evidence, not
save isolation.

**Follow-up roll probe.** An opt-in diagnostic rotates the rendered camera
basis on writable 896-byte `WRITE_DISCARD` uploads. Launch with
`pwsh -NoProfile -File tools/build/launch_game.ps1 -RollProbe 30`; omit the
switch to disable it. A 30-degree trial changed the published camera matrix
and visibly tilted the scene (`evidence/fc3_teleport/roll-upload-probe.png`).
Position, yaw and pitch were also changed during the same run
(`evidence/fc3_teleport/combined-after.png`). This is a rendering-stage probe,
not a verified gameplay camera or culling update; the image exposes geometry
at scene edges, so it is not yet a complete roll implementation. The user
requested that this opt-in diagnostic be retained.

Before the isolated campaign prototype, the legacy `tp` accepted three
coordinates and rejected extra arguments. The legacy editor setter has since
been removed from the console path. An engine autosave can still write to the
disposable copy during an isolated session.

The user authorized campaign testing with possible autosaves after a backup.
Six files from Ubisoft Connect's Far Cry 3 `46` save directory were copied to
`evidence/save-backup-20261229/46` and verified against the originals by
SHA-256. The clean diagnostic proxy build was deployed before the run.

In one process, a hardware write breakpoint traced the global player-height
position `FC3_d3d11.dll + 0x282b100` through `FUN_10ed0d00` to a transform
updated by `FUN_11707a70`, called from `FUN_116e65c0`. The active controller's
virtual position getter ultimately reads `[[[body+0x154]+0x60]+0x18]+0x30`.
The body was reached from the candidate view object as
`[[[view+0x1c]+0x1f0]+0x38]`. These pointers were live heap values, not stable
addresses. A scan for the view-object vtable at module RVA `0x1fb938c` found
five candidates in this run, of which only one had a non-null complete physics
chain. In a second process, the same vtable scan and comparison against the
engine-global position again found one matching object. This is a lead, not a
general-purpose validated player resolver.

A single write to that position vector moved X about 2 units; the published
camera followed, and a subsequent walk changed both positions. A later 10-unit
X write likewise moved the camera and position; Z subsequently fell under
gravity. Captures are `evidence/fc3_teleport/before-physics-write.png`,
`after-physics-write.png`, and `ten-metre-write.png`. These tests do not prove
long-distance streaming, collision correctness, thread safety, or persistence
across game updates in all situations.

The same view object's floats at `+0x584` and `+0x58c` changed the published
camera pitch and yaw respectively, in radians, in this session. Setting the
middle field `+0x588` to 0.7 persisted in memory but did not change the
published rotation matrix in the observed gameplay view; it was restored to
zero. Thus nonzero roll remains unverified and the full six-parameter goal is
not met. Relevant captures include `yaw-write.png` and `pitch-roll-write.png`.
An independent four-second test continuously wrote a 0.6-radian quaternion
and enabled the nearby `+0x461/+0x462` override flags; both flags read back as
set, but the published rotation matrix remained unchanged throughout. The
test does not prove that this override affects the gameplay camera or that
the writes landed at the correct phase. The probe cleared its flags afterward.

Two earlier runs ended with Windows exception `0x80000004` after the original
hardware-breakpoint probe detached. `research/debugger/tp_watch.rs` adds stack
capture and disarms breakpoints while the debug event still suspends the game;
the game remained responsive through multiple captures with this version. The
user chose to keep this temporary research probe. This observation does not
prove that the debugger is safe for every workload.

The four saved `evidence/fc3_teleport/discovery/bisect*.json` runs did not
identify an authoritative player address; one records a crash. A camera
position change alone does not establish player or physics movement. The
binary-search assumption is also unproven: candidates may include transient
copies, multiple interacting fields, and values overwritten between writes.
After a crash, heap addresses from that process cannot identify a target in a
new run. Further write tests need independent player and view verification.

The current `tp` command accepts XYZ only and calls the unverified editor
path; it does not satisfy the required XYZ plus yaw/pitch/roll contract.
Avoid interpreting it as a completed session-only teleport. In particular,
not manually saving is not protection against an automatic save. Before a
campaign write experiment, establish a tested way to prevent writes to the
real saves, including any automatic or cloud synchronization path.

### Retail follow-up

The proxy console already exposes `tp`, `tpdump`, and `tpglobals`. The campaign run found the editor ObjectManager null and the alternative entity-list context a stub. That rules out the tested editor-based player lookup in this retail session. The static pointer recipe below is historical.

A custom console command remains possible if it queues a request to a verified retail logic-thread path. The next probe would observe a known-good retail relocation, such as fast travel on a save with an unlocked destination, and identify the request handler, coordinate payload, and streaming order. The existing zone-plus-two-floats candidate has not demonstrated arbitrary XYZ or safe session-only behavior. Use benchmark `-spawnpos` for repeatable capture locations while that remains open.

**Q1 is now resolved statically:** the player is the unique `obj+0x40 != 0` entity, reachable via
the ObjectManager (`DAT_1282aec4`, clean API) or the runtime entity list. **Q4 is corrected:**
`FCE_Camera_SetAngles` sets the angles (via an EAX register arg), not "discards" them. Option 1
remains the only arbitrary-3D + view route, but two live checks gate it: (1) confirm the player
object's 3D position fields (the Lua/FCE offset discrepancy), and (2) confirm `FCE_Object_SetPos`
persists against the character controller and the camera angles survive the per-frame update. Both
are cheap (one `tp` + `cam_pos` readback + screenshot). The Present-thread race and the read-only
save limit (Q6) still apply.

### 2026-12-29: six-axis console smoke test

With a disposable copy of the campaign saves active and cloud synchronization disabled,
`tp 1463 1302 135 30 10 20` was queued and moved the camera from approximately
`(1461.724, 1301.782, 136.152)` to `(1462.767, 1302.102, 136.146)`. The HUD
reported yaw/pitch/roll `30.0 / 9.9 / 20.0` degrees and the view was visibly tilted
(`evidence/fc3_teleport/test-console.png`, `hud-diagnostics.png`). Camera XYZ is
not the player root; offsets and physics make it inappropriate to compare the two
as identical coordinates. This checks a nearby move only, not long-distance streaming,
collision safety, persistence across reload, or culling at the destination.

A console history check exposed an issue (fixed in commit `5015bae`): Up after reopening did not visibly
recall the command, and typing after that produced reversed text; the attempted
zero-roll return command was rejected (`evidence/fc3_teleport/return-crop.png`).
Therefore the return and zero-roll test remain open. The original six save files were
restored and SHA-256 checked against `evidence/save-backup-20261229/46` after closing
the game and Ubisoft Connect; the previous cloud-sync settings were restored.
