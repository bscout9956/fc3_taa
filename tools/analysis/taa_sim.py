"""Offline accumulation simulator for the FC3 TAA resolve.

Mirrors taa_resolve.hlsl's temporal loop for a STATIC camera (pure sub-pixel jitter,
no rotation/translation), so the reprojection reduces to a screen-space shift and depth
drops out. It answers the question the in-game runs keep circling: does the EMA actually
converge to a sharp image when registration is exact, and if it does not, which piece of
the resolve (linear history sampling, the 3x3 clamp, the blend) is responsible?

Model
-----
* Scene S is a supersampled continuous image (ss x the render grid); grid node (a,b) is a
  scene sample, and render position u maps to node position u*ss - 0.5 so that with ss=1
  render pixel i samples node i exactly.
* Frame k is rendered with jitter J_k (pixels). The patch shifts the image by +J, so the
  pixel at centre c shows the scene at c - J:  I_k(c) = S(c - J_k).
* Resolve at pixel c:
    - current  = I_k(c)                                (point sample)
    - history  = out_{k-1} sampled at c + (J_{k-1}-J_k) (linear or point)
    - clamp history into the current 3x3 neighbourhood min/max (optional)
    - out_k = (1-hw)*current + hw*history
* hw is effectively 0 on the first frame (the HIST_VALID gate writes a real resolve first).

The jitter schedule and the blend/clamp/sampler choices match the shader, so convergence
here means the maths is sound and any in-game blur must come from the inputs (camera,
depth, frame pairing); divergence localises the mechanism. `misregister` injects a known
constant offset to validate the instrument reproduces the symptom when registration is
deliberately broken.

Run:  harness/.venv/Scripts/python.exe tools/analysis/taa_sim.py
"""
import sys

import numpy as np


def make_scene(W, H, ss=4, seed=0):
    rng = np.random.default_rng(seed)
    SW, SH = W * ss, H * ss
    y, x = np.mgrid[0:SH, 0:SW].astype(np.float64)
    S = np.zeros((SH, SW, 3))
    S[..., 0] = 0.30 + 0.15 * (x / SW)
    S[..., 1] = 0.30 + 0.15 * (y / SH)
    S[..., 2] = 0.40
    # High-contrast sharp rectangles: edges stress registration.
    S[SH // 4:SH // 2, SW // 4:SW // 2] = (0.90, 0.20, 0.20)
    S[SH // 2:3 * SH // 4, SW // 2:3 * SW // 4] = (0.20, 0.90, 0.20)
    S[SH // 8:3 * SH // 8, SW // 2 + SW // 8:SW // 2 + 3 * SW // 8] = (0.10, 0.10, 0.90)
    # Fine high-frequency texture: sub-pixel content the jitter must resolve.
    S += (0.08 * np.sin(x * 0.9) * np.sin(y * 0.9))[..., None]
    S += 0.01 * rng.normal(size=S.shape)
    return np.clip(S, 0.0, 1.0), ss


def _bilinear(img, xs, ys):
    """Sample img (H,W,3) at coords where integer xs = texel boundary, xs=i+0.5 = texel
    i centre. Clamps to edges."""
    H, W, _ = img.shape
    tx = xs - 0.5
    ty = ys - 0.5
    x0 = np.floor(tx).astype(np.int64)
    y0 = np.floor(ty).astype(np.int64)
    fx = (tx - x0)[..., None]
    fy = (ty - y0)[..., None]
    x0c = np.clip(x0, 0, W - 1)
    y0c = np.clip(y0, 0, H - 1)
    x1 = np.clip(x0 + 1, 0, W - 1)
    y1 = np.clip(y0 + 1, 0, H - 1)
    return (img[y0c, x0c] * (1 - fx) * (1 - fy)
            + img[y0c, x1] * fx * (1 - fy)
            + img[y1, x0c] * (1 - fx) * fy
            + img[y1, x1] * fx * fy)


def sample_scene(S, ss, xs, ys):
    """Scene at render-pixel-centre coords xs, ys. Render position u -> node u*ss-0.5,
    and _bilinear evaluates at (arg - 0.5), so pass u*ss."""
    return _bilinear(S, xs * ss, ys * ss)


def render_frame(S, ss, Jx, Jy, W, H):
    jj, ii = np.mgrid[0:H, 0:W]
    return sample_scene(S, ss, ii + 0.5 - Jx, jj + 0.5 - Jy)


def jitter_px(k):
    return [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)][k % 4]


def neighbourhood_minmax(cur):
    H, W, _ = cur.shape
    p = np.pad(cur, ((1, 1), (1, 1), (0, 0)), mode="edge")
    mn = np.full_like(cur, 1e9)
    mx = np.full_like(cur, -1e9)
    for dy in (-1, 0, 1):
        for dx in (-1, 0, 1):
            s = p[1 + dy:1 + dy + H, 1 + dx:1 + dx + W]
            mn = np.minimum(mn, s)
            mx = np.maximum(mx, s)
    return mn, mx


def laplacian_energy(img):
    lap = (4 * img[1:-1, 1:-1] - img[:-2, 1:-1] - img[2:, 1:-1]
           - img[1:-1, :-2] - img[1:-1, 2:])
    return float(np.mean(np.abs(lap)))


def grad_energy(img):
    return float(np.mean(np.abs(np.diff(img, axis=1)))
                 + np.mean(np.abs(np.diff(img, axis=0))))


def simulate(hw, jitter_on, nframes=48, use_clamp=True, hist_sample="linear",
             scene=None, W=320, H=180, misregister=0.0):
    S, ss = scene
    hist = None
    Jprev = (0.0, 0.0)
    curve = []
    jj, ii = np.mgrid[0:H, 0:W]
    for k in range(nframes):
        Jx, Jy = jitter_px(k) if jitter_on else (0.0, 0.0)
        cur = render_frame(S, ss, Jx, Jy, W, H)
        if hist is None:
            out = cur.copy()
        else:
            dx = (Jprev[0] - Jx) + misregister
            dy = (Jprev[1] - Jy) + misregister
            xs = ii + 0.5 + dx
            ys = jj + 0.5 + dy
            if hist_sample == "linear":
                h = _bilinear(hist, xs, ys)
            else:
                h = _bilinear(hist, np.round(xs), np.round(ys))
            if use_clamp:
                mn, mx = neighbourhood_minmax(cur)
                h = np.clip(h, mn, mx)
            out = (1.0 - hw) * cur + hw * h
        Jprev = (Jx, Jy)
        hist = out
        curve.append((laplacian_energy(out), grad_energy(out)))
    return curve


def main():
    W, H = 320, 180
    scene = make_scene(W, H, ss=4, seed=1)
    ref = render_frame(scene[0], scene[1], 0.0, 0.0, W, H)
    ref_lap = laplacian_energy(ref)
    print(f"scene reference (single frame): lap={ref_lap:.4f}\n")

    header = (f"{'hw':>4} {'jit':>5} {'clamp':>5} {'samp':>6} {'misreg':>6} | "
              + " ".join(f"f{n:>2}" for n in (1, 4, 8, 16, 32, 47)))
    print(header)
    print("-" * len(header))

    def row(hw, jit, clamp, samp, misreg=0.0):
        curve = simulate(hw, jit, nframes=48, use_clamp=clamp, hist_sample=samp,
                         scene=scene, W=W, H=H, misregister=misreg)
        laps = [c[0] for c in curve]
        picks = [laps[n - 1] for n in (1, 4, 8, 16, 32, 47)]
        print(f"{hw:>4.1f} {str(jit):>5} {str(clamp):>5} {samp:>6} {misreg:>6.2f} | "
              + " ".join(f"{p:.3f}" for p in picks))

    for hw in (0.0, 0.5, 0.9):
        for jit in (True, False):
            row(hw, jit, True, "linear")
    print()
    # Instrument validation: clamp off and a deliberate misregistration must blur.
    row(0.9, True, False, "linear")
    row(0.9, True, True, "linear", misreg=0.5)
    row(0.9, True, True, "point")
    print("\n(lap = mean |discrete Laplacian|; higher = sharper. Convergence = the curve")
    print(" rises toward the single-frame reference and holds.)")
    return 0


if __name__ == "__main__":
    sys.exit(main())