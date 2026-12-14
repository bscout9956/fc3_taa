"""Characterise the accumulation blur the taa_sim model produces.

Two questions the first run raised:
  1. Is the converged output a LOW-PASS of the scene (frequencies eaten) or a SHIFTED /
     ghosted copy (registration)?  -> frequency sweep + image diff.
  2. Does the feedback of the accumulated output cause it, or the sampling?  -> oracle.

Run:  harness/.venv/Scripts/python.exe tools/analysis/taa_diag.py
"""
import numpy as np

import taa_sim as ts


def sinusoid_scene(W, H, ss, f, axis=0):
    """Pure sinusoid at spatial frequency f (cycles/render-pixel) along `axis`."""
    SW, SH = W * ss, H * ss
    y, x = np.mgrid[0:SH, 0:SW].astype(np.float64)
    if axis == 0:
        S = 0.5 + 0.5 * np.sin(2 * np.pi * f * (x / ss))
    else:
        S = 0.5 + 0.5 * np.sin(2 * np.pi * f * (y / ss))
    return np.repeat(S[..., None], 3, axis=2), ss


def amplitude_at(img, f, W, ss, axis=0):
    """Magnitude of frequency f in a converged render-grid image, via sin/cos projection
    onto the pixel-centre sinusoid. Returns amplitude relative to the scene's true 0.5."""
    H, Wd, _ = img.shape
    j, i = np.mgrid[0:H, 0:Wd].astype(np.float64)
    coord = i if axis == 0 else j
    g = img[..., 0]
    g = g - g.mean()
    comps = []
    for fn in (np.sin, np.cos):
        ref = fn(2 * np.pi * f * coord)
        ref = ref - ref.mean()
        comps.append(np.sum(g * ref) / np.sum(ref * ref))
    # amplitude of the reconstructed sinusoid (peak), relative to true 0.5
    return float(np.hypot(comps[0], comps[1]) / 0.5)


def run_freq_sweep():
    W, H, ss = 320, 180, 4
    print("Frequency sweep: hw=0.9, 48 frames. amp = converged amplitude of the sinusoid")
    print("relative to its true amplitude (1.00 = fully preserved; <1 = eaten by the EMA).")
    print("Explicit last-frame amplitude (jitter ON vs OFF) and output Laplacian:")
    print(f"{'f':>6} {'amp_ON':>8} {'amp_OFF':>9} {'lap_ON':>8} {'lap_OFF':>8}")
    for f in (0.05, 0.1, 0.15, 0.2, 0.3, 0.4, 0.5):
        scene = sinusoid_scene(W, H, ss, f)
        last_on, last_off = last_frame(scene, 0.9, True, W, H), last_frame(scene, 0.9, False, W, H)
        amp_on = amplitude_at(last_on, f, W, ss, 0)
        amp_off = amplitude_at(last_off, f, W, ss, 0)
        print(f"{f:>6.2f} {amp_on:>8.3f} {amp_off:>9.3f} "
              f"{ts.laplacian_energy(last_on):>8.4f} {ts.laplacian_energy(last_off):>8.4f}")


def last_frame(scene, hw, jitter_on, W, H, nframes=48):
    """Re-run the loop but return the final output image (not just the energy curve)."""
    S, ss = scene
    hist = None
    Jprev = (0.0, 0.0)
    jj, ii = np.mgrid[0:H, 0:W]
    out = None
    for k in range(nframes):
        Jx, Jy = ts.jitter_px(k) if jitter_on else (0.0, 0.0)
        cur = ts.render_frame(S, ss, Jx, Jy, W, H)
        if hist is None:
            out = cur.copy()
        else:
            dx, dy = Jprev[0] - Jx, Jprev[1] - Jy
            h = ts._bilinear(hist, ii + 0.5 + dx, jj + 0.5 + dy)
            mn, mx = ts.neighbourhood_minmax(cur)
            h = np.clip(h, mn, mx)
            out = (1.0 - hw) * cur + hw * h
        Jprev = (Jx, Jy)
        hist = out
    return out


def run_converged_vs_truth():
    W, H = 320, 180
    scene = ts.make_scene(W, H, ss=4, seed=1)
    S, ss = scene
    # Truth: the scene at the pixel centres (what an unjittered render shows).
    truth = ts.render_frame(S, ss, 0.0, 0.0, W, H)
    last_on = last_frame(scene, 0.9, True, W, H)
    last_off = last_frame(scene, 0.9, False, W, H)
    print("Converged output vs truth (scene at pixel centres):")
    print(f"  truth      lap={ts.laplacian_energy(truth):.4f}")
    print(f"  jit ON     lap={ts.laplacian_energy(last_on):.4f}  "
          f"rms_err_vs_truth={np.sqrt(np.mean((last_on - truth) ** 2)):.4f}")
    print(f"  jit OFF    lap={ts.laplacian_energy(last_off):.4f}  "
          f"rms_err_vs_truth={np.sqrt(np.mean((last_off - truth) ** 2)):.4f}")
    # A single jittered frame for reference (what hw=0 shows).
    one = ts.render_frame(S, ss, *ts.jitter_px(0), W, H)
    print(f"  single jit frame lap={ts.laplacian_energy(one):.4f}  "
          f"rms_err_vs_truth={np.sqrt(np.mean((one - truth) ** 2)):.4f}")


def main():
    run_converged_vs_truth()
    print()
    run_freq_sweep()
    return 0


if __name__ == "__main__":
    import sys
    sys.exit(main())