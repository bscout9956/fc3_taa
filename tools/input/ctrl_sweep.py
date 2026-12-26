"""Run the §3/§4 in-game control matrix in one session: TAA-off baseline, hw sweep with
jitter ON, hw sweep with jitter OFF, and burst MAD (phase shimmer) for both.

Everything is set through the live settings section (Local\\FC3TAA_Cfg) so no relaunch is
needed: FLAGS_A bit B_TAA=0x1 gates the resolve, B_JITTER=0x400 gates jitter injection, and
OFF_HW (f32) is the history weight the resolve reads every frame. Capture is the game window
via ctrl.grab; the measurement crop is the static gazebo (see CURRENT-ISSUES §3/§4 note).

Usage:  harness/.venv/Scripts/python.exe tools/input/ctrl_sweep.py --pid P [--crop x0,y0,x1,y1]
"""
import argparse
import ctypes
import os
import struct
import sys
import time

import numpy as np

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "ctl"))

import cfg_knobs
import ctrl
import fc3_ctl

B_TAA = 0x1
B_JITTER = 0x400
CROP_DEFAULT = (500, 250, 700, 370)  # static gazebo, excludes minimap/sky/title bar


def set_flags(buf, set_bits=0, clr_bits=0):
    cur = struct.unpack_from("<I", buf, cfg_knobs.OFF_FLAGS_A)[0]
    new = (cur | set_bits) & ~clr_bits
    struct.pack_into("<I", buf, cfg_knobs.OFF_FLAGS_A, new)
    return new


def set_hw(buf, hw):
    struct.pack_into("<f", buf, cfg_knobs.OFF_HW, hw)


def grad_of(hwnd, crop):
    return ctrl.grad_energy(ctrl.grab(hwnd, crop))


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--pid", type=int, required=True)
    p.add_argument("--crop", default="")
    p.add_argument("--settle", type=float, default=1.5)
    args = p.parse_args()
    crop = ctrl.parse_crop(args.crop) or CROP_DEFAULT

    hwnd = fc3_ctl.focus(args.pid)
    if not hwnd:
        print("no focused window"); return 2

    buf, how = cfg_knobs.open_section()
    print(f"section={how} crop={crop}")

    def settle():
        time.sleep(args.settle)

    results = {}

    # --- Control 1: TAA-off baseline (raw jittered frame = scene truth) ---
    set_flags(buf, clr_bits=B_TAA); settle()
    results["tao_off_jit_on"] = grad_of(hwnd, crop)
    set_flags(buf, set_bits=B_TAA); settle()

    # --- Control 3: hw sweep, jitter ON ---
    set_flags(buf, set_bits=B_JITTER); settle()
    for hw in (0.0, 0.25, 0.5, 0.75, 0.9):
        set_hw(buf, hw); settle()
        results[f"jit_on_hw{hw}"] = grad_of(hwnd, crop)

    # --- Control 2: hw sweep, jitter OFF ---
    set_flags(buf, clr_bits=B_JITTER); settle()
    for hw in (0.0, 0.25, 0.5, 0.75, 0.9):
        set_hw(buf, hw); settle()
        results[f"jit_off_hw{hw}"] = grad_of(hwnd, crop)

    # --- Burst MAD (phase shimmer), jitter ON then OFF ---
    set_flags(buf, set_bits=B_JITTER); set_hw(buf, 0.9); settle()
    frames = [ctrl.grab(hwnd, crop) for _ in range(6)]
    mad_on = [ctrl.mad(frames[i], frames[i + 1]) for i in range(5)]
    set_flags(buf, clr_bits=B_JITTER); settle()
    frames = [ctrl.grab(hwnd, crop) for _ in range(6)]
    mad_off = [ctrl.mad(frames[i], frames[i + 1]) for i in range(5)]

    # --- restore shipping defaults ---
    set_flags(buf, set_bits=B_TAA | B_JITTER); set_hw(buf, 0.5); settle()

    base = results["tao_off_jit_on"]
    print(f"\nbaseline TAA-off (jitter on): grad={base:.3f}")
    print("\nhw sweep (grad, fraction of baseline):")
    print(f"{'hw':>5} {'jit ON':>16} {'jit OFF':>16}")
    for hw in (0.0, 0.25, 0.5, 0.75, 0.9):
        on = results[f"jit_on_hw{hw}"]; off = results[f"jit_off_hw{hw}"]
        print(f"{hw:>5.2f} {on:>8.3f} ({on/base:>4.2f}) {off:>8.3f} ({off/base:>4.2f})")
    print(f"\nburst MAD jitter ON : mean={np.mean(mad_on):.3f} max={np.max(mad_on):.3f} "
          f"vals={[round(m,2) for m in mad_on]}")
    print(f"burst MAD jitter OFF: mean={np.mean(mad_off):.3f} max={np.max(mad_off):.3f} "
          f"vals={[round(m,2) for m in mad_off]}")
    cfg_knobs.kernel32.UnmapViewOfFile(ctypes.cast(ctypes.addressof(buf), ctypes.c_void_p))
    return 0


if __name__ == "__main__":
    sys.exit(main())