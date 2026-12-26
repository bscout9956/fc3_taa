"""Runtime driver for hidden-launch-parameter verification (docs/LAUNCH_COMMANDS.md).

One parameter per run: launch via tools/build/launch_game.ps1 -GameArgs, poll for the
game pid (two consecutive identical observations, AGENTS.md), drive to in-game with
fc3_ctl.py, capture a screenshot to evidence/launch_commands/, then kill the game.

Usage:
  ./harness/.venv/Scripts/python.exe research/run_launch_param.py \
      --args "-perfhud" --tag perfhud [--settle S] [--no-enter] [--wait S]

Exit codes mirror fc3_ctl conventions where applicable: 0 ok, 2 state unconfirmable,
4 game exited early.
"""
import argparse
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PY = str(Path(ROOT) / "harness" / ".venv" / "Scripts" / "python.exe")
CTL = str(ROOT / "tools" / "ctl" / "fc3_ctl.py")
CAP = str(ROOT / "tools" / "input" / "cap_rect.py")
LAUNCH = str(ROOT / "tools" / "build" / "launch_game.ps1")
EVID = ROOT / "evidence" / "launch_commands"


def sh(cmd, timeout=180):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)


def get_game_pid():
    r = sh(["tasklist", "/FI", "IMAGENAME eq farcry3_d3d11.exe", "/FO", "CSV", "/NH"])
    line = r.stdout.strip()
    if not line or "No tasks" in line:
        return None
    # CSV: "image","pid","console","mem" -> pid is field 2
    return line.split('","')[1].strip('"')


def wait_pid(deadline_s):
    """Two consecutive identical pids before acting (transient bootstrap pid rule)."""
    prev = None
    end = time.time() + deadline_s
    while time.time() < end:
        cur = get_game_pid()
        if cur and cur == prev:
            return cur
        prev = cur
        time.sleep(2)
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--args", required=True, help="verbatim game command line args")
    ap.add_argument("--tag", required=True, help="evidence tag (filename stem)")
    ap.add_argument("--settle", type=float, default=15.0, help="seconds to let LOADING finish after in-game")
    ap.add_argument("--no-enter", action="store_true", help="do not send enter presses")
    ap.add_argument("--wait", type=float, default=120.0, help="state wait ceiling (s)")
    args = ap.parse_args()

    EVID.mkdir(parents=True, exist_ok=True)
    log_path = EVID / "run_log.md"
    notes = [f"\n## run `{args.tag}`  args=`{args.args}`  ({time.strftime('%Y-%m-%d %H:%M:%S')})"]

    # refuse to stack runs
    if get_game_pid():
        print("FAIL: a game process is already running; kill it first")
        return 4

    # launch. Use -Command with a single-quoted PS literal: a value that starts with
    # "-" and contains quotes/backslashes breaks pwsh's raw-command-line parameter
    # binding when passed as a bare argv element (observed: -logFile "C:\..." run).
    ps_literal = args.args.replace("'", "''")
    r = sh(["pwsh", "-NoProfile", "-Command", f"& '{LAUNCH}' -GameArgs '{ps_literal}'"], timeout=60)
    print(r.stdout.strip())
    if r.returncode != 0:
        print("FAIL: launcher exited", r.returncode, r.stderr.strip())
        return 4

    pid = wait_pid(60)
    if not pid:
        notes.append("- result: game process never stabilized (exit 4)")
        log_path.write_text(log_path.read_text(encoding="utf-8") if log_path.exists() else "")
        with open(log_path, "a", encoding="utf-8") as f:
            f.write("\n".join(notes) + "\n")
        print("FAIL: no stable game pid within 60 s")
        return 4
    notes.append(f"- game pid {pid}")
    print(f"game pid {pid}")

    # state readable?
    rc = None
    end = time.time() + args.wait
    state = None
    while time.time() < end:
        r = sh([PY, CTL, "status", pid])
        if r.returncode == 0:
            out = r.stdout
            for tok in ("in-game", "main-menu", "unknown"):
                if tok in out:
                    state = tok
                    break
            break
        if r.returncode == 4:
            notes.append("- result: game exited before state readable (exit 4)")
            print("FAIL: game exited")
            return 4
        time.sleep(3)
    notes.append(f"- initial state: {state or 'unreadable'}")
    print(f"state: {state or 'unreadable'}")

    # drive to in-game
    if not args.no_enter:
        r = sh([PY, CTL, "enter", pid, "--wait", str(int(args.wait))], timeout=args.wait + 30)
        print(r.stdout.strip()[-800:])
        notes.append(f"- enter rc={r.returncode}: {r.stdout.strip().splitlines()[-1] if r.stdout.strip() else ''}")
        if r.returncode == 4:
            notes.append("- result: game exited during enter (exit 4)")
            return 4

    r = sh([PY, CTL, "wait-state", pid, "in-game", "--wait", str(int(args.wait))], timeout=args.wait + 30)
    print(r.stdout.strip()[-400:])
    notes.append(f"- wait-state in-game rc={r.returncode}")
    if r.returncode != 0:
        print("WARN: state never confirmed in-game; capturing anyway")

    # settle + capture
    time.sleep(args.settle)
    shot = EVID / f"{args.tag}.png"
    r = sh([PY, CAP, str(shot)], timeout=60)
    print(r.stdout.strip())
    notes.append(f"- capture: {shot.name} ({r.stdout.strip()})")

    # kill
    k = sh(["taskkill", "/IM", "farcry3_d3d11.exe", "/F"], timeout=30)
    print(k.stdout.strip() or k.stderr.strip())
    notes.append(f"- killed: {k.stdout.strip() or k.stderr.strip()}")

    with open(log_path, "a", encoding="utf-8") as f:
        f.write("\n".join(notes) + "\n")
    print(f"done -> {shot}")
    return 0


if __name__ == "__main__":
    sys.exit(main())