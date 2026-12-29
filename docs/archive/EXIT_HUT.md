# EXIT_HUT — living reference: getting Far Cry 3 outdoors

> **Status note (2026-12-29):** runtime teleport is in development and may supersede this
> procedure once a verified command exists; until then this remains the working method
> (see `docs/OPS.md` §4.1).

Why this matters: sky / TAA / depth / rendering captures need an **outdoor** scene. A loaded
save drops the player **inside a hut**. The exit is a **red door** — there is no waypoint, no
state readout, and the minimap does not mark it. The only reliable route is visual: look around
until the red door is in frame, walk to it, and **hold E**.

Live-verified 2026-12-26 (evidence in `evidence/exitloop/`, frames `v0`–`v9`). The step-by-step
loop also lives in the `fc3-exit-loop` skill; this document is the verified reference with
measurements and pitfalls. Harness commands live in `tools/ctl/fc3_ctl.py` (contract:
`docs/CONTROL_HARNESS.md`). `python` is always `./harness/.venv/Scripts/python.exe`.

## The loop

1. **Get into the world.** `enter <pid>` (readiness gate → backed-off press loop → in-game).
   Then wait for the load to finish — `in-game` does **not** mean loaded; the screen can show
   LOADING for tens of seconds. Capture until the hut interior is visible.
2. **Capture** the current view: `pwsh -NoProfile -File tools/scripts/capture.ps1 -ProcId <pid> -OutFile <png>`.
3. **Is the red door visible?** If not, **sweep left** in coarse steps (`look <pid> -2000 0`),
   capture, repeat. From the spawn facing the door is usually 1–3 coarse steps to the left
   (this run: 2). The spawn facing can vary between runs.
4. **Centre the door** — see "Centring", the hard part.
5. **Walk to it:** `key <pid> 0x57 --hold 1000` (W). From the centred spawn facing, ~1 s of
   walking reaches the door.
6. **Hold E** when the prompt **"Hold [E] to interact"** appears: `key <pid> 0x45 --hold 800`.
   A tap is not enough — the prompt says *hold*.
7. **Confirm outdoors** with a fresh capture (the state readout has no interior/exterior field).
   Walk forward once more to confirm you are mobile and outside.

## The door

- A **rust-red wooden door with a small mesh/grille window**, set in the hut wall.
- A **teal antelope/deer icon in a circle** is the marker *on* the door — but it is only visible
  when you are near and facing the door, so it **confirms** you are at the door; it does not help
  you *find* it.
- The white `<` arrow and the teal icon near spawn are **not** exit waypoints. There is no
  waypoint for the door (the skill's premise holds).
- The locker with red **"GUNS FOR SALE / SELF SERVICE"** graffiti is **not** the exit — a common
  false positive, because its red graffiti is brighter and more saturated than the shadowed door.

## Centring (the hard part)

`look <pid> <dx> <dy>` is a relative mouse move in **pixels**. Two properties make centring tricky:

- **The turn ratio is high and non-linear:** measured ~2.4–4 screen-px of object motion per
  mouse-px, varying with step size and run. Large steps overshoot the centre.
- **Camera inertia:** the camera keeps moving briefly after the input. Capturing ~600 ms after a
  turn can catch it mid-motion; **settle 1.5–2 s** before capturing.

Method that worked:

1. Coarse sweep to bring the door into frame (left, `-2000`).
2. Small corrective steps (±60–250), each followed by a 1.5–2 s settle + capture.
3. To measure the door's offset reliably, **crop a region symmetric about screen centre
   (x = 960)** and read the door's position within the crop. Do **not** trust colour detection
   alone (see pitfalls).
4. Iterate until the door is within ~±100 px of centre, then walk.

Pixel-perfect centre is **not** required: the interact prompt appears when you are in range and
roughly facing the door. Being ~200 px off still worked (v7 → v8).

## Verified measurements (2026-12-26)

| Quantity | Value |
| --- | --- |
| `enter` → in-game (warm menu) | 5.3 s, 2 presses |
| World load after `enter` | ~14 s (interior visible after) |
| Coarse sweep step | `-2000` px; door found after 2 steps (left) |
| Turn ratio | ~2.4–4 screen-px per mouse-px (non-linear) |
| Settle after a turn | 1.5–2 s (600 ms can catch inertia) |
| Walk to door (from centred spawn facing) | `0x57 --hold 1000` |
| Door interaction | `0x45 --hold 800` ("Hold E") |
| Outdoors confirmed | v8 (doorway view), v9 (walked out, rifle visible) |

## Pitfalls (learned by testing)

- **`in-game` ≠ loaded.** Capture before judging; wait for the interior.
- **Hold E, don't tap.** The prompt is "Hold [E] to interact".
- **The door is shadowed and desaturated** — colour-based detection fails. In v6 the 99.9th
  percentile of (R−G) across the frame is only ~14, and the radio's amber dials (RGB ≈ 245,196,121)
  are "redder" than the door. Use crop-and-eyeball or reddest-pixel clustering, and distrust
  sparse detections (a 2–8 px centroid is noise).
- **The red-graffiti locker is a false positive** for the door.
- **Big `look` steps overshoot.** Use small steps + settle; calibrate from the observed motion.
- **The teal icon confirms, it does not find.** It sits on the door and is only visible up close.
- **Never start NEW GAME**; treat saves and `data_win32/` as read-only.
- **Close the game when done** (`taskkill /IM farcry3_d3d11.exe /F`); it shares the GPU with the agent.

## Evidence index (`evidence/exitloop/`, 2026-12-26)

| file | proves |
| --- | --- |
| `enter.txt` | `enter` → in-game in 5.3 s / 2 presses |
| `v0.png` | spawn inside the hut (locker, table, `<` marker) |
| `v1.png`, `v2.png` | coarse left sweep; red door enters frame at the left (v2) |
| `v3.png`–`v6.png` | centring iterations (overshoot then correction); door centred by v6 |
| `v7.png` | at the door — "Hold [E] to interact" prompt |
| `v8.png` | outdoors through the doorway |
| `v9_outdoors.png` | fully outside, walked forward, rifle visible |

## Related

- `fc3-exit-loop` skill — the how-to loop (kept in sync with this doc).
- `docs/CONTROL_HARNESS.md` — harness contract (commands, exit codes, state/timing model, focus).
- World-map fast travel is now verified (`docs/MINIMAP_TRAVEL.md`). It teleports you to an
  unlocked destination, but the arrival is still **indoors** — the visual loop above remains
  how you get back outdoors.