# MINIMAP_TRAVEL — living reference: world-map fast travel

> **Status note (2026-12-29):** runtime teleport is in development and may supersede this
> procedure once a verified command exists; until then this remains the working method
> (see `docs/OPS.md` §4.1).

Why this matters: the world map's fast travel teleports the player to any **unlocked**
destination — how you reach a specific area (e.g. Amanaki Town) without walking there. It
**complements** the visual exit loop (`docs/EXIT_HUT.md`): fast travel drops you **indoors**
at the destination, so you still need the exit loop to get back outdoors.

Live-verified 2026-12-26 (evidence in `evidence/minimap/`). Harness commands live in
`tools/ctl/fc3_ctl.py` (contract: `docs/CONTROL_HARNESS.md`). `python` is always
`./harness/.venv/Scripts/python.exe`. Coordinates are client pixels (1920×1080 @ 100 %
scale): capture pixels == click coords.

## The procedure (any unlocked destination)

1. **Open the map:** `key <pid> 0x4D` (M). It opens centred on the player.
   `key <pid> 0x1B` (Esc) closes it (BACK).
2. **Find the destination marker.** Fast-travel points are yellow **">>"** rounded-square
   markers. Hover a marker to read its name tooltip (step 4).
3. **Navigate** (see §"Map controls"): zoom to spread the markers, pan to bring the target
   into a safe (non-edge) part of the screen.
4. **Hover the marker** — `menu-hover <pid> <x> <y>`, then **settle ~2.5 s** and capture.
   A tooltip with the location name confirms the marker. The cursor must sit **exactly** on
   the marker; the hover hotspot can be offset from the marker's visual blob centre.
5. **Press Enter** — `key <pid> 0x0D --hold 120`. A **FAST TRAVEL** dialog appears:
   *"Fast travel to this location?"* with **OK / CANCEL**.
6. **Confirm** — wait ~1.2 s (dialog input warm-up), then `key <pid> 0x0D --hold 120`
   again. OK is the default selection; Enter confirms it.
7. **Wait for the load.** The screen shows LOADING; `in-game` does **not** mean loaded.
   Poll + capture until the destination scene is visible (loading is flat/dark; the world
   is bright/detailed).
8. **Get outdoors.** The arrival is usually **indoors** (a shop / safehouse / workshop).
   Use the visual exit loop (`docs/EXIT_HUT.md`, `fc3-exit-loop` skill): find the
   **rust-red mesh-window door**, centre it, walk to it, **hold E**.

## Map controls

| Action | Command | Notes |
| --- | --- | --- |
| Open / close map | `key <pid> 0x4D` / `key <pid> 0x1B` | M opens (centred on player); Esc = BACK |
| Zoom in / out | `menu-wheel <pid> <x> <y> <ticks>` | + ticks = in, − = out; zooms toward the cursor |
| Re-centre on player | `menu-wheel <pid> <x> <y> 0` | also recovers a drifted / darkened view |
| Pan | `menu-drag <pid> <x> <y> <dest_x> <dest_y>` | **drag right = pan west** (view-centre X drops) |
| Hover a marker | `menu-hover <pid> <x> <y>` | needs a ~2.5 s settle for the tooltip |

## Reading the map

- **Top-right readout = view-centre world coords** (X:…, Y:…). When the map is
  player-centred this is the player's position. Use it to detect drift (e.g. X:0.0 =
  drifted to the west edge) and to confirm a destination.
- The map **auto-centres on the player** when opened.

## Pitfalls (learned by testing)

- **Hover needs a ~2.5 s settle.** The map fade breaks rapid hovers (850 ms batches failed);
  park the cursor and wait before capturing the tooltip.
- **Avoid screen-edge hovers.** A hover near the left edge (x≈10) triggered the map's
  edge-scroll: the view drifted to X:0.0 and the map darkened. Pan the target away from the
  edge first; recover a drifted view with `menu-wheel <pid> <x> <y> 0`.
- **Drag right = pan west.** Verified: view-centre X fell 658 → 515 → 302 on right drags,
  and again 499.8 → 483.2 during the Amanaki town search.
- **Marker blob centre ≠ hover hotspot.** The cursor must be exactly on the marker. Detect
  the ">>" by colour, then confirm by hover + tooltip.
- **Yellow-mask detection is noisy.** `(R>190)&(G>160)&(B<110)&((R-B)>90)&((G-B)>60)` finds
  ">>" markers, but terrain/roads also fire — always confirm via crop + hover.
- **Not every ">>"/icon blob is a fast-travel point.** Some are activity / radio markers with
  no tooltip; the hotspot only responds when the cursor is exactly on the marker.
- **The destination must be unlocked/discovered.** Fast travel only works to markers the game
  has registered.
- **`in-game` ≠ loaded.** Poll + capture after confirming (§"The procedure" step 7).

## Verified example — Amanaki (2026-12-26)

Two distinct Amanaki fast-travel markers, **both dropping the player indoors**:

| Destination | Marker tooltip | Arrival (view-centre) | Arrival interior | Exit → outdoors |
| --- | --- | --- | --- | --- |
| **Amanaki Town** | "Amanaki Town" | X:426.2, Y:741.9 | shop / workshop / bedroom (bed, gun locker + keypad, tool wall) | rust-red mesh-window door, hold E → Town street (night) |
| **Amanaki Outpost** | "Amanaki Outpost" | X:501.7, Y:738.5 | fan room (GUNS FOR SALE, fridge, stove, tool wall) | rust-red mesh-window door, hold E → outpost (daylight) |

- **Town ≠ Outpost.** They are separate locations; the Town is **west** of the Outpost
  (lower X). The Town is the spawn / tower-climb spot; the Outpost is liberated with Dennis
  (operator clarification, 2026-12-26). Do not assume the first Amanaki ">>" you find is the
  Town.
- The Town arrival coords (X 426.2, Y 741.9) match `docs/MOTION_VECTOR.md` §11's
  "Amanaki Town ≈ map X 426, Y 742".
- Both arrivals are indoors; the **rust-red mesh-window door + hold E** exit (the same
  signature as the hut) is how you get outdoors from each.

## Evidence index (`evidence/minimap/`, 2026-12-26)

| file | proves |
| --- | --- |
| `town_hover_tip.png` | hover tooltip "…nanaki Town" on the ">>" marker |
| `town_enter.png` | Enter → FAST TRAVEL dialog ("Fast travel to this location?") |
| `town_confirm.png` | confirm → LOADING screen |
| `town_map_verify.png` | player at the AMANAKI TOWN label, X:426.2, Y:741.9 |
| `amanaki-town-arrival.png` | indoor Town arrival (shop/workshop/bedroom) |
| `town_walk_to_door.png` | at the rust-red mesh-window door, "Hold [E] to interact" |
| `town_door_E.png` | hold E → door opens → Town revealed |
| `amanaki-town-outside.png` | fully outdoors in the Town (night, string lights) |
| `ft_hover_tip.png`, `ft_after_enter.png`, `ft_confirm1.png` | Outpost fast-travel chain (tooltip → dialog → LOADING) |
| `amanaki-outpost-arrival.png`, `map_verify.png` | Outpost indoor arrival + position (X:501.7) |
| `amanaki-outdoor.png` | Outpost outdoors (daylight) |
| `zoom1.png`, `zoom2.png`, `pan_w1.png` | map navigation (zoom in, pan west) |

## Related

- `docs/EXIT_HUT.md` — the visual exit loop (fast travel still drops you indoors).
- `docs/CONTROL_HARNESS.md` — harness contract (commands, exit codes, pointer paths).
- `docs/MOTION_VECTOR.md` §11 — the earlier Amanaki Town map-route note.
- `fc3-exit-loop` skill — the exit loop (kept in sync with EXIT_HUT.md).