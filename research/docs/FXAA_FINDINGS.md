# FXAA_FINDINGS — where FC3_d3d11.dll decides to enable FXAA, and how to force it off

Started 2026-12-09 under goal "investigate, hook later". Question stated as one
checkable sentence: **where in FC3_d3d11.dll does the hidden `FXAALevel` value from
GamerProfile.xml (`<Post><quality ... FXAALevel=.../>`) decide whether the FXAA post
pass runs, and what can a proxy hook to force FXAA off without touching the config
file?**

Method per REVERSE-TIPS.md §5: offline string/byte scan first (authoritative, cheap),
Ghidra decompile of the referencing functions second. Addresses are Ghidra addresses
(0x10000000 + file rva). Verified vs. inferred is marked per finding.

> **Archived 2026-12-19.** The investigation is closed and the shipped lever is §5f.
> §4 is the original plan; §5a records where its claims were wrong. Kept as the
> reverse-engineering record — see `docs/CURRENT-ISSUES.md` for current state.

---

## 1. The FXAA string surface (verified, offline byte scan 2026-12-09)

Strings in `.rdata` (rva = file offset + 0x1a00, per GHIDRA_FINDINGS §address-correction):

| string | rva | ghidra addr |
|---|---|---|
| `FXAA` | 0x1f68831 | 0x11f68831 |
| `FXAASrc` | 0x1f68d58 | 0x11f68d58 |
| `FXAA` | 0x1f6c3bc | 0x11f6c3bc |
| `FXAAParams` | 0x1f6f038 | 0x11f6f038 |
| `FXAA` | 0x1f6f118 | 0x11f6f118 |
| `FXAA quality level (0=off, 1=normal, 2=ultra).` | 0x1f72f7c | 0x11f72f7c |
| `FXAALevel` | 0x1f72fac | 0x11f72fac |
| `PostFxQuality` | 0x1f74808 | 0x11f74808 |
| `GameDepthOfField` | 0x1f72e18 | 0x11f72e18 |
| `CinematicDepthOfField` | 0x1f72e54 | 0x11f72e54 |
| `CustomQuality` | 0x1f3a6a0 | 0x11f3a6a0 |
| `ultrahigh` / `veryhigh` (quality-id names) | 0x1f31a84 / 0x1f31b30 | 0x11f31a84 / 0x11f31b30 |

Note the cvar help text: **FXAA quality is 0=off, 1=normal, 2=ultra** — three levels,
not the wiki's binary on/off. The wiki's `FXAALevel="0"` maps to cvar value 0 = off.

### 1a. Code references to those strings (verified, `.text` byte scan, needle = absolute VA)

Each hit confirmed by the preceding `68` (`push imm32`) opcode, per GHIDRA_FINDINGS §9c:

| ref rva | string pushed | context |
|---|---|---|
| 0x150deef | `MSAALevel` | profile/quality parser |
| 0x150dfd7 | `SSAOLevel` | same cluster |
| 0x15111b1 | `PostFxQuality` | profile parser |
| 0x151521e | `GameDepthOfField` | `<Post>` parser cluster |
| 0x151528f | `CinematicDepthOfField` | same cluster |
| 0x151551e | `FXAA quality level...` help text | same cluster |
| 0x1515535 | `FXAALevel` | same cluster |
| 0x1ce700 | `FXAAParams` | AA param-provider registration (GHIDRA_FINDINGS §2b: FUN_101ce690) |
| 0x15c05af | `FXAASrc` | material/shader name site |
| 0x18a5e24 | `FXAA` @0x11f6f118 | data ref (preceded by `00 00`, not a push) — likely a name/registry table |

The five `0x1511xxx–0x1515xxx` refs sit in one ~16 KB code region — the settings
parser. Decompiled in §2a/§2b.

## 2. The `<Post>` parser and the FXAA decision

### 2a. CVar registration (verified, Ghidra decompile `logs/ghidra_fxaa.txt`)

The XML attribute names are **console variables (cvars)**, registered once at startup:

- **`FUN_115150b0`** (rva 0x15150b0) registers the **Post-group** cvars via
  `FUN_11acb320(name, slot, descriptor, category=0x13)`, in this order with slots:
  `PostFXLevel` 0x14, `ArtisticPost` 0x18, `GameDepthOfField` 0x1c,
  `CinematicDepthOfField` 0x20, `DepthOfFieldHalfSize` 0x24, `MotionBlur` 0x28,
  `CloudShadows` 0x2c, `DepthDownsample` 0x30, `ParticleBuffer` 0x34,
  **`FXAALevel` 0x3c** (descriptor: "FXAA quality level (0=off, 1=normal, 2=ultra)"),
  then SSAO-group cvars. It is called once from **`FUN_115157b0`** (guard global
  `DAT_12829f26`).
- **`FUN_11510d20`** (rva 0x1510d20) registers the **CustomQuality-group** cvars
  (`ResolutionX` 0x8, ..., **`PostFxQuality` 0x28**, `TextureQuality` 0x2c, ...) via
  `FUN_11acaba0`. Called once from **`FUN_1151920`** (guard `DAT_12829f34`).
- **`FUN_1150de60`** (rva 0x150de60) registers the render-profile cvars:
  **`MSAALevel` slot 0x784**, `AlphaToCoverage` 0x788, **`SSAOLevel` slot 0x794**
  (help: "0=off, 1=SSAO, 2=HBAO(ps), ... 6=HDAO(cs blur)"). Guard `DAT_12829f35`.

Note: `FXAALevel` slot **0x3c** and `PostFxQuality` slot **0x28** are small offsets —
they look like offsets into a post-process settings block, not global IDs. The cvar
register helpers (`FUN_11acb320` etc.) have **0 direct E8 callers** — registration is
dispatched indirectly (vtable/function-pointer), consistent with GHIDRA_FINDINGS §0/§4.

### 2b. The `<Post><quality>` XML handler (verified, `logs/ghidra_fxaa2/3/4.txt`)

The exact string `Post` (rva 0x1f75be0) is pushed at **.text rva 0x1eb98a** — the only
two code refs. It is inside **`FUN_101eb980`** (rva 0x1eb980, 122 B), the constructor
of the XML element handler for `<Post>`:

```c
void FUN_101eb980(undefined4 param_1) {
  *obj      = &PTR_purecall_11f321ac;   // then re-vtabled to &PTR_FUN_11f76430
  obj[1]    = &DAT_11f75be0;            // "Post"      (element name)
  obj[2]    = FUN_11798fc0("Post");     // string hash
  obj[4]    = 0x13;                     // category 0x13 (same as the cvar category)
  obj[5]    = 0x33c;
  obj[6]    = param_1;
  obj[7]    = "quality";                // child element
  obj[8]    = FUN_11798fc0("quality");
  obj[0xb]  = &DAT_11f3af10;            // "id"  (rva 0x1f3af10 — verified string)
  obj[0xc]  = FUN_11798fc0("id");
}
```

So the handler binds element `Post` → child `quality` → attribute `id` — exactly the
wiki's `<Post><quality ... id="x"/></Post>`. Its vtable (`PTR_FUN_11f76430`, rva
0x1f76430, dumped in `logs/ghidra_fxaa3.txt`):

| slot | function | role (inferred from decompile) |
|---|---|---|
| 0 | `FUN_101eba00` | attribute node handler → dispatches `FUN_101ed4f0` |
| 1 | `FUN_101eb840` | attribute node handler → dispatches `FUN_10052590` (string values) |
| 4 | `FUN_101ebd00` | `Member` lookup handler → dispatches `FUN_10052680` |
| 6 | `FUN_10316060` | getter `return *(param+0x18)` |

All dispatch functions (`FUN_101ed4f0`, `FUN_10052590`, `FUN_10052680`) are
**listener/notification plumbing**: they iterate a linked list
(`FUN_10023280` / `FUN_106bdd10`) and invoke per-listener vtable methods with the
attribute value. The cvar system is one of those listeners — i.e. the XML attribute
`FXAALevel` is applied to the registered `FXAALevel` cvar (slot 0x3c) through this
generic path, which is why the string `FXAALevel` has only the one registration ref.

**Cvar value storage (verified shape):** `FUN_11acb320` (rva 0x1acb320) builds a
cvar descriptor object — vtable `PTR_FUN_11f5dcb4` (16 members, dumped in
`logs/ghidra_fxaa4.txt`), name, name-hash, category, **slot**, descriptor string —
then wraps it via `FUN_10638fb0(1)` (generic allocator). The vtable's slots 13–15
(`FUN_1013d6d0/700/730`) and 0–1 (`FUN_1013d5e0/610`) are the candidate get/set/reset
methods.

### 2c-bis. Slot = offset into the settings struct (verified by one example)

In `FUN_115bfc00` the SSAO level is read as `*(param_1[4] + 0x794)` — and **0x794 is
exactly SSAOLevel's registration slot** (`FUN_1150de60`: `FUN_11acb320("SSAOLevel",0x794,...)`).
The value is then written to the renderer at `+0x2a8`. So cvar slots are offsets into
a settings block the renderer reads directly. **FXAALevel's slot is 0x3c**, so its
runtime consumers read `[reg+0x3c]` off the same block. A `.text` scan found only
**5** `[reg+0x3c]` reads in the post-effects/AA region (rva 0x15bada6, 0x15bb067,
0x15bc532, 0x15c1a4f, 0x18af4f5) — decompile pending (`logs/ghidra_fxaa5.txt`).
Caveat: 0x3c is a common struct offset, so these are candidates, not proof.

### 2c. The AA renderer (verified structure)

- **`FUN_118a5c20`** (rva 0x18a5c20, 1269 B) is the **AA renderer constructor**:
  it creates the object via factory `FUN_115a0040(..., "AARender", ...)` (string at
  0x11f6f0cc), stores the name `&DAT_11f6f118` ("FXAA") at `obj+0xb0`, gets the
  parameter provider via `FUN_101ce960()` (the `CAARendererParameterProvider`
  family — registers `FXAAParams`, see 2d), and fills `FXAAParams`-style fields:
  `TexelSizeRcp` at +0xd0/+0xd4 (`1/width`, `1/height` from `param_2`), `RcpFrame`
  variants at +0xf0..+0x160 scaled by constants `DAT_11f16b1c`, `DAT_11f25984`,
  `DAT_11f28030`, `DAT_11f2894c`, `DAT_11f2807c`, `DAT_11e9fdac`. This matches the
  `CAARendererParameterProvider` parameter list in GHIDRA_FINDINGS §2b.
- Its caller is **`FUN_115bc9a0`** (same post-effects module as `FUN_115bfc00`, the
  big post-setup function that registers ~13 post-effect callbacks). **Decompile
  pending** — this is where "run the AA pass or not" is expected to be decided.
- Inside `FUN_118a5c20`: a capability gate `(**(code**)(*DAT_12829f68 + 0x15c))()`
  (`DAT_12829f68` = a device/renderer-manager global referenced from ~20 sites incl.
  0x191530, 0x19d95b, 0x1df2c8..0x1df7a2, 0x200956), plus `if (1 < *(uint*)(param_3 + 0x390))`
  adding a flag — candidate runtime gate, meaning unconfirmed.

### 2d. The FXAA on/off decision chain (verified structure, rounds 5–6)

The per-frame post pipeline is **`FUN_115c18d0`** (rva 0x15c18d0, 422 B) — the post
render entry: it calls `FUN_115bfc00` (the big post-setup, rva 0x15bfc00, 7281 B) and
sets `DAT_12829edd/ede` from `DAT_1284a81c/838`.

Inside **`FUN_115bfc00`** the AA decision chain is (verified decompile,
`logs/ghidra_fxaa5.txt`):

1. `uVar24 = *(puVar18 + 0x3c)` — a `[reg+0x3c]` read; 0x3c is FXAALevel's cvar slot
   (inferred: same block-base pattern as the verified SSAO read `param_1[4]+0x794`).
   `uVar24` is passed as the 9th argument into the post-pipeline vtable call
   `(**(code**)(*param_1 + 100))(...)` and onward into `FUN_10199540`.
2. The **AA factory gate**: `if (*(char*)(param_5 + 0x1f) != 0) { ... FUN_115bc9a0(param_1, ppuStack_f88); ... }`
   — `param_5` is a per-frame post-state buffer (`local_98` in `FUN_115c18d0`);
   byte `+0x1f` is the "run AA this frame" flag. **When the flag is 0, the AA
   renderer factory is never called and no FXAA pass is set up.**
3. **`FUN_115bc9a0`** (rva 0x15bc9a0, 126 B) is the AA renderer factory: it calls
   the AA ctor `FUN_118a5c20` with `param_8 = *(param_2 + 0x20)` — the per-frame
   "AA enabled" byte. In the ctor (`logs/ghidra_fxaa.txt` [9]), `param_8 == 0` makes
   it clear the enabled flag (`unaff_ESI[10] = 0`) and return before arming the
   FXAA parameter block.
4. The per-frame post draw **`FUN_115be8b0`** (rva 0x15be8b0, 530 B) reads the same
   gate: `if (*(param_2 + 0x1f) != 0 && *(unaff_ESI + 0x4c) == -1)` swaps in the AA
   source buffers (`local_28 = *(unaff_ESI + 0x3c)`) and passes
   `*(param_2 + 0x20)` as the last argument of the composite call `FUN_11569490`.

**So the decision is two bytes in the per-frame post-state buffer:**
`+0x1f` (create/enable AA renderer) and `+0x20` (AA enabled for this draw). FXAA runs
only when both are set. Where the buffer is filled from the FXAALevel cvar value is
the one link not yet pinned by a decompile — the flag writes to `[reg+0x1f]` outside
the post module are few (19 `C6 4r 1F` sites in `.text`, none in rva
0x15b0000–0x15d0000), so the fill happens through the quality/cvar apply path
(§2b listeners) rather than a direct store in the renderer. **Inferred, not verified:**
the XML `FXAALevel` value reaches `+0x1f/+0x20` through that listener path, which is
why the wiki's hidden `<Post>` section works without any code change.

### 2e. The gate instruction, pinned (verified byte scan 2026-12-09)

Scan of the two gate functions for `cmp/mov/test byte ptr [reg+0x1F]` (opcodes
`80/8A/F6` with modrm disp8 = 0x1F) found four sites; the two that implement the
decision:

| rva | ghidra addr | file offset | bytes | meaning |
|---|---|---|---|---|
| 0x15c1473 | 0x115c1473 | 0x15c0873 | `80 7E 1F 00 0F 84 C4 00 00 00` | **`cmp byte ptr [rsi+0x1F],0` + `je +0xC4`** — the AA-factory gate: zero skips the `FUN_115bc9a0` call block in `FUN_115bfc00` |
| 0x15be99f | 0x115be99f | 0x15be09f | `80 79 1F 00 75 64` | `cmp byte ptr [rcx+0x1F],0` + `jne +0x64` — draw-side gate in `FUN_115be8b0` |
| 0x15c0560 | 0x115c0560 | 0x15bf960 | `80 7E 1F 00 8B 08 ...` | second read of the same byte in `FUN_115bfc00` (FXAASrc material selection near the 0x15c05af string push) |
| 0x15bea38 | 0x115bea38 | 0x15bde38 | `80 7A 1F 00 89 4D DC ...` | second read in `FUN_115be8b0` |

So the decision point at instruction level is **`0x115c1473`** (file rva 0x15c1473,
file offset 0x15c0873 in `FC3_d3d11.dll`): the `je` at 0x115c1476 is taken exactly
when the per-frame post-state byte `+0x1f` is zero, skipping AA-renderer creation.
`rsi` there holds `param_5`, the per-frame post-state buffer (`local_98` of
`FUN_115c18d0`).

What remains **not** pinned: the instruction that *writes* `+0x1f` from the FXAALevel
cvar value (the 19 `C6 4r 1F` stores in `.text` are all outside the post module, so
the fill goes through the §2b cvar/listener path). That link is inferred, not verified —
but §3b's empirical result (toggling the XML value flips the rendered output in-world)
confirms the connection exists, and the §4 hook plan does not depend on the write site.

## 3. Empirical confirmation (XML toggle experiment)

Backup taken 2026-12-09: `evidence/fxaa/GamerProfile_backup_20261209.xml`
(md5 821639722b72fd5af5bf9c4d0560e95e). File state as found: **not read-only**
(attributes: Archive) — that state is preserved on restore. Config as found: no
`<Post>` section; `PostFxQuality="low"`, `Quality="custom"`, `MSAALevel="0"`,
`SSAOLevel="6"`.

Design: each run edits `<RenderProfile>` (insert after `</CustomQuality>`, per the
wiki): `<Post><quality GameDepthOfField="0" CinematicDepthOfField="0"
MotionBlur="0" FXAALevel="N" id="low" /></Post>`; `id="low"` matches the in-game
`PostFxQuality="low"`. The game is killed with `taskkill /F` after capture so it
never rewrites the profile; the file content was re-verified before every run.

### 3a. Main-menu runs (1–3): the menu is FXAA-insensitive

| run | `<Post>` FXAALevel | screenshot | HUD render passes |
|---|---|---|---|
| 1 | (section absent — baseline) | `run1_baseline.png` | 37 |
| 2 | `0` (off) | `run2_fxaa_off.png` | 32 |
| 3 | `2` (ultra) | `run3_fxaa_ultra.png` | 34 |

Pixel diff (mean |Δ| over the 1286x749 frame): r1–r2 = 4.83, r2–r3 = 4.23 — i.e. the
off-vs-ultra difference is *smaller* than the baseline-vs-off difference, and both are
the same order as the animated-scene noise (the menu background has swimming fish and
a rotating news feed; a same-state repeat was planned but not needed once the menu was
abandoned). Menu-text gradient energy: r1 1.04/0.51, r2 1.10/0.54, r3 1.17/0.60 —
again no monotone FXAA signal. **Conclusion: the main menu renders a soft, low-contrast
scene (water, glow-lit UI text) on which FXAA produces no measurable change; the menu
cannot confirm or deny the code path.** The toggle was proven to be *read* (the profile
kept our `<Post>` section across runs — the game did not rewrite it), but its visual
effect must be tested in-world.

### 3b. In-world runs (the decisive pair)

No in-world entry point existed in the workflow notes, and the project rule is
"never start a NEW GAME". The save-slot panel (`STORY` → submenu) shows an existing
save (**SAVE 3 / CHAPTER 9 / DR.EARNHARDT'S MANSION / SURVIVOR, 12-06-2026**), so the
route is *continue existing state*: main menu → click `STORY` (window px 560,240,
SendInput with an 800 ms hover-park) → submenu → `CONTINUE` is the default highlighted
item and activates with **Enter** (`ui_click.py --key 0D`; plain clicks on CONTINUE did
not register — the flash-menu needs the keyboard latch). Menu coordinates were derived
from pixel-band analysis of the captures, not by eye (first guesses were off by ~200 px).

| run | FXAALevel | screenshot | note |
|---|---|---|---|
| ig1 | `0` (off) | `inworld_fxaa_off.png` | mansion interior, draw calls 921, passes 58 |
| ig2 | `2` (ultra) | `inworld_fxaa_ultra.png` | same save, same camera pose, draws 936, passes 60 |
| ig2b | `2` (control) | `inworld_fxaa_ultra2.png` | second ultra frame, ~40 s later, no input sent |
| ig3 | section absent ("nothing") | `inworld_fxaa_none.png` | baseline XML, same save/pose, draws 966, passes 59 |

### 3b-bis. CORRECTION (2026-12-09, after user challenge): baseline = FXAA **off** at PostFX low

An earlier version of this section claimed "the baseline renders with FXAA enabled".
That was wrong, and the error is worth recording because of how it was made: the
three-way comparison used whole-frame pixel diffs against a *within-session* noise
baseline (0.87), while the three frames came from *different* sessions. The same-config
cross-session repeat added later (none s1 vs a second session of the identical config)
differs by **2.01** — the same magnitude as the "effect". Whole-frame diffs are
therefore useless here; only static-geometry gradient energy separates the states,
with a same-config repeat delta of ≈0.1.

Static-region gradient energy (coat rack / stained doors — geometry that does not
animate across sessions):

| config | coat rack | stained doors | cluster |
|---|---|---|---|
| none (no `<Post>`, PostFx=low) s1 | 7.38 | 7.60 | jaggy |
| none s2 (`level_low.png`, same config, 2nd session) | 7.51 | 7.69 | jaggy |
| explicit `FXAALevel="0"` | 7.42 | 7.67 | jaggy |
| PostFx=medium (no `<Post>`) | 6.89 | 7.14 | smooth |
| explicit `FXAALevel="2"` | 6.81 | 7.01 | smooth |
| ultra control (2nd frame, same session) | 6.82 | 7.04 | smooth |

Two clusters, separated by 0.6–0.7 against a same-config delta of 0.1:
**{no-section-at-low, FXAALevel=0} = jaggy = FXAA off**; **{medium, FXAALevel=2} =
smooth = FXAA on**. So with `PostFxQuality="low"` and no `<Post>` section the engine
already runs FXAA off — the wiki's `FXAALevel="0"` is a no-op there, and the hidden
section only matters for overriding *against* the preset (off at medium+, or on at low).

### 3b-ter. PostFX level → hidden FXAA state (partial: low and medium measured)

| PostFX level | `<Post>` section | FXAA state | evidence |
|---|---|---|---|
| low | absent | **off** | measured (`level_low.png`, static-region cluster) |
| medium | absent | **on** | measured (`level_medium.png`, smooth cluster ≈ ultra) |
| high / veryhigh / ultrahigh | absent | on (inferred, **not measured**) | monotone in level; not captured — see 3e |

Whether medium maps to FXAA level 1 and ultra to 2 is not separable at this scene's
sensitivity (medium vs ultra static-region delta 0.08–0.13, same magnitude as the
same-config repeat). The cvar help text ("0=off, 1=normal, 2=ultra") plus this result
is consistent with low→0, medium→1, high+→2, but that mapping is inference.

**Result — the toggle demonstrably controls FXAA in-world.** Metric: mean gradient
energy (|dx|+|dy| of luma) per region; FXAA removes high-frequency edge energy, so a
working FXAA switch must *lower* it when enabled.

| region | off | ultra | ultra-control | signal (off−ultra) | same-state noise |
|---|---|---|---|---|---|
| window frames | 5.67 | 4.72 | 4.71 | 0.94 | 0.01 |
| coat rack | 7.42 | 6.81 | 6.82 | 0.61 | −0.01 |
| desk/papers | 12.12 | 10.35 | 10.37 | 1.77 | −0.03 |
| stained doors | 7.67 | 7.01 | 7.04 | 0.66 | −0.04 |
| ceiling lamp | 5.50 | 5.36 | 5.39 | 0.15 | −0.04 |

The two ultra frames agree to ±0.04 gradient (frame mean |Δ| 0.87) — the saved scene at
this pose is static, so the off-vs-ultra gradient drop (0.15–1.77 per region, **20–60x
the same-state noise**) is caused by the `FXAALevel` value, not by scene change or TAA
jitter phase. Side-by-side 2x crops: `cmp_iw_windows.png`, `cmp_iw_coat.png`,
`cmp_iw_desk.png` (left = off, right = ultra; the diagonal stained-glass bars and the
coat-rack branches are visibly less stair-stepped with FXAA on). Whole-frame mean |Δ|
off-vs-ultra = 2.54 vs same-state noise 0.87.

This confirms the §2d chain end-to-end: the `<Post><quality FXAALevel=N>` value is read
from GamerProfile.xml into cvar slot 0x3c, gates the per-frame post-state bytes
`+0x1f/+0x20`, and thereby whether `FUN_115bc9a0` constructs the AA renderer and
`FUN_115be8b0` draws the FXAA composite. With `FXAALevel="0"` the engine runs its own
FXAA-off path — which is exactly the state the §4a hook stub forces.

### 3e. Boot blocker for the remaining levels (unresolved)

After the low/medium captures, every subsequent launch attempt (probes 2 and 3, and a
manual foreground launch) dies within seconds: `Start-Process` returns a pid, the
process is gone ≤2 s, DXVK's log (`bin/farcry3_d3d11_d3d11.log`) is not touched, the
proxy log is never created, no crash dump is written, exit code 0, Steam running, no
game window or dialog on screen (`evidence/fxaa/diag_launch_t8/t22.png`). The same
launch path worked for low/medium at 06:24–06:27 and for all earlier runs today, so
this is an environment-state change after 06:27, not a config or profile problem
(the profile was verified byte-identical to the as-found backup). high/veryhigh/
ultrahigh therefore remain unmeasured; the "on" entries above are inference.

### 3c. Post-experiment state (verified)

- `GamerProfile.xml` restored from `evidence/fxaa/GamerProfile_backup_20261209.xml`,
  md5 `821639722b72fd5af5bf9c4d0560e95e`; attributes `-rw-r--r--` (Archive, **not**
  read-only) — the state it was found in.
- No save files created or modified: every in-world session ended with `taskkill /F`
  (no graceful exit, no autosave); the docs dir contains only the three profile XMLs
  and the 2021 screenshots afterwards.
- `FC3_d3d11.dll` md5 `916c6d4b876d8be5f0ad68f50719a838` — unmodified; deployed proxy
  copies (`bin/d3d11.dll`, `bin/dxgi.dll`) md5 `9387b0e182ece86cc30c51f792b0b8be` —
  untouched by this investigation; no taaproxy source edits (`git status` shows only
  the new untracked findings file and Ghidra scripts).

## 4. taaproxy hook plan (plan only — no implementation in this goal; **implemented and corrected in §5, 2026-12-15**)

Goal: FXAA always off, no GamerProfile.xml edit, no binary patch shipped to disk.
The proxy already has the exact mechanism: `gamepatch.rs` saves/restores prologue
bytes of `FC3_d3d11.dll` functions at runtime (§9k/§9l of GHIDRA_FINDINGS did this
for the input readers). Two candidate targets, in preference order:

### 4a. Primary — stub the AA renderer factory `FUN_115bc9a0`

- Module `FC3_d3d11.dll`, image base `0x10000000`. File rva **`0x15bc9a0`**
  (Ghidra address `0x115bc9a0`; `.text` file offset = rva − 0xC00).
- Entry bytes (verified from the file): `55 8B EC 8B 45 08 83 EC 08 ...`
  (`push ebp; mov ebp,esp; mov eax,[ebp+8]; sub esp,8`). 3-byte prologue, so the
  patch fits without relocation — same shape as the §9k keyboard patch.
- Calling convention: the factory is invoked **indirectly** (`call edx`, `FF D2`)
  from `FUN_115bfc00` — a direct `E8` scan finds zero call sites (the trap from
  §9l's encoding lesson). Params are stack-passed (5 dwords visible in the
  `FF D2` context: `51 50 ... 51 51` pushes before the call), so the stub is
  **`C2 14 00` (`ret 0x14`)** over the 3-byte prologue — verify the exact arg
  count from the `FF D2` site's pushes before writing, exactly as §9k verified
  `ret 4` vs `ret`.
- Expected behavior: the AA renderer is never constructed, so no FXAA pass is
  ever set up or drawn. This is equivalent to the engine's own FXAA-off state:
  the factory is only reached when the `+0x1f` gate byte is set (§2d), and the
  engine demonstrably has an FXAA-off path (the wiki's XML trick), so all
  consumers already tolerate "AA renderer never constructed".
- Teardown: restore the saved 3 bytes on proxy unload, same as `gamepatch.rs`.

### 4b. Alternative — force the per-frame gate byte

The gate is `*(char*)(param_5 + 0x1f) != 0` in `FUN_115bfc00` (and re-read in
`FUN_115be8b0`). Patching the *consumer* side means finding the exact gate-check
instruction in `FUN_115bfc00` and forcing the branch not-taken. Less attractive:
the gate is read in two functions, and the fill site of `+0x1f` is not yet
pinned (§2e), so a stub of the factory (§4a) is the single-point fix.

### 4c. Verification plan for the hook (future goal)

1. Build clean, deploy both proxy copies, verify md5s (AGENTS.md rule).
2. Launch with the **baseline** GamerProfile.xml (no `<Post>` section) — the
   harshest test: the game *wants* FXAA per its quality preset, the proxy denies it.
3. Capture screenshots with and without the hook (env-gated, HUD toggle optional);
   compare edge smearing on high-contrast geometry.
4. Confirm no crash over a multi-minute session and that the AA renderer factory
   is skipped (optional: a one-line log at the patched entry in verbose mode).

### 4d. Risks

- If some other code path constructs the AA renderer directly (it does not — the
  ctor `FUN_118a5c20` has no other caller found), the stub would not cover it.
- `ret 0x14` vs `ret`: wrong stack cleanup crashes minutes later, not immediately
  (§9k's exact warning). Verify arg count at the `FF D2` site before deploying.
- The stub disables FXAA for *all* quality presets — intended.

## 5. CORRECTION + implementation record (2026-12-15, goal `fxaa-removal`)

The override is implemented in `taaproxy/src/gamepatch.rs` and verified in-game.
Several §4a claims were wrong; the corrected facts below come from disassembly of
the deployed `FC3_d3d11.dll` and A/B runtime runs.

### 5a. §4a corrections (verified)

- **Not indirect-only.** There is exactly ONE direct `E8` call site to the factory
  `FUN_115bc9a0`, at VA `0x115c14a5` (file offset `0x15c08a5`, inside `FUN_115bfc00`),
  with two stack pushes. The factory is thiscall (`ecx`) and its own epilogue is
  `ret 8` — not the `ret 0x14` §4a guessed. (§4d's "verify at the FF D2 site" advice
  was right in spirit; the FF D2 site is a second, indirect path.)
- **The stub crashes.** A `ret 8` stub over the factory prologue crashed the game
  twice (WER: `FC3_d3d11.dll` + `0x18a5bf0`, `0xC0000005`, ~frame 350, events
  2026-12-15 03:28:37 and 03:32:16). The identical run with the stub disarmed
  (`FC3_TAA_FXAA=0`) passed frame 16016. Skipping the ctor is NOT the engine's
  FXAA-off state: when the engine disables AA the factory still runs and its ctor
  `FUN_118a5c20` still executes — later release/draw paths depend on that
  initialization.
- **The crash cluster this doc's §3e-era notes blamed on pre-existing instability
  was an LAA issue**, fixed independently; it is not related to the FXAA paths.
  (User confirmation, 2026-12-15.)

### 5b. Lever history — three candidate sites, two of them dead

| # | site | what it does | verdict |
| --- | --- | --- | --- |
| 1 | factory prologue `0x115bc9ad` (`0F B6 52 20` → `31 D2 90 90`) | forces the ctor's enabled byte to 0 | **redundant**: the ctor's own branch re-derives the flag downstream, so the pixel result did not move (measured 2026-12-15: ON-vs-OFF mean abs diff 6.86/6.34, *below* the same-state repeat pairs 10.5/10.1) |
| 2 | draw-side gate `0x115be99f` (`80 79 1F 00 75 64`) | first read of the AA byte in `FUN_115be8b0` | **dead by construction**: `research/ghidra_fxaa13.java` (`logs/ghidra_fxaa13.txt`) shows the first gate only loads provisional locals that the *second* branch overwrites wholesale |
| 3 | **second read `0x115bea38`** (`80 7A 1F 00` → `31 D2 90 90`) | `cmp byte ptr [edx+0x1f],0` / `jz 0x115bea5f` | the shipped lever: forcing ZF=1 always takes the FXAA-off buffer set. EDX is reloaded at `0x115bea5f`, so the clobber is safe |

Constants in `taaproxy/src/gamepatch.rs`: `AA_GATE_RVA = 0x015B_EA38`,
`AA_GATE_EXPECT = [0x80,0x7A,0x1F,0x00]`, `AA_GATE_FORCE_OFF = [0x31,0xD2,0x90,0x90]`.
PE image base is `0x10000000`, so the `.text` file offset of RVA `0x15bea38` is
`0x15bde38` (file offset ≠ RVA — do not re-verify with raw file offsets). Save/restore
on teardown; applied at startup when the `B_FXAA_OFF` cfg flag is set.

### 5c. Runtime switch — mechanism works, pixel effect does not

- cfg flag `B_FXAA_OFF` (`1 << 12`) in the shared section `Local\FC3TAA_Cfg`,
  default ON. `gamepatch::sync_fxaa()` runs from the HUD key-poll loop (20 ms), so the
  HUD checkbox — or any external writer to the section — flips the lever.
- **Mechanism verified in-game** (2026-12-15, pid 26944, TAA resolve off, PostFX high,
  profile resolution 1280x720, captures 1920x1080): log shows
  `[patch] FXAA override active at 0x54b9ea38 … (was 80 7A 1F 00, now 31 D2 90 90)` on
  toggle-on and `FXAA override removed at 0x54b9ea38 … restored (80 7A 1F 00)` on
  toggle-off; the engine's AA flag was confirmed out-of-band (`0x1500` → `0x0500` →
  `0x1500`, `tools/input/cfg_set.py show`). No crash.
- **Pixel result: null.** Full-frame gradient energy on 4.032/4.024 vs off 4.033/4.021;
  the best 160 px tile shows |on−off| 0.038 against a same-state noise floor of 0.002
  and `|d|` mean 0.045 vs noise mean 0.075 — the ON/OFF difference is smaller than the
  repeat-capture noise. Visual check on a foliage crop (`cmp_onoff_zoom.png`) agrees.
  So the HUD switch flips the flag and the code patch verifiably, but FXAA-on vs
  FXAA-off is **below the measurement floor** in this configuration; the four-way
  composite `evidence/fxaa_notaa/composite_fourway.png` shows no visible difference.
  Metrics and the geometry caveat (run1/run2 are 1286x749, run3 is 1920x1080) are in
  `evidence/fxaa_notaa/RESULTS.md`.

### 5d. Override lifetime

HUD teardown restored the game's AA branch even with the override enabled. The
20 ms key poller reapplied it on its next tick, so closing or rebuilding the HUD
could briefly restore the game's branch. HUD input now updates only the shared
flag. Present synchronizes the patch after HUD rendering, including when the HUD
is hidden. This keeps the selected override active across HUD close and rebuild.
The draw-side patch site is the same as in the pixel-null test above.

The clean i686 build logged an override removal and reapply when the shared flag
changed. Closing the HUD left the override applied. With TAA and jitter off at
Ultra High, the full-frame mean absolute difference was 2.656 across the FXAA
toggle and 4.716 between repeats of the forced-off state. See the
[same-scene captures](../../evidence/fxaa_present_toggle/).

### 5e. Shader branch experiments

At RVA `0x0156A814`, the composite tests the mode byte before binding the FXAA
target and adding the `COPY_TO_FXAA` shader flags. At RVA `0x018A60E6`, the AA
renderer tests the mode before enabling its own FXAA shader flags. Reversible
short jumps to the existing off branches were tested at the composite alone and
at both sites together.

| Experiment | Native request | Toggle mean absolute difference | Native-repeat mean absolute difference |
| --- | --- | ---: | ---: |
| Composite only | Ultra High with `FXAALevel=2` | 2.176 | 4.029 |
| Composite and AA renderer | High with `FXAALevel=2` | 2.934 | 2.960 |

Each comparison uses the middle screenshot in each burst. TAA and jitter were
off and the saved scene was fully visible. The two native captures bookend the
forced-off capture. Neither experiment separated the toggle from ordinary
variation in the scene. Both experimental patch sites were removed. The
temporary game-profile edits were restored byte for byte (MD5
`DF9B6AE0C7058813EA269F36AB95C7B7`). An earlier explicit-Ultra attempt captured
the loading screen and was excluded.

[Composite captures](../../evidence/fxaa_composite/) and
[combined shader captures](../../evidence/fxaa_renderer/).

### 5f. Verified override at the level check

A live debugger sample on the Ultra High preset read `FXAALevel=2` at
`FC3_d3d11.dll+0x015C1987` (`cmp dword ptr [edi+0x390],0`). The post state
received `+0x1f=1`, `+0x20=0`. The composite sample also had its
`COPY_TO_FXAA` flag clear, which explains why skipping that branch did not
change the sample.

In a stable indoor view with TAA and jitter off, temporarily changing the live
level to zero increased edge energy. Restoring level 2 returned it to baseline.
A second test changed `seta al` to `setb al` at RVA `0x015C198E`. An unsigned
level cannot be below zero, so the comparison always generates the level-zero
post flags when the condition is patched. The game keeps its selected level.

| Experiment | Game FXAA before | Forced off | Game FXAA restored |
| --- | ---: | ---: | ---: |
| Temporary live setting 2 → 0 → 2 | 4.5272 | 4.7972 | 4.5317 |
| Condition byte 97 → 92 → 97 | 4.4772 | 4.8382 | 4.5119 |

Values are the median whole-frame RGB gradient energy over three captures per
state. The runtime override now verifies the compare and condition bytes,
changes only the condition opcode at RVA `0x015C198F`, and applies or restores
it at the existing Present boundary. It supersedes the draw-side patch in §5b.

[Live level captures](../../evidence/fxaa_live_setting/) and
[condition-byte captures](../../evidence/fxaa_producer/).

The clean deployed build (`84D2117033156C3DD1E0CEE88435A0C6`) opened the
main menu and loaded the existing save. Clicking the HUD checkbox restored the
game's FXAA, and clicking it again forced FXAA off. The screenshots were taken
with the HUD closed and TAA and jitter disabled. The median full-frame gradient
was 5.0822 with the override, 4.5098 with native FXAA, and 4.8500 after
re-enabling the override. The mesh and sign edges show the change in the
[side-by-side capture](../../evidence/fxaa_switch_verified/comparison.png).
