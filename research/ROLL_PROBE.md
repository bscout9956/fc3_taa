# Experimental camera roll probe

For visual research only, launch with:

```powershell
pwsh -NoProfile -File tools/build/launch_game.ps1 -RollProbe 30
```

The argument is an angle in degrees; omit it to leave camera uploads unchanged.
The probe rotates the decoded camera basis in writable viewport uploads. It
does not change the game's gameplay camera or culling frustum and is not a
teleport command. The 30-degree diagnostic visibly tilted the scene in a
campaign test; geometry at the edges suggests a culling mismatch. Evidence is
in `evidence/fc3_teleport/roll-upload-final.png` (local, not tracked).

The separate experimental `tp <x> <y> <z> <yaw> <pitch> <roll>` path uses the
native camera basis and runs on any campaign session whose build matches the
verified prologues; save isolation is optional (gate removed 2026-12-29). Its
live roll and culling evidence are tracked in `TELEPORT_FEASIBILITY.md`.
