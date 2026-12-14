"""Check the analytic inv(VP) that camera.rs ships against a numeric inverse.

taaproxy/src/camera.rs builds inv(VP) as inv(V) * inv(P) rather than by general
cofactor inversion, because V is rigid and P keeps the projection's sparse shape:

    inv(V) = [R^T | -R^T p]
    inv(P) = [[1/m00, 0,      0,       0     ],
              [0,      1/m11, 0,       0     ],
              [0,      0,     0,      -1     ],
              [0,      0,     1/m23, m22/m23 ]]

The second block is derived from P * x = e_i, column by column: the last row of P is
(0,0,-1,0), which forces x[2] = 0 for e0/e1 and x[2] = -1 for e3; the third row then
gives x[3] = 1/m23 for e2 and x[3] = m22/m23 for e3.

This script reproduces the Rust loop *exactly* — same indexing, same partial sums — and
compares the result against numpy.linalg.inv(VP). If the two agree to float epsilon on
real captured payloads, the shortcut is sound; a mismatch means the closed form is wrong
and the general inverse is needed instead.

Usage: python tools/analysis/check_vp_inv.py LOG 0xADDR [--m11-sign -1] [--limit N]
"""
import sys

import numpy as np

from check_vp import decode, payloads, POS_IDX  # noqa: F401  (same directory)


def analytic_inv_vp(P, V, R, pos):
    """Mirror of camera.rs inv_view_proj, including its loop structure."""
    m00, m11, m22, m23 = P[0][0], P[1][1], P[2][2], P[2][3]
    ip = [
        [1.0 / m00, 0.0, 0.0, 0.0],
        [0.0, 1.0 / m11, 0.0, 0.0],
        [0.0, 0.0, 0.0, -1.0],
        [0.0, 0.0, 1.0 / m23, m22 / m23],
    ]
    ivp = [[0.0] * 4 for _ in range(4)]
    for i in range(4):
        for j in range(4):
            s = 0.0
            for k in range(4):
                if i == 3:
                    a = 1.0 if k == 3 else 0.0
                elif k == 3:
                    a = pos[i]
                else:
                    a = R[i][k]
                s += a * ip[k][j]
            ivp[i][j] = s
    return ivp


def main():
    path, res = sys.argv[1], sys.argv[2]
    m11_sign, limit = -1.0, 3
    args = sys.argv[3:]
    i = 0
    while i < len(args):
        if args[i] == "--m11-sign":
            m11_sign = float(args[i + 1]); i += 2
        elif args[i] == "--limit":
            limit = int(args[i + 1]); i += 2
        else:
            i += 1

    import struct
    worst = 0.0
    payloads_found = 0
    for n, (ts, sig) in enumerate(payloads(path, res)[:limit]):
        import struct as _s
        nf = len(sig) // 4
        if nf <= POS_IDX + 3:
            print(f"payload {n}: too short ({nf} floats)")
            continue
        f = _s.unpack_from("<" + "f" * nf, sig, 0)
        P, V, VP, R, pos, m00, m11abs, m22, m23 = decode(f, m11_sign)

        got = np.array(analytic_inv_vp(P, V, R, pos), dtype=np.float64)
        vp = np.array(VP, dtype=np.float64)
        want = np.linalg.inv(vp)

        # Is the closed form equal to the numeric inverse? Scaled by the matrix's own
        # magnitude, so the residual is relative rather than absolute.
        scale = max(1.0, float(np.abs(want).max()))
        err = float(np.abs(got - want).max()) / scale
        # Conditioning context for the float32 number below. VP spans world units of
        # thousands against clip units of ~1, and the near/far pair (zn=0.1, zf~8000)
        # makes it genuinely ill-conditioned, so a large float32 residual is expected
        # and is NOT evidence that the closed form is wrong. numpy's own inverse shows
        # the same residual — that comparison is the control.
        cond = float(np.linalg.cond(vp))
        ident = np.eye(4, dtype=np.float32)
        prod_err = float(np.abs(got.astype(np.float32) @ vp.astype(np.float32) - ident).max())
        ctrl_err = float(np.abs(want.astype(np.float32) @ vp.astype(np.float32) - ident).max())
        worst = max(worst, err)
        payloads_found += 1
        print(f"payload {n} ts={ts}: analytic-vs-numpy rel_err={err:.3e}")
        print(f"           cond(VP)={cond:.3e}  |inv*VP-I|_max f32: mine={prod_err:.3e} "
              f"numpy={ctrl_err:.3e}  (equal => conditioning, not the formula)")

    if payloads_found == 0:
        print("FAIL: no payloads decoded — the check proved nothing")
        return 1
    if worst > 1e-4:
        print(f"FAIL: worst relative error {worst:.3e} — closed form is wrong")
        return 1
    print(f"PASS: analytic inv(VP) matches numpy on {payloads_found} payload(s), "
          f"worst rel_err={worst:.3e}")
    return 0


if __name__ == "__main__":
    sys.exit(main())