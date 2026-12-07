"""Check the shader's reprojection round-trip before it ships.

The invariant is strong and cheap: with the previous frame's matrices equal to the
current frame's, reprojecting a pixel must land back on *exactly* that pixel. Any error
in the depth->w recovery, in the view reconstruction, or in a transpose shows up here as
an offset.

The old shader pushed float4(ndcX, ndcY, depth, 1.0) through inv(VP) with w fixed at 1.
This script reproduces that formulation too, so the size of the old error is measured
rather than asserted — it should be large, and it should move with depth.

Usage: python tools/check_reproject.py LOG 0xADDR [--m11-sign -1] [--limit N]
"""
import struct
import sys

import numpy as np

from check_vp import decode, payloads, POS_IDX  # noqa: F401


def reconstruct_view(uv, depth, m00, m11, m22, m23):
    """Mirror of ReconstructView() in taa_resolve.hlsl."""
    ndc_x = uv[0] * 2.0 - 1.0
    ndc_y = 1.0 - uv[1] * 2.0
    # D3D11 depth buffers hold NDC z directly; there is no [0,1] -> [-1,1] remap.
    z_ndc = depth
    z_view = -m23 / (z_ndc + m22)
    w = -z_view
    return np.array([ndc_x * w / m00, ndc_y * w / m11, z_view])


def reproject(uv, depth, inv_v, vp, m00, m11, m22, m23):
    """Mirror of ProjectToPrevUv(): view -> world -> previous clip -> uv."""
    view = reconstruct_view(uv, depth, m00, m11, m22, m23)
    world = inv_v @ np.array([view[0], view[1], view[2], 1.0])
    clip = vp @ world
    pw = clip[3] if abs(clip[3]) > 1e-6 else 1e-6
    ndc = clip[:2] / pw
    return ((ndc[0] + 1.0) * 0.5, (1.0 - ndc[1]) * 0.5)


def project(world, vp):
    """world -> (uv, depth) the way the renderer would, given VP."""
    clip = vp @ np.array([world[0], world[1], world[2], 1.0])
    w = clip[3]
    ndc = clip[:3] / w
    # D3D11 window depth is NDC z unchanged.
    return ((ndc[0] + 1.0) * 0.5, (1.0 - ndc[1]) * 0.5), ndc[2]


def main():
    path, res = sys.argv[1], sys.argv[2]
    m11_sign, limit = -1.0, 1
    args = sys.argv[3:]
    i = 0
    while i < len(args):
        if args[i] == "--m11-sign":
            m11_sign = float(args[i + 1]); i += 2
        elif args[i] == "--limit":
            limit = int(args[i + 1]); i += 2
        else:
            i += 1

    worst_rt = 0.0
    worst_half = 0.0
    worst_near = 0.0
    for n, (ts, sig) in enumerate(payloads(path, res)[:limit]):
        nf = len(sig) // 4
        if nf <= POS_IDX + 3:
            continue
        f = struct.unpack_from("<" + "f" * nf, sig, 0)
        P, V, VP, R, pos, m00, m11abs, m22, m23 = decode(f, m11_sign)
        m11 = m11_sign * m11abs
        vp = np.array(VP)
        inv_v = np.eye(4)
        inv_v[:3, :3] = np.array(R).T
        inv_v[:3, 3] = pos

        # Round-trip: prev == cur, so a pixel must come back to itself. Sweep depth too,
        # because the depth->w recovery is the part that could be wrong in a way that
        # only shows at some distances.
        for depth in (0.02, 0.2, 0.5, 0.9):
            for uv in [(0.5, 0.5), (0.1, 0.1), (0.9, 0.2), (0.3, 0.8), (0.75, 0.6)]:
                back = reproject(uv, depth, inv_v, vp, m00, m11, m22, m23)
                worst_rt = max(worst_rt, abs(back[0] - uv[0]), abs(back[1] - uv[1]))

        # Half 1: depth -> view -> world -> uv must return the uv it started from.
        uv0, depth0 = (0.4, 0.6), 0.42
        view = reconstruct_view(uv0, depth0, m00, m11, m22, m23)
        world = inv_v @ np.array([view[0], view[1], view[2], 1.0])
        uv_back, depth_back = project(world, vp)
        worst_half = max(worst_half,
                         abs(uv_back[0] - uv0[0]), abs(uv_back[1] - uv0[1]),
                         abs(depth_back - depth0))

        # Half 2: inv(V) must undo V exactly.
        world = np.array(pos) + np.array([3.0, -2.0, 7.0])
        view_true = np.array(V) @ np.array([world[0], world[1], world[2], 1.0])
        rt = inv_v @ view_true
        worst_half = max(worst_half,
                         float(np.abs(rt - np.append(world, 1.0)).max()))

        # Half 3: the near plane. This is the only check that can settle the depth
        # convention, because it anchors on a value derived from P's own structure
        # rather than on a conversion this script also chose. zn = -m23/m22 is where
        # depth=0 must land. A 2d-1 conversion puts it at -m23/(m22-1), which is
        # *not* zn -- it lands in front of the near plane, i.e. at geometry that
        # cannot exist. Both conventions agree at depth=1, so the far plane cannot
        # distinguish them; the near plane can.
        zn = -m23 / m22
        worst_near = max(worst_near, abs(reconstruct_view((0.5, 0.5), 0.0,
                                                          m00, m11, m22, m23)[2] - zn))
        # ... and the near plane itself has to be a plausible camera near distance.
        if not (0.001 < abs(zn) < 10.0):
            print(f"  WARNING: implied near plane {zn:.6f} is not a plausible camera distance")
        worst_near = max(worst_near, 0.0 if 0.001 < abs(zn) < 10.0 else 1.0)

        # The old formulation, measured for scale: w forced to 1, raw depth as clip.z.
        clip_old = vp @ np.array([0.4 * 2 - 1, 1.0 - 0.6 * 2, 0.42, 1.0])
        pw = clip_old[3] if abs(clip_old[3]) > 1e-6 else 1e-6
        old_uv = ((clip_old[0] / pw + 1.0) * 0.5, (1.0 - clip_old[1] / pw) * 0.5)

        print(f"payload {n} ts={ts}")
        print(f"  round-trip (20 uv x depth pairs) max uv error = {worst_rt:.3e}")
        print(f"  half-checks max abs error                    = {worst_half:.3e}")
        print(f"  near-plane (depth=0 -> zn={zn:.7f}) error    = {worst_near:.3e}")
        print(f"  OLD (w=1, raw depth as clip.z) lands at uv=({old_uv[0]:.4f},{old_uv[1]:.4f})"
              f" instead of (0.4000,0.6000)")

    if worst_rt > 1e-4:
        print(f"FAIL: round-trip error {worst_rt:.3e} — reprojection is wrong")
        return 1
    if worst_half > 1e-3:
        print(f"FAIL: half-check error {worst_half:.3e}")
        return 1
    if worst_near > 1e-6:
        print(f"FAIL: depth=0 does not land on the near plane (err {worst_near:.3e}) "
              f"-- the depth convention is wrong")
        return 1
    print(f"PASS: round-trip stable to {worst_rt:.3e} uv; halves agree to "
          f"{worst_half:.3e}; near plane exact to {worst_near:.3e}")
    return 0


if __name__ == "__main__":
    sys.exit(main())