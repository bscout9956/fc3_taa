"""Measure temporal stability of the resolved image.

    stability.py --selftest                 # verify the shift estimator's sign
    stability.py --pid 19748 --n 60 --rect 448,180,1216,612 --out ev/on

The question this answers is the user's: "the whole image jitters slightly when TAA is
enabled". Mean absolute difference cannot answer it, because FC3 animates foliage and
water, so every pair of frames differs no matter what. What distinguishes a *stable*
resolve from a *moving* one is whether the difference is a **global translation**.

So each consecutive pair is measured two ways:

  mad    mean |B - A| over the crop -- sensitive to any change at all
  shift  (dx, dy) in pixels of the global translation taking A to B, from phase
         correlation with a parabolic subpixel fit
  conf   height of the correlation peak relative to its mean -- how much the shift
         estimate can actually be trusted on this pair

A converged TAA resolve with a static camera should show shift near zero on every pair,
with mad dominated by the animated foliage. A resolve whose output tracks the current
frame's jitter instead of its own history shows a shift that cycles on the jitter
period (4 frames here: camera.rs jitter_px).

Frames are grabbed in one process as fast as the desktop allows, so the sample rate is
set by the capture, not by the game. `dups` counts consecutive pairs with mad == 0,
which is how a paused or very low framerate run reveals itself: a burst of duplicates
means the game was not rendering between grabs, and the shifts mean nothing.
"""

import argparse
import ctypes
import ctypes.wintypes as wt
import os
import sys
import time

import numpy as np
from mss.tools import to_png

user32 = ctypes.windll.user32


def get_hwnd(pid: int) -> int:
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


def window_rect(pid: int):
    """Screen rect of the process's visible window, or None."""
    hwnd = get_hwnd(pid)
    if not hwnd:
        return None
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return r.left, r.top, r.right, r.bottom


def parse_rect(s):
    parts = [int(x) for x in s.replace("x", ",").split(",")]
    if len(parts) != 4:
        raise SystemExit(f"--rect wants l,t,r,b, got {s!r}")
    return tuple(parts)


def grayscale(rgb, w, h):
    """mss hands over packed RGB rows; take luma so the metric is colour-independent."""
    a = np.frombuffer(rgb, dtype=np.uint8).reshape(h, w, 3).astype(np.float64)
    return 0.299 * a[:, :, 0] + 0.587 * a[:, :, 1] + 0.114 * a[:, :, 2]


UP = 4  # zero-pad factor: correlation surface resolved to 1/UP pixel. --up overrides.


def phase_shift(a, b, up=UP):
    """Global translation from a to b, in pixels. Positive dx means b is right of a.

    A Hann window tapers the crop so the FFT does not see a hard edge, which otherwise
    leaks energy across the whole spectrum and buries the peak.

    Sub-pixel resolution comes from zero-padding the cross-spectrum, which sinc-
    interpolates the correlation surface to 1/UP pixel. A parabolic fit on the native
    grid was tried first and is not usable here: it read a 0.25 px shift as 0.143 px on
    the integer grid and as 0.436 px when refitted on a 0.2 px grid, because the peak is
    broad and asymmetric rather than quadratic. --selftest catches both.
    """
    h, w = a.shape
    win = np.outer(np.hanning(h), np.hanning(w))
    fa = np.fft.fft2((a - a.mean()) * win)
    fb = np.fft.fft2((b - b.mean()) * win)
    cross = fa * np.conj(fb) / (np.abs(fa) * np.abs(fb) + 1e-12)

    H, W = up * h, up * w
    padded = np.zeros((H, W), dtype=np.complex128)
    oy, ox = H // 2 - h // 2, W // 2 - w // 2
    padded[oy:oy + h, ox:ox + w] = np.fft.fftshift(cross)
    r = np.fft.ifft2(np.fft.ifftshift(padded)).real

    iy, ix = np.unravel_index(np.argmax(r), r.shape)
    # ifftshift already put zero frequency at index 0, so the peak index *is* the signed
    # offset in padded units -- no centre to subtract. Wrap so a shift past the middle is
    # read the short way round.
    sy = iy if iy <= H // 2 else iy - H
    sx = ix if ix <= W // 2 else ix - W

    # Sign fixed empirically by --selftest: fa*conj(fb) peaks at -d, not +d.
    return -sx / up, -sy / up, float(r.max() / (np.abs(r).mean() + 1e-12))


def selftest():
    """The estimator is only worth anything if its sign is right. Check it."""
    rng = np.random.default_rng(7)
    base = np.zeros((180, 320))
    for _ in range(400):
        y, x = rng.integers(0, 180, 2), rng.integers(0, 320, 2)
        base[y, x] += rng.random() * 200
    base = np.array(
        [np.convolve(row, np.ones(3) / 3, mode="same") for row in base.T]
    ).T

    print("true_dx true_dy   got_dx   got_dy   conf")
    worst = 0.0
    for dx, dy in [(0.0, 0.0), (0.25, 0.0), (-0.25, 0.0), (0.0, 0.25), (0.5, -0.5), (1.0, 2.0)]:
        # Shift by a non-integer amount with an FFT so the ground truth is exact.
        h, w = base.shape
        fy, fx = np.fft.fftfreq(h)[:, None], np.fft.fftfreq(w)[None, :]
        phase = np.exp(-2j * np.pi * (dy * fy + dx * fx))
        shifted = np.fft.ifft2(np.fft.fft2(base) * phase).real
        gx, gy, conf = phase_shift(base, shifted)
        err = max(abs(gx - dx), abs(gy - dy))
        worst = max(worst, err)
        print(f"{dx:7.2f} {dy:7.2f}  {gx:8.3f} {gy:8.3f}  {conf:6.1f}   err={err:.4f}")
    print(f"worst error = {worst:.4f} px")
    return 0 if worst < 0.05 else 1


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--selftest", action="store_true")
    ap.add_argument("--pid", type=int, default=0)
    ap.add_argument("--n", type=int, default=60)
    ap.add_argument("--rect", default="")
    ap.add_argument("--out", default="ev/stability")
    ap.add_argument("--settle", type=int, default=0)
    ap.add_argument("--up", type=int, default=UP,
                    help="zero-pad factor; shift resolution is 1/this many pixels")
    args = ap.parse_args()

    if args.selftest:
        return selftest()

    import mss

    if args.rect:
        rect = parse_rect(args.rect)
    else:
        wr = window_rect(args.pid) if args.pid else None
        if not wr:
            raise SystemExit("no --rect and no window found for --pid")
        # Skip the left third: the perf overlay lives in the top-left corner and
        # rewrites itself every frame, which would dominate every difference.
        l, t, r, b = wr
        w, h = r - l, b - t
        rect = (l + int(w * 0.35), t + int(h * 0.25), l + int(w * 0.95), t + int(h * 0.85))

    l, t, r, b = rect
    w, h = r - l, b - t
    print(f"crop {w}x{h} at {l},{t}   n={args.n}   pid={args.pid}   up={args.up}")
    if args.pid:
        hwnd = get_hwnd(args.pid)
        user32.SetForegroundWindow(hwnd)
        print(f"foreground={user32.GetForegroundWindow() == hwnd}")

    if args.settle:
        time.sleep(args.settle / 1000.0)

    os.makedirs(os.path.dirname(args.out) or ".", exist_ok=True)
    frames, stamps = [], []
    with mss.mss() as sct:
        region = {"left": l, "top": t, "width": w, "height": h}
        for _ in range(args.n):
            img = sct.grab(region)
            frames.append(grayscale(img.rgb, w, h))
            stamps.append(time.perf_counter())

    print(f"captured {len(frames)} in {stamps[-1] - stamps[0]:.3f}s "
          f"({(len(frames) - 1) / max(stamps[-1] - stamps[0], 1e-9):.1f} fps)")

    print("\n  i     dms     mad     dx      dy    conf")
    shifts, mads, gaps = [], [], []
    for i in range(1, len(frames)):
        a, b = frames[i - 1], frames[i]
        mad = float(np.abs(b - a).mean())
        dx, dy, conf = phase_shift(a, b, args.up)
        gaps.append((stamps[i] - stamps[i - 1]) * 1000)
        mads.append(mad)
        shifts.append((dx, dy))
        print(f"{i:3d} {gaps[-1]:6.1f} {mad:7.3f} {dx:+7.3f} {dy:+7.3f} {conf:6.1f}")

    s = np.array(shifts)
    mag = np.hypot(s[:, 0], s[:, 1])
    print(f"\ndups    = {sum(1 for m in mads if m == 0.0)}/{len(mads)}")
    print(f"mad     mean={np.mean(mads):.4f}  max={np.max(mads):.4f}")
    print(f"|shift| mean={mag.mean():.4f}px  median={np.median(mag):.4f}px  "
          f"max={mag.max():.4f}px")
    print(f"shift x mean={s[:, 0].mean():+.4f} std={s[:, 0].std():.4f}  "
          f"y mean={s[:, 1].mean():+.4f} std={s[:, 1].std():.4f}")

    for idx in (0, len(frames) // 2, len(frames) - 1):
        p = f"{args.out}_{idx:03d}.png"
        grey = frames[idx].astype(np.uint8)
        with open(p, "wb") as f:
            f.write(to_png(np.dstack([grey] * 3), (w, h)))
        print(f"saved {p}")
    return 0


if __name__ == "__main__":
    sys.exit(main())