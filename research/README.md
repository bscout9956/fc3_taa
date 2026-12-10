# research/ — archived RE artifacts, superseded tools, and superseded docs

Everything here was moved out of the active tree by the refactor (REFACTOR.md steps 7–8,
2026-12-10). Nothing in the active tree imports or depends on these for current state;
they are kept as the record. Findings they produced live in `INPUT_INVENTORY.md` and
`GHIDRA_FINDINGS.md` (both still living, at the repo root).

## Archived docs (`docs/`) — superseded by `CURRENT-ISSUES.md`

`CURRENT-ISSUES.md` is the single living doc. The narrative/findings docs below are
superseded by it (their live content is already captured there or in the living
references):

- `docs/TAA_MOD_NOTES.md` — session log (Sessions 8–48); the historical progression of the
  mod. Superseded by CURRENT-ISSUES, which carries the current verified state and the
  session-51/52 test-suite records. Not referenced by CURRENT-ISSUES.
- `docs/TAA_AUDIT.md` — end-to-end TAA audit. CURRENT-ISSUES summarizes the live §10
  conclusions (shadow-map criteria, rotation parallax) and carries the §11 test-suite
  record; CURRENT-ISSUES' three `TAA_AUDIT.md` references were repathed here.
- `docs/FXAA_FINDINGS.md` — the completed FXAA-enable investigation (2026-12-09): where
  `FC3_d3d11.dll` decides to run FXAA and the hooking-stub analysis. A deferred task's
  record, not current state.
- `docs/REVERSE-TIPS.md` — RE methodology guide for fresh sessions. Its durable warnings
  (the `FC3_TAA_SHOWDEPTH` gate, injected-keypress limits) live on in INPUT_INVENTORY /
  CURRENT-ISSUES.

Living RE ground-truth references (cited by CURRENT-ISSUES / AGENTS.md), kept at the root:
`GHIDRA_FINDINGS.md` (binary RE) and `INPUT_INVENTORY.md` (input automation).

## Superseded input scripts (8)

Reimplemented by `tools/fc3_ctl.py` (the verified `SCANS` table + focus confirmation).
Listed as superseded in `AGENTS.md` / `INPUT_INVENTORY.md`:

`input.ps1`, `hold_key.ps1`, `click_at.ps1`, `ui_click.py`, `get_in_game.py`,
`menu_probe.py`, `menu_sweep.py`, `taa_toggle.py`

## State-reading RE probes (3)

`tools/fc3_state.py` is the canonical, production game-state reader (imported by
`fc3_ctl.py`). These three redundant probes each redid `OpenProcess`/`ReadProcessMemory`;
their hypotheses are resolved and baked into `fc3_state.py`, so folding the dead
hypothesis-scanners into the production module would add churn, not value:

- `stateprobe.py` — dumped the RE state-candidate hypotheses (H1–H3); the signal that
  flipped with state is what `fc3_state.py` reads (the five name objects).
- `vtscan.py` — generic vtable-instance heap scanner; the state detector uses the
  named-object approach, not vtable scanning.
- `memscan.py` — camera-matrix scanner (camera RE, not state); the proxy reads the camera
  through its own hooks/cbread path.

## Ghidra one-offs (28)

23 `.java` scripts + 5 `ghidra_*.py` helpers. RE artifacts, not production code.

## fc3harness_src/

The vestigial `harness/src/fc3harness` uv package (hello-world `__init__.py`, broken
`fc3harness:main` script entry). Removed from the active tree when `harness/` was settled
as an environment home (`pyproject.toml` + `.venv`, a uv *virtual* project with no
installable package) with the real harness code in `tools/`.