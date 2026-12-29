"""tpbisect.py — binary search for the authoritative player-position writer.

Takes a candidate set (memscan.py track output), halves it, pokes the written
half with a plausible test offset (default +25 m up), and watches cam_pos in
the shared section: if the player moved, the authoritative writer is in the
written half; otherwise in the complement. Recurse until one address remains.

Every step checkpoints to JSON (step, written range, moved flag, surviving
count) so a crash can be post-mortemed. NOTE: heap addresses do not survive a
game restart — if the process dies mid-search, re-run discovery (scan/track)
and start over; the checkpoint tells you where you were.

A successful step teleports the player (+25 m up by default): later steps poke
relative to the NEW cam_pos, which is fine — the search is over addresses, not
values.

Usage
  tpbisect.py <pid> <cand1.json> [--delta-x DX --delta-y DY --delta-z DZ]
              [--wait S] [--out PATH] [--max-steps N]

Exit codes
  0 converged (survivor printed); 1 usage; 2 incomplete / game crashed.
"""

import argparse
import json
import sys
import time
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import memscan as ms  # noqa: E402

EXIT_OK = 0
EXIT_USAGE = 1
EXIT_INCOMPLETE = 2


def proc_alive(pid: int) -> bool:
    h = ms.kernel32.OpenProcess(0x0400, False, pid)  # QUERY_INFORMATION only
    if not h:
        return False
    ms.kernel32.CloseHandle(h)
    return True


def settle(pid, max_s=6.0, quiet_s=0.6, thresh=0.05):
    """Wait until cam_pos stops changing (player landed after a teleport).

    Without this, a mid-fall camera registers as "moved" on the next poke and
    the search recurses into the wrong half."""
    h = ms.open_process(pid)
    last = None
    stable_since = None
    t0 = time.time()
    while time.time() - t0 < max_s:
        info = ms.read_campos(h)
        if info is None or not info["valid"]:
            return False
        cur = info["cam_pos"]
        if last is not None and max(abs(a - b) for a, b in zip(cur, last)) < thresh:
            if stable_since is None:
                stable_since = time.time()
            elif time.time() - stable_since >= quiet_s:
                return True
        else:
            stable_since = None
        last = cur
        time.sleep(0.3)
    return True


def poke_triple(pid, addrs, target):
    """Write the same float triple to every region-checked writable address."""
    h = ms.open_process(pid)
    written, failed = [], []
    data = np.array(target, dtype=np.float32).tobytes()
    for addr in addrs:
        mbi = ms.query_region(h, addr)
        protect = (mbi.Protect & 0xFF) if mbi else 0
        if not mbi or mbi.State != ms.MEM_COMMIT or protect not in ms._WRITABLE:
            failed.append(addr)
            continue
        if ms.write_mem(h, addr, data):
            written.append(addr)
        else:
            failed.append(addr)
    return written, failed


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("pid", type=int)
    p.add_argument("cand", help="track output JSON with candidates")
    p.add_argument("--delta-x", type=float, default=0.0)
    p.add_argument("--delta-y", type=float, default=0.0)
    p.add_argument("--delta-z", type=float, default=25.0,
                   help="test offset (default +25 m up: safe, no terrain clash)")
    p.add_argument("--tiny", action="store_true",
                   help="crash-free mode: +0.01 m on X (1 cm), detect the X "
                        "component of cam_pos only. Never teleports the player, "
                        "so no torn-physics crash; float32 at ~1e3 coords has "
                        "~1.2e-4 resolution, so 1 cm is ~16 ulps — visible.")
    p.add_argument("--wait", type=float, default=1.5)
    p.add_argument("--out", help="checkpoint JSON (written after every step)")
    p.add_argument("--max-steps", type=int, default=24)
    args = p.parse_args(argv)

    cands = json.loads(Path(args.cand).read_text(encoding="utf-8"))
    addrs = sorted(c["addr"] for c in cands["candidates"])
    if not addrs:
        sys.stderr.write("empty candidate set\n")
        return EXIT_USAGE

    steps = []
    step = 0
    while len(addrs) > 1:
        if not proc_alive(args.pid):
            sys.stderr.write(f"step {step}: game process died — restart and "
                             f"re-run discovery (checkpoint: {args.out})\n")
            return EXIT_INCOMPLETE
        if not settle(args.pid):
            sys.stderr.write("cam_pos unreadable/unstable — aborting\n")
            return EXIT_INCOMPLETE
        half_n = (len(addrs) + 1) // 2
        half = addrs[:half_n]
        rest = addrs[half_n:]

        h = ms.open_process(args.pid)
        info = ms.read_campos(h)
        if info is None or not info["valid"]:
            sys.stderr.write("no valid cam_pos — is the game rendering?\n")
            return EXIT_INCOMPLETE
        cur = info["cam_pos"]
        if args.tiny:
            target = [cur[0] + 0.01, cur[1], cur[2]]
        else:
            target = [cur[0] + args.delta_x, cur[1] + args.delta_y,
                      cur[2] + args.delta_z]
        written, failed = poke_triple(args.pid, half, target)
        time.sleep(max(args.wait, 1.0) if args.tiny else args.wait)
        if not proc_alive(args.pid):
            steps.append({"step": step, "n": len(addrs), "written": len(written),
                          "moved": None, "crashed": True})
            _checkpoint(args.out, steps, addrs, None)
            sys.stderr.write(f"step {step}: game crashed during poke — "
                             f"restart and re-run discovery\n")
            return EXIT_INCOMPLETE
        after_info = ms.read_campos(h)
        if after_info is None:
            steps.append({"step": step, "n": len(addrs), "written": len(written),
                          "moved": None, "crashed": True})
            _checkpoint(args.out, steps, addrs, None)
            sys.stderr.write(f"step {step}: section vanished mid-step "
                             f"(game dying?) — restart and re-run discovery\n")
            return EXIT_INCOMPLETE
        after = after_info["cam_pos"]
        if args.tiny:
            dx = after[0] - cur[0]
            moved = (0.005 <= dx <= 0.05
                     and abs(after[1] - cur[1]) < 0.002
                     and abs(after[2] - cur[2]) < 0.002)
        else:
            moved = max(abs(a - b) for a, b in zip(after, cur)) > 0.5
        steps.append({"step": step, "n": len(addrs), "written": len(written),
                      "failed": len(failed), "moved": moved,
                      "cam_before": cur, "cam_after": after})
        print(f"step {step}: {len(addrs)} cands, poked {len(written)} "
              f"(first 0x{half[0]:08x}..0x{half[-1]:08x}), moved={moved}")
        addrs = half if moved else rest
        step += 1
        _checkpoint(args.out, steps, addrs, None)
        if step >= args.max_steps:
            sys.stderr.write("max-steps reached without converging\n")
            return EXIT_INCOMPLETE

    print(f"converged: 0x{addrs[0]:08x} ({len(steps)} steps)")
    _checkpoint(args.out, steps, addrs, addrs[0])
    return EXIT_OK


def _checkpoint(out, steps, addrs, survivor):
    if not out:
        return
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    Path(out).write_text(json.dumps(
        {"steps": steps, "survivors": [hex(a) for a in addrs],
         "survivor": hex(survivor) if survivor is not None else None},
        indent=1), encoding="utf-8")


if __name__ == "__main__":
    sys.exit(main())
