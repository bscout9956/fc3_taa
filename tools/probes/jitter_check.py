"""Verify the jitter sign conventions the TAA proxy relies on.

Three separate places have to agree, and getting the sign wrong in any one of them
produces smear instead of supersampling:

  1. `camera::patch_jitter` adds an offset to the game's stored `P * R` buffer.
  2. `camera::build_vp` bakes the offset into vp_prev, via P[0][2] = -jx.
  3. `ReconstructView` in taa_resolve.hlsl removes it: xView = (ndcX - jxNdc)*w/m00.

The buffer patch is the awkward one. Its row 3 head is -R_row2, so adding `A * R_row2`
to row 0 moves clip.x by A * (R_row2 . (world - pos)) = A * z_view = -A * w, which moves
ndc.x by -A. The shader inverts +jx, so A must be -jx. This script measures both signs
rather than asserting either, because the derivation is easy to get backwards.

Run:  harness/.venv/Scripts/python.exe tools/probes/jitter_check.py
"""
import sys

import numpy as np


def main() -> int:
    rng = np.random.default_rng(7)
    # An arbitrary rotation and a camera near FC3's in-world position. The algebra is
    # rotation-independent, so a random orthonormal frame is as good as the real one
    # and avoids depending on a log capture.
    Q, _ = np.linalg.qr(rng.normal(size=(3, 3)))
    if np.linalg.det(Q) < 0:
        Q[:, -1] *= -1
    R = Q
    pos = np.array([1255.0, 185.0, 110.6])
    m00, m11, m22, m23 = 0.804380, 1.430009, -1.000013, -0.100001
    W, H = 1280.0, 720.0
    px, py = 0.25, -0.25
    jx, jy = 2 * px / W, 2 * py / H  # the NDC shift the shader must invert

    world = np.array([1240.0, 180.0, 95.0, 1.0])
    view = R @ (world[:3] - pos)
    xv, zv = view[0], view[2]
    w = -zv

    # The stored buffer is P * R: rows 0..2 head are m_ii * R_i, row 3 head is -R_2.
    M = np.zeros((4, 4))
    for i, m in enumerate((m00, m11, m22)):
        M[i, :3] = m * R[i]
    M[3, :3] = -R[2]
    M[2, 3] = m23

    base_x = M[0, :3] @ (world[:3] - pos)
    ok_base = np.allclose(base_x, m00 * xv)
    print(f"clip.x == m00*x_view before any patch : {ok_base}")

    worst = 0.0
    results = {}
    for A, B, label in ((-jx, -jy, "A=-jx (shipping)"), (jx, jy, "A=+jx (inverted)")):
        Mp = M.copy()
        Mp[0, :3] += A * R[2]
        Mp[1, :3] += B * R[2]
        ndx = (Mp[0, :3] @ (world[:3] - pos)) / w
        ndy = (Mp[1, :3] @ (world[:3] - pos)) / w
        shift = ndx - base_x / w
        # What ReconstructView does with the jittered NDC.
        rx = (ndx - jx) * w / m00
        ry = (ndy - jy) * w / m11
        err = max(abs(rx - xv), abs(ry - view[1]))
        results[label] = (shift, err)
        print(f"  {label:18s} ndc shift {shift:+.3e} (want {jx:+.3e})  reproj err {err:.3e}")

    # vp_prev: P[0][2] = -jx gives clip.x = m00*x_view - jx*z_view = m00*x_view + jx*w.
    P = np.zeros((4, 4))
    P[0, 0], P[1, 1], P[0, 2], P[1, 2] = m00, m11, -jx, -jy
    P[2, 2], P[2, 3], P[3, 2] = m22, m23, -1.0
    V = np.eye(4)
    V[:3, :3] = R
    V[:3, 3] = -R @ pos
    pc = (P @ V) @ world
    vp_shift = pc[0] / pc[3] - (m00 * xv / w)
    ok_vp = abs(vp_shift - jx) < 1e-12
    print(f"vp_prev ndc shift matches the same +jx : {ok_vp} ({vp_shift:+.3e})")

    good_shift, good_err = results["A=-jx (shipping)"]
    bad_shift, bad_err = results["A=+jx (inverted)"]
    ok = ok_base and ok_vp and abs(good_shift - jx) < 1e-12 and good_err < 1e-9
    # The inverted sign must be measurably worse, or the test proves nothing.
    ok &= bad_err > 100 * good_err
    print(f"\nJITTER CHECK {'PASS' if ok else 'FAIL'}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())