"""Check the shader's reprojection round-trip before it ships.

The invariant is strong and cheap: with the previous frame's matrices equal to the
current frame's, reprojecting a pixel must land back on *exactly* that pixel. Any error
in the depth->w recovery, in the view reconstruction, or in a transpose shows up here as
an offset.

The old shader pushed float4(ndcX, ndcY, depth, 1.0) through inv(VP) with w fixed at 1.
This script reproduces that formulation too, so the size of the old error is measured
rather than asserted — it should be large, and it should move with depth.

WHAT THIS SCRIPT IS NOT — read before trusting a PASS
-----------------------------------------------------
It is a **mathematical unit test**, not a verification of the game's camera. Three limits:

1. **It is partly self-consistent, not independent.** Reconstruction and projection share
   the same decoded assumptions, so a convention error present in both can cancel. The
   `VP == P @ V` check helps, but it validates internal consistency rather than
   correspondence with the renderer. A PASS here does not establish that these matrices
   are the ones the engine rendered with — that needs the in-game camera provenance lines
   (the `cb_note_bind` / `res_bound_*` log lines), which compare the decoded camera against
   the constant buffer the production shader actually reads.

2. **The sky rotation test proves sensitivity, not correctness.** It rotates a synthetic
   matrix and checks the screen position moves. It does not establish that the direction
   transform matches the engine's rotation convention or its temporal camera matrices.

3. **Jitter conventions are untested.** `reproject_sky` accepts jx/jy but nothing here
   calls it with nonzero values. The production shader runs jittered projections, so the
   "accounted for exactly once" property is not covered — a fix for translation-induced
   sky smear could still introduce jitter-dependent ghosting.

A further trap this script once fell into: it prints PASS with every figure at 0.000e+00
when no payload was examined at all. It now counts what it tested and fails on zero.

Usage: python tools/analysis/check_reproject.py LOG 0xADDR [--m11-sign -1] [--limit N]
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


def reproject_sky(uv, inv_v, vp, m00, m11, jx=0.0, jy=0.0):
    """Mirror of ReprojectSky(): a sky pixel is a DIRECTION, not a position.

    The difference that matters is the w component. A position carries w=1, so every
    translation in the matrix applies to it. A direction carries w=0, so the translation
    column contributes nothing and only rotation survives -- which is what an infinitely
    distant ray should do when the camera moves.

    Direction construction: a direction is scale-invariant, so pick w=1 and z=-1. For
    depth==1 that is exactly proportional to the far-plane ray ReconstructView would
    produce, so the two paths agree on direction.
    """
    ndc_x = uv[0] * 2.0 - 1.0 - jx
    ndc_y = 1.0 - uv[1] * 2.0 - jy
    d = np.array([ndc_x / m00, ndc_y / m11, -1.0])
    d = d / np.linalg.norm(d)
    world = inv_v @ np.array([d[0], d[1], d[2], 0.0])
    clip = vp @ world
    ndc = clip[:2] / clip[3]
    return ((ndc[0] + 1.0) * 0.5, (1.0 - ndc[1]) * 0.5)


def shifted_vp(P, V, R, delta):
    """VP of a camera with the SAME rotation but a position moved by `delta`.

    V's translation column is -R@pos, so moving pos by delta subtracts R@delta from it.
    """
    v = np.array(V, dtype=float)
    v[:3, 3] = v[:3, 3] - np.array(R, dtype=float) @ np.array(delta, dtype=float)
    return np.array(P, dtype=float) @ v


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
    worst_sky_rt = 0.0
    worst_sky_shift = 0.0
    sky_rot_delta = 0.0
    pos_shift_delta = 0.0
    tested = 0
    skipped = 0
    available = len(payloads(path, res))
    for n, (ts, sig) in enumerate(payloads(path, res)[:limit]):
        nf = len(sig) // 4
        if nf <= POS_IDX + 3:
            skipped += 1
            continue
        tested += 1
        # Per-payload maxima, separate from the globals below. The globals are the right
        # thing to decide PASS/FAIL on, but printing them per payload reports a cumulative
        # worst across every payload examined so far, which reads as if payload 3 were
        # worse than it is. Both are kept: local for diagnosis, global for the verdict.
        loc_rt = loc_half = loc_near = 0.0
        loc_sky_rt = loc_sky_shift = loc_sky_rot = loc_pos_shift = 0.0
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
                e = max(abs(back[0] - uv[0]), abs(back[1] - uv[1]))
                loc_rt = max(loc_rt, e)
                worst_rt = max(worst_rt, e)

        # Half 1: depth -> view -> world -> uv must return the uv it started from.
        uv0, depth0 = (0.4, 0.6), 0.42
        view = reconstruct_view(uv0, depth0, m00, m11, m22, m23)
        world = inv_v @ np.array([view[0], view[1], view[2], 1.0])
        uv_back, depth_back = project(world, vp)
        e = max(abs(uv_back[0] - uv0[0]), abs(uv_back[1] - uv0[1]),
                abs(depth_back - depth0))
        loc_half = max(loc_half, e)
        worst_half = max(worst_half, e)

        # Half 2: inv(V) must undo V exactly.
        world = np.array(pos) + np.array([3.0, -2.0, 7.0])
        view_true = np.array(V) @ np.array([world[0], world[1], world[2], 1.0])
        rt = inv_v @ view_true
        e = float(np.abs(rt - np.append(world, 1.0)).max())
        loc_half = max(loc_half, e)
        worst_half = max(worst_half, e)

        # Half 3: the near plane. This is the only check that can settle the depth
        # convention, because it anchors on a value derived from P's own structure
        # rather than on a conversion this script also chose. zn = -m23/m22 is where
        # depth=0 must land. A 2d-1 conversion puts it at -m23/(m22-1), which is
        # *not* zn -- it lands in front of the near plane, i.e. at geometry that
        # cannot exist. Both conventions agree at depth=1, so the far plane cannot
        # distinguish them; the near plane can.
        zn = -m23 / m22
        e = abs(reconstruct_view((0.5, 0.5), 0.0, m00, m11, m22, m23)[2] - zn)
        loc_near = max(loc_near, e)
        worst_near = max(worst_near, e)
        # ... and the near plane itself has to be a plausible camera near distance.
        # This is a PLAUSIBILITY heuristic, not proof: it can only say the decoded
        # projection parameters look camera-like. It cannot establish that they belong to
        # the game camera rather than to some other buffer that happens to decode.
        if not (0.001 < abs(zn) < 10.0):
            print(f"  WARNING: implied near plane {zn:.6f} is not a plausible camera distance")
        worst_near = max(worst_near, 0.0 if 0.001 < abs(zn) < 10.0 else 1.0)

        # --- Sky reprojection ---------------------------------------------------
        # "It compiles" is not a sky test. Three properties are, and the middle one is
        # the entire reason this path exists.
        #
        # 1. prev == cur: a sky ray must come back to its own uv.
        # 2. TRANSLATION INVARIANCE. Move the camera, keep its rotation: sky uv must not
        #    move at all. This is what feeding depth==1 through the position path got
        #    wrong -- it put the point on the far plane (~7692 units out here) and then
        #    dragged it across the screen, which is the canopy-against-sky smear.
        # 3. ROTATION SENSITIVITY. Sky must move when the camera turns. If it did not, it
        #    would be pinned to the screen and would not be reprojection at all.
        delta = (37.0, -11.0, 5.0)
        vp_shift = shifted_vp(P, V, R, delta)
        a = np.deg2rad(1.0)
        ry = np.array([[np.cos(a), 0.0, np.sin(a)],
                       [0.0, 1.0, 0.0],
                       [-np.sin(a), 0.0, np.cos(a)]])
        v_rot = np.array(V, dtype=float)
        v_rot[:3, :3] = ry @ v_rot[:3, :3]
        vp_rot = np.array(P, dtype=float) @ v_rot

        for uv in [(0.5, 0.5), (0.1, 0.1), (0.9, 0.2), (0.3, 0.8), (0.75, 0.6)]:
            base = reproject_sky(uv, inv_v, vp, m00, m11)
            e = max(abs(base[0] - uv[0]), abs(base[1] - uv[1]))
            loc_sky_rt = max(loc_sky_rt, e)
            worst_sky_rt = max(worst_sky_rt, e)

            shifted = reproject_sky(uv, inv_v, vp_shift, m00, m11)
            e = max(abs(shifted[0] - base[0]), abs(shifted[1] - base[1]))
            loc_sky_shift = max(loc_sky_shift, e)
            worst_sky_shift = max(worst_sky_shift, e)

            turned = reproject_sky(uv, inv_v, vp_rot, m00, m11)
            e = max(abs(turned[0] - base[0]), abs(turned[1] - base[1]))
            loc_sky_rot = max(loc_sky_rot, e)
            sky_rot_delta = max(sky_rot_delta, e)

        # The contrast that proves test 2 is testing something: the POSITION path is
        # *not* translation-invariant. Same camera shift, same uv, real depth.
        for depth in (0.02, 0.2, 0.5, 0.9):
            base_p = reproject((0.5, 0.5), depth, inv_v, vp, m00, m11, m22, m23)
            shift_p = reproject((0.5, 0.5), depth, inv_v, vp_shift, m00, m11, m22, m23)
            e = max(abs(shift_p[0] - base_p[0]), abs(shift_p[1] - base_p[1]))
            loc_pos_shift = max(loc_pos_shift, e)
            pos_shift_delta = max(pos_shift_delta, e)

        # Sanity: the VP field must actually be P @ V, or vp_shift/vp_rot above are
        # built from an inconsistent pair and tests 2 and 3 mean nothing.
        vp_consistency = float(np.abs(np.array(P, dtype=float) @ np.array(V, dtype=float)
                                      - np.array(VP, dtype=float)).max())

        # The old formulation, measured for scale: w forced to 1, raw depth as clip.z.
        clip_old = vp @ np.array([0.4 * 2 - 1, 1.0 - 0.6 * 2, 0.42, 1.0])
        pw = clip_old[3] if abs(clip_old[3]) > 1e-6 else 1e-6
        old_uv = ((clip_old[0] / pw + 1.0) * 0.5, (1.0 - clip_old[1] / pw) * 0.5)

        print(f"payload {n} ts={ts}  (figures below are THIS payload only)")
        print(f"  round-trip (20 uv x depth pairs) max uv error = {loc_rt:.3e}")
        print(f"  half-checks max abs error                    = {loc_half:.3e}")
        print(f"  near-plane (depth=0 -> zn={zn:.7f}) error    = {loc_near:.3e}")
        print(f"  sky round-trip (prev==cur)  max uv error     = {loc_sky_rt:.3e}")
        print(f"  sky under camera TRANSLATION {delta} drift   = {loc_sky_shift:.3e}  (must be ~0)")
        print(f"  sky under 1deg ROTATION      moves by       = {loc_sky_rot:.3e}  (must be > 0)")
        print(f"  POSITION path under same translation moves  = {loc_pos_shift:.3e}  (contrast)")
        print(f"  VP == P @ V consistency                      = {vp_consistency:.3e}")
        print(f"  OLD (w=1, raw depth as clip.z) lands at uv=({old_uv[0]:.4f},{old_uv[1]:.4f})"
              f" instead of (0.4000,0.6000)")

    # A vacuous pass is worse than a failure. Every accumulator above starts at 0.0, so
    # a run that examined no payload reports "stable to 0.000e+00" for a test that never
    # ran. That happened: the payloads for 0x2f0af4c0 are 608 bytes and the decoder needs
    # POS_IDX+4 = 156 floats = 624, so all of them were skipped and the tool still said
    # PASS. Count what was actually tested and refuse to pass on nothing.
    if tested == 0:
        print(f"FAIL: no payload was tested — {available} found for {res}, "
              f"{skipped} skipped as too short (need > {POS_IDX + 3} floats = "
              f">{(POS_IDX + 4) * 4} bytes). The PASS this would otherwise print "
              f"would be vacuous.")
        return 1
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
    if worst_sky_rt > 1e-5:
        print(f"FAIL: sky does not reproject onto itself (err {worst_sky_rt:.3e})")
        return 1
    if worst_sky_shift > 1e-5:
        print(f"FAIL: sky MOVES under camera translation (drift {worst_sky_shift:.3e}) -- "
              f"the direction path is not translation-invariant, so it is not sky reprojection")
        return 1
    if sky_rot_delta < 1e-4:
        print(f"FAIL: sky does not move under rotation (only {sky_rot_delta:.3e}) -- "
              f"it would be pinned to the screen, not reprojected")
        return 1
    if vp_consistency > 1e-3:
        print(f"FAIL: VP field is not P @ V (err {vp_consistency:.3e}) -- the translation "
              f"and rotation tests above are built on an inconsistent matrix pair")
        return 1
    print(f"PASS: round-trip stable to {worst_rt:.3e} uv; halves agree to "
          f"{worst_half:.3e}; near plane exact to {worst_near:.3e}")
    print(f"      sky: self {worst_sky_rt:.3e}, translation-invariant to "
          f"{worst_sky_shift:.3e}, rotation-sensitive by {sky_rot_delta:.3e}")
    return 0


if __name__ == "__main__":
    sys.exit(main())