"""Sequential sweep runner for the launch-command verification (docs/LAUNCH_COMMANDS.md).

Runs each definition via run_launch_param.py, guarantees a taskkill after every run
(the driver's early-exit paths don't kill), and diffs the profile + game-bin trees for
files newer than the run start (catches screenshot probes, benchmark artifacts, dumps).

Usage:
  ./harness/.venv/Scripts/python.exe research/run_sweep.py [--only TAG[,TAG...]]

Appends to evidence/launch_commands/sweep_log.md incrementally.
"""
import argparse
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PY = str(ROOT / "harness" / ".venv" / "Scripts" / "python.exe")
DRIVER = str(ROOT / "research" / "run_launch_param.py")
EVID = ROOT / "evidence" / "launch_commands"
SWEEP_LOG = EVID / "sweep_log.md"

PROFILE = Path(r"X:\Documents\My Games\Far Cry 3")
GAME_BIN = Path(r"Y:\SteamLibrary\steamapps\common\Far Cry 3\bin")

# (tag, args, settle, wait) -- order: safe argv first, console probes, benchmark last,
# record truly last (it writes input artifacts).
RUNS = [
    # ---- Phase 1: argv sweep ----
    ("input_flags", "-nomouse -noexmouse -noabsmousecoords -nopad -nobfnotsupportedanymore", 15, 120),
    ("nocompile", "-nocompile", 20, 120),
    ("skipintro", "-skipintro", 15, 120),
    ("quickstartup", "-quickstartup", 20, 120),
    ("demostage", "-demoType StageDemo", 20, 120),
    ("demodemo", "-demoType Demo", 20, 120),
    ("demogamescom", "-demoType Gamescom", 20, 120),
    ("debugframeratecams", "-debugFramerateCameras", 15, 120),
    ("load_fake", "-load C:\\vibedev\\fc3_taa\\evidence\\launch_commands\\nonexistent_save.xml", 10, 90),
    ("wait_bfname", "-wait -bfname TESTBuddy", 10, 120),
    ("tracking_group", "-tracking -trackingextension -forcevip -closedbeta", 10, 120),
    # ---- Phase 2: console commands via -execline (queue drains pre-world) ----
    ("draw_method", '-execline "draw_method 1"', 20, 120),
    ("debug_fov", '-execline "set_debug_fov 120"', 20, 120),
    ("fp_camera_offset", '-execline "SetFPCameraOffsetZ 1.5"', 20, 120),
    ("screenshot_with_hud", '-execline "screenshot_with_hud"', 15, 120),
    ("stats3", '-execline "stats 3"', 20, 120),
    ("aidebugtool", '-execline "aidebugtool 1"', 20, 120),
    ("runtests", '-execline "runtests"', 15, 120),
    ("sickness", '-execline "debug_set_player_sickness 2"', 20, 120),
    # ---- Phase 3: benchmark ----
    ("bench_sectors", "-benchmark sectors -world fc3_main -map fc3_main", 25, 150),
    ("bench_spawnpoints", "-benchmark spawnpoints -world fc3_main -map fc3_main", 25, 150),
    ("bench_path", "-benchmark path -world fc3_main -map fc3_main", 25, 150),
    ("bench_modifiers", "-benchmark sectors -world fc3_main -map fc3_main -benchmarkloop 1 -benchmarkframeperpos 2 -benchmarkdisableai -benchmarksnapshotpath C:\\vibedev\\fc3_taa\\evidence\\launch_commands\\bench_snapshots", 25, 150),
    ("bench_playback_missing", "-benchmark playback -benchmarkinputname nonexistent_input", 15, 90),
    ("bench_record", "-benchmark record -world fc3_main -map fc3_main -benchmarkoutputname sweep_record", 25, 180),
]


def kill_game():
    subprocess.run(["taskkill", "/IM", "farcry3_d3d11.exe", "/F"],
                   capture_output=True, text=True)


def game_running():
    r = subprocess.run(["tasklist", "/FI", "IMAGENAME eq farcry3_d3d11.exe", "/FO", "CSV", "/NH"],
                       capture_output=True, text=True)
    return bool(r.stdout.strip()) and "No tasks" not in r.stdout


def new_files(root, since):
    out = []
    if not root.exists():
        return out
    for p in root.rglob("*"):
        try:
            if p.is_file() and datetime.fromtimestamp(p.stat().st_mtime) > since:
                out.append(f"{p} ({p.stat().st_size} B)")
        except OSError:
            pass
    return out


def screenshots_count():
    d = PROFILE / "Screenshots"
    if not d.exists():
        return 0
    return sum(1 for p in d.iterdir() if p.suffix.lower() in (".png", ".jpg"))


def run_one(tag, args, settle, wait, f):
    t0 = datetime.now()
    shot_before = screenshots_count()
    print(f"\n=== {tag}  args=`{args}`  ({t0:%H:%M:%S}) ===", flush=True)
    f.write(f"\n## run `{tag}`  args=`{args}`  (start {t0:%Y-%m-%d %H:%M:%S})\n")
    f.flush()

    try:
        r = subprocess.run([PY, DRIVER, f"--args={args}", "--tag", tag,
                            "--settle", str(settle), "--wait", str(wait)],
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           text=True, timeout=wait + 300)
        rc = r.returncode
        tail = "\n".join(r.stdout.strip().splitlines()[-6:])
        err = "\n".join(r.stdout.strip().splitlines()[-12:])
    except subprocess.TimeoutExpired as e:
        rc = 124
        tail = "(driver exceeded orchestrator timeout)"
        err = str(e).strip()
    print(f"rc={rc}\n{tail}", flush=True)
    if rc != 0:
        print(f"--- {tag} output tail ---\n{err}", flush=True)
    f.write(f"- driver rc={rc}\n- tail: {tail.replace(chr(10), ' | ')}\n")
    if rc != 0:
        f.write(f"- output: {err.replace(chr(10), ' | ')}\n")

    kill_game()  # guaranteed, even on driver early-exit
    time.sleep(2)

    prof = new_files(PROFILE, t0)
    bins = new_files(GAME_BIN, t0)
    shot_after = screenshots_count()
    f.write(f"- new files profile: {prof if prof else 'none'}\n")
    f.write(f"- new files game bin: {bins if bins else 'none'}\n")
    f.write(f"- screenshots count: {shot_before} -> {shot_after}\n")
    f.flush()
    print(f"profile new: {len(prof)}, bin new: {len(bins)}, screenshots {shot_before}->{shot_after}", flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", help="comma-separated tags to run (default: all)")
    args = ap.parse_args()
    runs = RUNS
    if args.only:
        want = set(args.only.split(","))
        runs = [r for r in RUNS if r[0] in want]
        if not runs:
            print("no matching tags")
            return 1

    EVID.mkdir(parents=True, exist_ok=True)
    # pre-flight: snapshot path dir must not pre-exist with content
    snapdir = EVID / "bench_snapshots"
    if snapdir.exists() and any(snapdir.iterdir()):
        print(f"FAIL: {snapdir} already has files; clear it first")
        return 1
    snapdir.mkdir(exist_ok=True)

    if game_running():
        print("FAIL: a game process is already running; kill it first")
        return 4

    with open(SWEEP_LOG, "a", encoding="utf-8") as f:
        f.write(f"\n# sweep {time.strftime('%Y-%m-%d %H:%M')} -- "
                f"{len(runs)} runs, phase 1 argv / phase 2 console / phase 3 benchmark\n")
        f.flush()
        for tag, run_args, settle, wait in runs:
            run_one(tag, run_args, settle, wait, f)
    print("\nsweep complete ->", SWEEP_LOG)
    return 0


if __name__ == "__main__":
    sys.exit(main())