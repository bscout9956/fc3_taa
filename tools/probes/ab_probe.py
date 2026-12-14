r"""Interleave TAA on/off and compare, so scene drift stops drowning the signal.

    ab_probe.py --pid 20420 --rect 690,390,1150,660 --cycles 6 --frames 15

One long burst per condition cannot answer "does the resolve change the image",
because FC3 animates grass and water: measured earlier, the same condition two minutes
apart differed by 12.21 luma levels while on-vs-off seconds apart differed by 8.28.
The drift was larger than the effect.

Interleaving fixes that. Each state is sampled repeatedly, so the two things can be
measured against each other:

    within   difference between two samples of the SAME state, adjacent in time
    across   difference between the two states, adjacent in time

If `across` is meaningfully larger than `within`, the resolve does something visible.
If they are comparable, the resolve is not changing the image and the user's
"no visual difference" is right.

Each sample is the mean of `--frames` captures rather than a single frame, which cuts
capture noise so a systematic difference stands out.

Toggling goes through research/taa_toggle.py's section write, not the F9 key path, so no
`taa: runtime toggle` log line is emitted. The state is read back after every write.
"""

import argparse
import ctypes
import ctypes.wintypes as wt
import os
import sys
import time

import numpy as np

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from taa_toggle import Section  # noqa: E402

user32 = ctypes.windll.user32


def get_hwnd(pid):
    found = []

    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def cb(hwnd, _):
        p = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid and user32.IsWindowVisible(hwnd):
            found.append(hwnd)
        return True

    user32.EnumWindows(cb, 0)
    return found[0] if found else 0


def parse_rect(s):
    parts = [int(x) for x in s.replace("x", ",").split(",")]
    if len(parts) != 4:
        raise SystemExit(f"--rect wants l,t,r,b, got {s!r}")
    return tuple(parts)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--pid", type=int, required=True)
    ap.add_argument("--rect", required=True)
    ap.add_argument("--cycles", type=int, default=6)
    ap.add_argument("--frames", type=int, default=15)
    ap.add_argument("--settle", type=float, default=0.5)
    args = ap.parse_args()

    import mss

    user32.SetProcessDPIAware()
    hwnd = get_hwnd(args.pid)
    if hwnd:
        user32.SetForegroundWindow(hwnd)
    l, t, r, b = parse_rect(args.rect)
    w, h = r - l, b - t
    region = {"left": l, "top": t, "width": w, "height": h}
    sec = Section()

    print(f"crop {w}x{h}  cycles={args.cycles}  frames={args.frames}  pid={args.pid}")
    print("order:", " ".join("OFF" if i % 2 else "ON" for i in range(args.cycles)))

    samples = []  # (paused, mean_image, stamp)
    with mss.mss() as sct:
        for i in range(args.cycles):
            paused = i % 2 == 1
            sec.set(paused)
            time.sleep(args.settle)
            acc = np.zeros((h, w), dtype=np.float64)
            for _ in range(args.frames):
                img = sct.grab(region)
                a = np.frombuffer(img.rgb, dtype=np.uint8).reshape(h, w, 3)
                acc += (0.299 * a[:, :, 0] + 0.587 * a[:, :, 1] + 0.114 * a[:, :, 2])
            samples.append((paused, acc / args.frames, time.time()))
            print(f"  cycle {i}: {'OFF' if paused else 'ON '} "
                  f"readback={sec.get()} mean={acc.mean() / args.frames:.3f}")

    # Every pair of samples, sorted by whether the two states agree. Restricting to
    # *adjacent* pairs leaves `within` empty when the order alternates every cycle,
    # which is the normal order here -- so the baseline has to come from same-state
    # pairs anywhere in the run, not from neighbours.
    same, diff = [], []
    for i in range(len(samples)):
        for j in range(i + 1, len(samples)):
            d = float(np.abs(samples[i][1] - samples[j][1]).mean())
            (same if samples[i][0] == samples[j][0] else diff).append(d)

    def summ(name, v):
        if not v:
            print(f"{name:8s} (none)")
            return
        a = np.array(v)
        print(f"{name:11s} n={len(a):3d}  median={np.median(a):.4f}  "
              f"min={a.min():.4f}  max={a.max():.4f}")

    summ("same-state", same)
    summ("on-vs-off", diff)

    on = np.mean([s[1] for s in samples if not s[0]], axis=0)
    off = np.mean([s[1] for s in samples if s[0]], axis=0)
    sys_diff = on - off
    print(f"systematic  |ON-OFF| mean={np.abs(sys_diff).mean():.4f}  "
          f"max={np.abs(sys_diff).max():.4f}  "
          f"(mean level ON={on.mean():.3f} OFF={off.mean():.3f})")

    # The verdict has to be a comparison, not a single number: the resolve matters
    # only if the state difference stands out against the drift within one state.
    if same and diff:
        s_med = float(np.median(same))
        d_med = float(np.median(diff))
        print(f"ratio on-vs-off / same-state = {d_med / s_med:.2f}x"
              if s_med > 0 else "same-state median is 0 (image frozen)")
    return 0


if __name__ == "__main__":
    sys.exit(main())