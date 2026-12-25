#!/usr/bin/env python
"""Live-game depth/buffer regression tests for the FC3 TAA proxy.

Launches Far Cry 3 once through the proxy, walks it into the world, and pins the
depth-buffer surfaces the mod actually exposes right now. Every assertion is a
regression tripwire: if a refactor changes what these surfaces show, this exits
non-zero.

Areas (each independently selectable with --areas):

  state      the out-of-process memory read and the proxy's in-process publish agree
             on the game state, and the game reached in-game. Mirrors the Rust tests
             in taaproxy/tests/state_logic.rs against a real process.
  cfg        the shared settings section round-trips: SHOWDEPTH writes and reads back,
             FLAGS_A carries the resolve-enable bit. This is the ABI the Rust tests in
             taaproxy/tests/contracts.rs pin statically.
  resolve    with resolve armed, the proxy logs `resolve #N ... depth=true` — a usable
             depth buffer was found and the resolve is running against it.
  depthgate  the content gate is live: cleared attachments are rejected
             (`[dgate] skip capture ... good=Some(false)`) and a depth capture is
             established (`[capture] ... depth capture ready`). Pins the session-49 fix.
  showdepth  each SHOWDEPTH mode renders its characteristic, non-degenerate output on
             screen (captured from the game window and analysed structurally). Pins the
             current working modes and documents the known caveats (mode 3 bypasses TAA,
             mode 4 is dark at this view).

Ground truth for the showdepth assertions comes from tools/taa_resolve.hlsl:
  mode 0  off            -> the real scene (complex, many colours)
  mode 1  depth gray     -> achromatic grayscale (near dark, far white)
  mode 2  validity mask  -> green where depth holds geometry, magenta where it reads far
  mode 3  history pulse  -> scene-like between pulses; bypasses reprojection/TAA
  mode 4  linearised     -> achromatic grayscale; solid blue (0,0,255) only if no depth
  mode 5  reason map     -> per-rejection reason colours. The MIX varies run to run with
                            the previous camera (documented intermittent acquisition):
                            one run showed green R_ACCEPT 39%, another cyan R_PREVSKY
                            40% with green 0. So mode 5 is pinned structurally — a
                            multi-reason map, not flat or the solid-blue fallback — and
                            the exact histogram is recorded to baseline.json.

Exit code: 0 iff every selected area passes. Non-zero on any failure or on an
environment problem (game will not launch).

Usage:
  ./harness/.venv/Scripts/python.exe tests/live_depth.py                 # all areas
  ./harness/.venv/Scripts/python.exe tests/live_depth.py --areas showdepth
  ./harness/.venv/Scripts/python.exe tests/live_depth.py --areas state,cfg
"""
import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOOLS = ROOT / "tools"
PY = ROOT / "harness" / ".venv" / "Scripts" / "python.exe"
LOG = ROOT / "logs" / "proxy.log"
EVID = ROOT / "evidence" / "tests"

GAME_PROC = "farcry3_d3d11"
ALL_AREAS = ["state", "cfg", "resolve", "depthgate", "showdepth"]
# Areas that need the resolve armed and depth machinery running.
DEPTH_AREAS = {"resolve", "depthgate", "showdepth"}

# SHOWDEPTH structural expectations. Thresholds are deliberately loose so they hold
# across views (how much sky is on screen) and the window border; the point is to catch
# a mode collapsing to a flat colour or showing the wrong characteristic, not to match
# one capture exactly.
# The nine reprojection-reason colours from ReasonColor() in tools/taa_resolve.hlsl.
# Byte-exact primaries (R_SKYHIT is 0.4 green so 8-bit rounds to exactly 102).
REASON_COLORS = [
    (0, 255, 0),      # R_ACCEPT  green   = accepted geometry
    (0, 0, 0),        # R_SKY     black   = sky with nothing to reproject the direction with
    (255, 0, 255),    # R_RECON   magenta = degenerate reconstruction
    (255, 0, 0),      # R_PREVW   red     = behind the previous camera
    (0, 0, 255),      # R_OOB     blue    = reprojected uv off the previous frame
    (0, 255, 255),    # R_PREVSKY cyan    = history sample is sky (not a rejection)
    (255, 255, 0),    # R_DEPTH   yellow  = depth mismatch above the DT threshold
    (255, 255, 255),  # R_SKYDIR  white   = sky direction lands on sky (accepted)
    (255, 102, 0),    # R_SKYHIT  orange  = sky direction lands on geometry
]

MODE_SPECS = {
    0: {"kind": "scene",   "min_distinct": 500},
    1: {"kind": "achroma", "min_achromatic": 0.50, "min_distinct": 50},
    2: {"kind": "mask",    "colors": [(255, 0, 255), (0, 255, 0)], "min_each": 0.05, "min_sum": 0.60},
    3: {"kind": "scene",   "min_distinct": 500},
    4: {"kind": "noblue",  "min_distinct": 50, "max_blue": 0.50},
    # Mode 5: camera-dependent mix, pinned structurally (see REASON_COLORS above).
    5: {"kind": "reasonmap", "min_distinct": 100, "max_blue": 0.50,
        "min_reasons": 2, "min_each": 0.05},
}

results = {}   # area -> (ok: bool, detail: str)
mode_stats = {}  # mode -> statistics dict (recorded baseline)


def log(msg):
    print(msg, flush=True)


def run(cmd, timeout=120):
    """Run a command, return (exit_code, stdout+stderr)."""
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    return p.returncode, (p.stdout or "") + (p.stderr or "")


def powershell(script, timeout=120):
    return run(["powershell", "-NoProfile", "-Command", script], timeout=timeout)


# --------------------------------------------------------------------------- lifecycle

def game_pid():
    """PID of the running game, or None."""
    _, out = powershell(
        f"(Get-Process {GAME_PROC} -ErrorAction SilentlyContinue).Id")
    out = out.strip()
    if out:
        return int(out.splitlines()[0].strip())
    return None


def require_clean_slate():
    pid = game_pid()
    if pid is not None:
        log(f"FAIL: a {GAME_PROC} instance is already running (pid {pid}).")
        log("      Close it first — the test launches its own and two proxies would")
        log("      fight over the shared sections.")
        sys.exit(2)


def rotate_log():
    if LOG.exists():
        stamp = time.strftime("%H%M%S")
        dest = LOG.with_name(f"proxy_live_{stamp}.log")
        LOG.rename(dest)
        log(f"rotated previous log to {dest.name}")


def launch():
    """Launch the game and return its pid, or None on failure."""
    subprocess.run(
        ["pwsh", "-NoProfile", "-File", str(TOOLS / "launch_game.ps1")],
        capture_output=True, text=True, timeout=120)
    # The process spawns quickly; D3D11 init (and proxy.log) takes ~26 s.
    deadline = time.time() + 45
    while time.time() < deadline:
        pid = game_pid()
        if pid is not None:
            return pid
        time.sleep(2)
    return None


def wait_log(timeout=60):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if LOG.exists() and LOG.stat().st_size > 0:
            return True
        time.sleep(2)
    return False


def wait_menu_ready(pid, timeout=90):
    """Wait until the state readout leaves `unknown`.

    The engine registers the state name objects lazily, once the menu is live, so
    `state=unknown` means navigation cannot land yet — an injected Enter before this
    is a silent no-op (this is exactly why a cold launch that navigates immediately
    stays at the menu while a launch that waits ~35 s reaches the world). Polling the
    readout is the settle signal; a fixed sleep is not.
    """
    deadline = time.time() + timeout
    while time.time() < deadline:
        rc, out = run([str(PY), str(TOOLS / "fc3_ctl.py"), "status", str(pid)])
        if "state=main-menu" in out or "state=in-game" in out:
            return True
        time.sleep(3)
    return False


def enter_world(pid, attempts=2):
    """Navigate to in-game via the harness; True on success.

    Waits for the menu to be live first, then uses the harness `enter` (focus +
    Enter x2 + state poll). Retries once if the first attempt did not land, since the
    menu is documented as flaky. Enter activates the highlighted CONTINUE item (an
    existing save); it never starts NEW GAME.
    """
    if not wait_menu_ready(pid):
        log("menu never became ready (state stayed unknown) — not navigating")
        return False
    for i in range(attempts):
        rc, out = run([str(PY), str(TOOLS / "fc3_ctl.py"), "enter", str(pid)], timeout=180)
        log(out.strip())
        if rc == 0:
            return True
        log(f"nav attempt {i + 1} did not reach in-game; settling and retrying")
        time.sleep(5)
        if not wait_menu_ready(pid, timeout=30):
            break
    return False


def kill(pid):
    if pid is None:
        return
    powershell(f"Stop-Process -Id {pid} -Force -ErrorAction SilentlyContinue")
    time.sleep(2)


# --------------------------------------------------------------------------- cfg helpers

def cfg_show():
    """Parse `cfg_set.py show` -> (flags_a:int, showdepth:float) or (None, None)."""
    rc, out = run([str(PY), str(TOOLS / "input" / "cfg_set.py"), "show"])
    m = re.search(r"FLAGS_A=0x([0-9a-fA-F]+)\s+SHOWDEPTH=([0-9.eE+-]+)", out)
    if not m:
        return None, None
    return int(m.group(1), 16), float(m.group(2))


def cfg_setbits(bits):
    return run([str(PY), str(TOOLS / "input" / "cfg_set.py"), "setbits", str(bits)])


def cfg_showdepth(v):
    return run([str(PY), str(TOOLS / "input" / "cfg_set.py"), "showdepth", str(v)])


def tail_log(n=4000):
    if not LOG.exists():
        return ""
    with open(LOG, "r", encoding="utf-8", errors="replace") as f:
        return "".join(f.readlines()[-n:])


def wait_for_log(pattern, timeout=45, interval=3):
    """Poll the log tail until `pattern` (a regex) matches. Returns the matched text
    or None on timeout. The depth latch and the resolve/readback lines need a few
    seconds of rendering to appear, so these areas poll rather than grep once."""
    deadline = time.time() + timeout
    rx = re.compile(pattern)
    while time.time() < deadline:
        m = rx.search(tail_log())
        if m:
            return m.group(0)
        time.sleep(interval)
    return None


# --------------------------------------------------------------------------- pixel analysis

def analyze_capture(path):
    """Structural statistics of a window capture. Returns a dict."""
    from PIL import Image
    from collections import Counter
    im = Image.open(path).convert("RGB")
    data = im.tobytes()
    px = list(zip(data[0::3], data[1::3], data[2::3]))  # RGB triples; getdata is deprecated
    total = len(px)
    c = Counter(px)
    distinct = len(c)

    def frac_near(color, tol=12):
        r, g, b = color
        n = 0
        for (pr, pg, pb), cnt in c.items():
            if abs(pr - r) <= tol and abs(pg - g) <= tol and abs(pb - b) <= tol:
                n += cnt
        return n / total

    achromatic = 0
    for (pr, pg, pb), cnt in c.items():
        if max(pr, pg, pb) - min(pr, pg, pb) <= 12:
            achromatic += cnt
    achromatic /= total

    return {
        "size": im.size,
        "total": total,
        "distinct": distinct,
        "achromatic_frac": round(achromatic, 4),
        "top": [[list(col), cnt] for col, cnt in c.most_common(6)],
        "_frac_near": frac_near,  # not JSON-serialisable; used in-process only
    }


def check_mode(stats, spec):
    """Return (ok, detail) for one mode against its structural spec."""
    kind = spec["kind"]
    if kind == "scene":
        ok = stats["distinct"] >= spec["min_distinct"]
        return ok, f"distinct={stats['distinct']} (need >= {spec['min_distinct']})"
    if kind == "achroma":
        ok = (stats["achromatic_frac"] >= spec["min_achromatic"]
              and stats["distinct"] >= spec["min_distinct"])
        return ok, (f"achromatic={stats['achromatic_frac']:.2f} "
                    f"(need >= {spec['min_achromatic']}), distinct={stats['distinct']}")
    if kind == "mask":
        fr = stats["_frac_near"]
        fracs = [fr(c) for c in spec["colors"]]
        ok = all(f >= spec["min_each"] for f in fracs) and sum(fracs) >= spec["min_sum"]
        names = [f"({c[0]},{c[1]},{c[2]})={f:.2f}" for c, f in zip(spec["colors"], fracs)]
        return ok, " ".join(names) + f" sum={sum(fracs):.2f} (need sum >= {spec['min_sum']})"
    if kind == "noblue":
        blue = stats["_frac_near"]((0, 0, 255))
        ok = stats["distinct"] >= spec["min_distinct"] and blue <= spec["max_blue"]
        return ok, f"distinct={stats['distinct']}, blue={blue:.2f} (need <= {spec['max_blue']})"
    if kind == "reasonmap":
        fr = stats["_frac_near"]
        hits = [(c, fr(c)) for c in REASON_COLORS]
        n_reasons = sum(1 for _, f in hits if f >= spec["min_each"])
        blue = dict(hits).get((0, 0, 255), 0.0)
        ok = (stats["distinct"] >= spec["min_distinct"]
              and blue <= spec["max_blue"]
              and n_reasons >= spec["min_reasons"])
        top = sorted(hits, key=lambda t: -t[1])[:4]
        detail = (f"distinct={stats['distinct']}, blue={blue:.2f} (need <= {spec['max_blue']}), "
                  f"reasons>={spec['min_each']:.0%}: {n_reasons} (need >= {spec['min_reasons']}); "
                  + " ".join(f"({c[0]},{c[1]},{c[2]})={f:.2f}" for c, f in top))
        return ok, detail
    return False, "unknown spec kind"


# --------------------------------------------------------------------------- areas

def area_state(pid):
    rc, out = run([str(PY), str(TOOLS / "fc3_ctl.py"), "status", str(pid)])
    log(out.strip())
    if rc != 0:
        return False, f"fc3_ctl status exited {rc}"
    if "(agree)" not in out:
        return False, "memory-read and proxy-published state DISAGREE (or no publish)"
    if "state=in-game" not in out:
        return False, "game is not in-game"
    return True, "state agree + in-game"


def area_cfg():
    before_flags, before_sd = cfg_show()
    if before_flags is None:
        return False, "could not read shared settings section (is the proxy loaded?)"
    # Arm resolve (B_TAA = 1) so the depth machinery runs for the later areas.
    rc, out = cfg_setbits(1)
    time.sleep(1)
    flags, sd = cfg_show()
    if flags is None:
        return False, "section disappeared after write"
    # SHOWDEPTH round-trip: write 2, read it back, restore 0.
    cfg_showdepth(2)
    time.sleep(0.5)
    _, sd_after = cfg_show()
    cfg_showdepth(0)
    time.sleep(0.5)
    _, sd_restored = cfg_show()
    ok = (flags & 1) != 0 and abs(sd_after - 2.0) < 1e-6 and abs(sd_restored) < 1e-6
    detail = (f"FLAGS_A=0x{flags:x} (B_TAA set={bool(flags & 1)}), "
              f"showdepth round-trip 2->{sd_after}->restored {sd_restored}")
    return ok, detail


def area_resolve():
    # Poll for a resolve line that reports depth=true: the resolve must be running AND
    # a usable depth buffer must have been latched (DEPTH_MODE==2).
    hit = wait_for_log(r"taa: resolve #\d+ .*depth=true", timeout=45)
    txt = tail_log()
    m = re.findall(r"taa: resolve #(\d+) .*depth=(\w+)", txt)
    if not m:
        return False, "no `taa: resolve #N ... depth=` line in the log"
    last_n, last_depth = m[-1]
    n_true = sum(1 for _, d in m if d == "true")
    ok = hit is not None and int(last_n) > 0
    return ok, (f"depth=true resolve seen={hit is not None}; last resolve #{last_n} "
                f"depth={last_depth}; {len(m)} resolve lines, depth=true count={n_true}")


def area_depthgate():
    # Poll for both halves of the session-49 content gate: a capture established, and
    # cleared attachments actively rejected.
    ready = wait_for_log(r"depth capture ready", timeout=20) is not None
    skipped = wait_for_log(r"skip capture .*good=Some\(false\)", timeout=20) is not None
    txt = tail_log()
    writes = "WRITES DEPTH" in txt
    ok = ready and skipped
    detail = (f"capture_ready={ready}, cleared_rejected={skipped}, "
              f"writes_depth_seen={writes}")
    return ok, detail


def area_showdepth(pid):
    EVID.mkdir(parents=True, exist_ok=True)
    all_ok = True
    details = []
    for mode, spec in MODE_SPECS.items():
        cfg_showdepth(mode)
        time.sleep(3)
        cap = EVID / f"mode{mode}.png"
        rc, out = run(["powershell", "-NoProfile", "-File", str(TOOLS / "capture.ps1"),
                       "-OutFile", str(cap), "-ProcId", str(pid)], timeout=60)
        if rc != 0 or not cap.exists():
            all_ok = False
            details.append(f"mode {mode}: capture failed ({out.strip()[:80]})")
            continue
        stats = analyze_capture(cap)
        ok, detail = check_mode(stats, spec)
        all_ok = all_ok and ok
        # Record a JSON-safe baseline (drop the in-process callable).
        base = {k: v for k, v in stats.items() if not k.startswith("_")}
        mode_stats[mode] = base
        details.append(f"mode {mode}: {'PASS' if ok else 'FAIL'} {detail}")
        log(f"  showdepth mode {mode}: {'PASS' if ok else 'FAIL'} — {detail}")
    return all_ok, "; ".join(details)


AREA_FUNCS = {
    "state": area_state,
    "cfg": area_cfg,
    "resolve": area_resolve,
    "depthgate": area_depthgate,
    "showdepth": area_showdepth,
}


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--areas", default=",".join(ALL_AREAS),
                    help="comma-separated subset of: " + ",".join(ALL_AREAS))
    args = ap.parse_args()
    areas = [a.strip() for a in args.areas.split(",") if a.strip()]
    bad = [a for a in areas if a not in AREA_FUNCS]
    if bad:
        log(f"unknown area(s): {bad}; known: {ALL_AREAS}")
        return 2

    require_clean_slate()
    rotate_log()
    log("launching game ...")
    pid = launch()
    if pid is None:
        log("FAIL: game process did not appear within 45 s. "
            "Is Steam + Ubisoft Connect running and logged in?")
        return 2
    log(f"game pid {pid}; waiting for proxy.log ...")
    if not wait_log():
        log("FAIL: proxy.log did not appear within 60 s (D3D11 init).")
        kill(pid)
        return 2
    log("navigating into the world ...")
    if not enter_world(pid):
        log("FAIL: could not reach in-game.")
        kill(pid)
        return 2

    try:
        for area in areas:
            log(f"=== area: {area} ===")
            if area in DEPTH_AREAS:
                # Ensure resolve is armed before depth areas (cfg area arms it too).
                if "cfg" not in areas:
                    cfg_setbits(1)
                    time.sleep(2)
            fn = AREA_FUNCS[area]
            ok, detail = fn(pid) if area == "state" or area == "showdepth" else fn()
            results[area] = (ok, detail)
            log(f"--- {area}: {'PASS' if ok else 'FAIL'} — {detail}")
    finally:
        log("closing game ...")
        kill(pid)

    # Persist a baseline for future comparison.
    EVID.mkdir(parents=True, exist_ok=True)
    baseline = {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "results": {a: {"ok": ok, "detail": d} for a, (ok, d) in results.items()},
        "showdepth_mode_stats": mode_stats,
    }
    (EVID / "baseline.json").write_text(json.dumps(baseline, indent=2))

    failed = [a for a, (ok, _) in results.items() if not ok]
    log("")
    log(f"summary: {len(results) - len(failed)}/{len(results)} areas passed"
        + (f"; FAILED: {failed}" if failed else ""))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())