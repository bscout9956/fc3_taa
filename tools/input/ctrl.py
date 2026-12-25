"""In-game control capture + measurement for the TAA accumulation study (CURRENT-ISSUES §3/§4).

Complements fc3_ctl.py (navigation) and cfg_knobs.py (runtime knobs). This tool captures the
game window and measures the two signatures the audit tracks:

  gradient energy  mean|dI/dx| + mean|dI/dy| over a crop -- the sharpness proxy. The audit's
                   hw sweep reads this; a falling value means the accumulate is softening.
  MAD              mean|A-B| over a crop, between consecutive burst frames -- the phase-shimmer
                   proxy. Jitter-on cycling shows up here; a converged static output does not.

Capture uses PIL ImageGrab on the window rect (fast enough for a tight burst); focus is taken
through fc3_ctl.focus so the game is foreground and not occluded.

DPI awareness: importing fc3_ctl initializes the process as PER_MONITOR_AWARE_V2,
so GetWindowRect and ImageGrab both operate in physical pixels.

Usage:
  ctrl.py pick  --pid P                       propose the highest-gradient static crop
  ctrl.py cap   --pid P --out DIR --count N [--interval MS] [--crop x0,y0,x1,y1]
  ctrl.py grad  --pid P --crop x0,y0,x1,y1    one capture, gradient energy of the crop
  ctrl.py mad   --pid P --crop ... --count N  capture N frames, MAD between consecutive pairs
  ctrl.py cmp   A.png B.png [--crop ...]      gradient energy + MAD of two saved images
"""
import argparse
import ctypes
import os
import sys
import time

import numpy as np
from PIL import Image, ImageGrab

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import fc3_ctl  # noqa: E402  (tools/ root; get_hwnd/focus, DPI awareness init)

user32 = fc3_ctl.user32


class RECT(ctypes.Structure):
    _fields_ = [("l", ctypes.c_long), ("t", ctypes.c_long),
                ("r", ctypes.c_long), ("b", ctypes.c_long)]


def window_rect(hwnd):
    r = RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return r.l, r.t, r.r, r.b


def grab(hwnd, crop=None):
    """Capture the window (or a sub-rect of it) as an HxWx3 uint8 array."""
    l, t, rr, b = window_rect(hwnd)
    img = ImageGrab.grab(bbox=(l, t, rr, b))
    a = np.asarray(img.convert("RGB"), dtype=np.uint8)
    if crop is not None:
        x0, y0, x1, y1 = crop
        a = a[y0:y1, x0:x1]
    return a


def grad_energy(a):
    dx = np.abs(np.diff(a.astype(np.float32), axis=1))
    dy = np.abs(np.diff(a.astype(np.float32), axis=0))
    return float(dx.mean() + dy.mean())


def mad(a, b):
    return float(np.mean(np.abs(a.astype(np.float32) - b.astype(np.float32))))


def parse_crop(s):
    if not s:
        return None
    x0, y0, x1, y1 = (int(v) for v in s.split(","))
    return (x0, y0, x1, y1)


def cmd_pick(args):
    hwnd = fc3_ctl.focus(args.pid)
    if not hwnd:
        print("no focused window for pid", args.pid); return 2
    l, t, rr, b = window_rect(hwnd)
    full = grab(hwnd)
    H, W, _ = full.shape
    print(f"window {W}x{H} at ({l},{t})")
    # tile gradient energy on a coarse grid, propose the best 200x120 region
    tw, th = 200, 120
    best = None
    for y in range(0, H - th, th // 2):
        for x in range(0, W - tw, tw // 2):
            g = grad_energy(full[y:y + th, x:x + tw])
            if best is None or g > best[0]:
                best = (g, x, y)
    g, x, y = best
    print(f"best crop {x},{y},{x+tw},{y+th}  grad={g:.3f}")
    print(f"--crop {x},{y},{x + tw},{y + th}")
    return 0


def cmd_cap(args):
    hwnd = fc3_ctl.focus(args.pid)
    if not hwnd:
        print("no focused window"); return 2
    os.makedirs(args.out, exist_ok=True)
    crop = parse_crop(args.crop)
    for i in range(args.count):
        a = grab(hwnd, crop)
        Image.fromarray(a).save(os.path.join(args.out, f"f{i:02d}.png"))
        if args.interval:
            time.sleep(args.interval / 1000.0)
    print(f"captured {args.count} -> {args.out}" + (f" crop={crop}" if crop else ""))
    return 0


def cmd_grad(args):
    hwnd = fc3_ctl.focus(args.pid)
    if not hwnd:
        print("no focused window"); return 2
    a = grab(hwnd, parse_crop(args.crop))
    print(f"grad={grad_energy(a):.4f}  shape={a.shape}")
    return 0


def cmd_mad(args):
    hwnd = fc3_ctl.focus(args.pid)
    if not hwnd:
        print("no focused window"); return 2
    crop = parse_crop(args.crop)
    frames = [grab(hwnd, crop) for _ in range(args.count)]
    mads = [mad(frames[i], frames[i + 1]) for i in range(len(frames) - 1)]
    print("mad consecutive:", " ".join(f"{m:.3f}" for m in mads))
    print(f"mad mean={np.mean(mads):.3f} max={np.max(mads):.3f}")
    return 0


def cmd_cmp(args):
    a = np.asarray(Image.open(args.a).convert("RGB"), dtype=np.uint8)
    b = np.asarray(Image.open(args.b).convert("RGB"), dtype=np.uint8)
    crop = parse_crop(args.crop)
    if crop:
        x0, y0, x1, y1 = crop
        a, b = a[y0:y1, x0:x1], b[y0:y1, x0:x1]
    print(f"gradA={grad_energy(a):.4f} gradB={grad_energy(b):.4f} mad={mad(a, b):.3f}")
    return 0


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="cmd", required=True)
    for name, fn in (("pick", cmd_pick), ("cap", cmd_cap), ("grad", cmd_grad),
                     ("mad", cmd_mad), ("cmp", cmd_cmp)):
        sp = sub.add_parser(name)
        sp.add_argument("--pid", type=int, default=0)
        sp.add_argument("--crop", default="")
        if name == "cap":
            sp.add_argument("--out", required=True)
            sp.add_argument("--count", type=int, default=6)
            sp.add_argument("--interval", type=int, default=0)
        if name == "mad":
            sp.add_argument("--count", type=int, default=6)
        if name == "cmp":
            sp.add_argument("a"); sp.add_argument("b")
        sp.set_defaults(fn=fn)
    args = p.parse_args()
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())