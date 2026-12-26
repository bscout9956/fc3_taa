# research/ — archived RE artifacts and superseded tools

Everything here was moved out of the active tree by the 2026-12-10 refactor and the
2026-12-25 tools cleanup. Nothing in the active tree imports or depends on these for current state;
they are kept as the record. Findings they produced live in `docs/INPUT_INVENTORY.md` and
`docs/GHIDRA_FINDINGS.md` (both still living).

The previous `research/docs/` archive (TAA_MOD_NOTES, TAA_AUDIT, FXAA_FINDINGS,
REVERSE-TIPS, CYCLIC_RING_AUDIT, GOAL_CYCLIC_RING_AUDIT, DECODE_MEASUREMENT) was
deleted 2026-12-26 in the tree restructure — superseded by `docs/CURRENT-ISSUES.md`
(the single living doc); the content remains in git history. Living RE ground-truth
references (cited by CURRENT-ISSUES / AGENTS.md) are in `docs/`:
`GHIDRA_FINDINGS.md` (binary RE) and `INPUT_INVENTORY.md` (input automation).

## Superseded input scripts (8)

Reimplemented by `tools/ctl/fc3_ctl.py` (the verified `SCANS` table + focus confirmation).
Listed as superseded in `AGENTS.md` / `INPUT_INVENTORY.md`:

`input.ps1`, `hold_key.ps1`, `click_at.ps1`, `ui_click.py`, `get_in_game.py`,
`menu_probe.py`, `menu_sweep.py`, `taa_toggle.py`

## State-reading RE probes (3)

`tools/ctl/fc3_state.py` is the canonical, production game-state reader (imported by
`fc3_ctl.py`). These three redundant probes each redid `OpenProcess`/`ReadProcessMemory`;
their hypotheses are resolved and baked into `fc3_state.py`, so folding the dead
hypothesis-scanners into the production module would add churn, not value:

- `stateprobe.py` — dumped the RE state-candidate hypotheses (H1–H3); the signal that
  flipped with state is what `fc3_state.py` reads (the five name objects).
- `vtscan.py` — generic vtable-instance heap scanner; the state detector uses the
  named-object approach, not vtable scanning.
- `memscan.py` — camera-matrix scanner (camera RE, not state); the proxy reads the camera
  through its own hooks/cbread path.

## Ghidra one-offs (35)

30 `.java` scripts + 5 `ghidra_*.py` helpers. RE artifacts, not production code.

## FXAA investigation one-offs (2026-12-25)

`fxaa_bytes.py`, `fxaa_post_xml.py`, `fxaa_pairs.ps1` plus `ghidra_fxaa8.java`–
`ghidra_fxaa13.java` (continuing the `fxaa`–`fxaa7` series already archived here).
The investigation is complete; its findings are archived in git history
(`research/docs/FXAA_FINDINGS.md`, deleted 2026-12-26).

## Broken RE probes (2026-12-25)

`ab_probe.py` and `hover_scan.py` imported `taa_toggle` / `ui_click`, which were
archived here in 2026-12-10 — they were broken in the active tree, so they are
archived alongside their dependency set rather than repathed.

## fc3harness_src/

The vestigial `harness/src/fc3harness` uv package (hello-world `__init__.py`, broken
`fc3harness:main` script entry). Removed from the active tree when `harness/` was settled
as an environment home (`pyproject.toml` + `.venv`, a uv *virtual* project with no
installable package) with the real harness code in `tools/`.