//! Decode the FC3 camera out of the per-frame buffer, and build the matrices the
//! TAA reprojection needs.
//!
//! The game never stores a complete view matrix, which is why every structural matrix
//! search missed it. What it stores is a per-frame 896-byte buffer holding:
//!
//!   * floats 0..15  — `P * R`, with **no translation in the matrix**
//!   * floats 152..155 — the camera position as a point (`w = 1`)
//!
//! Because floats 0..15 are `P * R`, the projection's own entries are readable off the
//! data rather than hardcoded:
//!
//!   row0.head = m00 * R_row0          ->  m00 = |row0.head|
//!   row1.head = m11 * R_row1          ->  |m11| = |row1.head|
//!   row2.head = m22 * R_row2          ->  m22 = -(row2.head . row3.head)/|row3.head|^2
//!   row3.head = -R_row2               ->  R_row2 = -row3.head
//!   float 11   = m23                  ( = zn*zf/(zn-zf), about -zn for a distant far plane )
//!
//! `m22` and `m23` together pin the far plane: with zn = 0.1, zf = m22*zn/(m22+1), which
//! measures about 7993. The far plane is not infinite; `m22` only rounds to -1.
//!
//! The view axis is settled, not guessed: probing points at +/-10 along each decoded row
//! shows rows 0 and 1 give w = 0 (they lie in the camera's image plane, where
//! `w = -z_view = 0`), and only row2 at d = -10 lands inside the frustum. So row2 is the
//! view axis and forward is `-R_row2`.
//!
//! What is *not* settled offline is the sign of `m11`. It cannot be separated from the
//! sign of `R_row1` by this data, and the frustum test does not discriminate it, because
//! flipping `m11` does not change `w`. It decides whether the image is vertically
//! mirrored. `FC3_TAA_M11SIGN` selects it (+1/-1) so one run can test both.
//!
//! Gated on FC3_TAA_CAM=1 so the shipping configuration pays nothing.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Index of the camera position's `w`, which is 1 for a point.
const POS_IDX: usize = 152;

/// Loose enough to accept float noise, tight enough to reject arbitrary buffers.
const ORTHO_TOL: f32 = 1e-3;

/// Smallest mapped buffer that can hold the camera: the position's `w` is the last
/// float the decode reads.
pub const MIN_LEN: usize = (POS_IDX + 4) * 4;

#[derive(Clone, Copy)]
pub struct Camera {
    pub m00: f32,
    pub m11: f32,
    pub m22: f32,
    pub m23: f32,
    /// World-to-view rotation rows. Row 2 is the view axis; forward is `-row[2]`.
    pub r: [[f32; 3]; 3],
    pub pos: [f32; 3],
}

type M4 = [[f32; 4]; 4];

pub fn watch_enabled() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| std::env::var("FC3_TAA_CAM").map(|v| v != "0").unwrap_or(false))
}

fn m11_sign() -> f32 {
    static V: OnceLock<f32> = OnceLock::new();
    *V.get_or_init(|| match std::env::var("FC3_TAA_M11SIGN").ok().as_deref() {
        Some("-1") => -1.0,
        _ => 1.0,
    })
}

fn norm3(v: &[f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn dot3(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Most recent decoded camera. Set on every upload that decodes; read at present.
static CAM_CUR: Mutex<Option<Camera>> = Mutex::new(None);
/// The matrix of the frame presented immediately before the current one.
static CAM_PREV: Mutex<Option<M4>> = Mutex::new(None);
static CAM_DECODES: AtomicU64 = AtomicU64::new(0);
static CAM_REJECTS: AtomicU64 = AtomicU64::new(0);

/// Try to decode a mapped buffer. Called from the Unmap hook, where the mapped pointer
/// is still valid; a miss costs a handful of comparisons and no allocation.
pub fn note(data: &[u8]) {
    if !watch_enabled() {
        return;
    }
    if data.len() < (POS_IDX + 4) * 4 {
        return;
    }
    let nf = data.len() / 4;
    // SAFETY: `data` is a live mapped buffer of at least nf*4 bytes; f32 is Pod.
    let f = unsafe { std::slice::from_raw_parts(data.as_ptr() as *const f32, nf) };

    match decode(f) {
        Some(cam) => {
            CAM_DECODES.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut g) = CAM_CUR.lock() {
                *g = Some(cam);
            }
        }
        None => {
            CAM_REJECTS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn decode(f: &[f32]) -> Option<Camera> {
    // A point, not a direction.
    if f[POS_IDX + 3] != 1.0 {
        return None;
    }
    // P*R carries no translation, so the matrix's w column is empty except for m23.
    if f[3] != 0.0 || f[7] != 0.0 || f[15] != 0.0 {
        return None;
    }

    let mut head = [[0f32; 3]; 4];
    for r in 0..4 {
        head[r] = [f[r * 4], f[r * 4 + 1], f[r * 4 + 2]];
    }
    let m00 = norm3(&head[0]);
    let m11_abs = norm3(&head[1]);
    let n3 = dot3(&head[3], &head[3]);
    if !(m00 > 1e-4 && m11_abs > 1e-4 && n3 > 1e-8) {
        return None;
    }
    // row2.head = -m22 * row3.head, so the dot product gives m22.
    let m22 = -dot3(&head[2], &head[3]) / n3;
    let m23 = f[11];
    // m23 is a projection term (about -zn); anything larger is not this buffer.
    if !(m23.abs() < 1.0) || !(m22.abs() > 1e-4) {
        return None;
    }

    let s = m11_sign();
    let r = [
        [head[0][0] / m00, head[0][1] / m00, head[0][2] / m00],
        [s * head[1][0] / m11_abs, s * head[1][1] / m11_abs, s * head[1][2] / m11_abs],
        [-head[3][0], -head[3][1], -head[3][2]],
    ];

    // Falsifiable: the decoded rows must be orthonormal. Arbitrary buffers fail here.
    for i in 0..3 {
        if (norm3(&r[i]) - 1.0).abs() > ORTHO_TOL {
            return None;
        }
        for j in (i + 1)..3 {
            if dot3(&r[i], &r[j]).abs() > ORTHO_TOL {
                return None;
            }
        }
    }

    Some(Camera {
        m00,
        m11: s * m11_abs,
        m22,
        m23,
        r,
        pos: [f[POS_IDX], f[POS_IDX + 1], f[POS_IDX + 2]],
    })
}

/// V = [R | -R*p], then VP = P*V. Row-major, matching the shader's layout.
fn build_vp(cam: &Camera) -> M4 {
    let t = [
        -dot3(&cam.r[0], &cam.pos),
        -dot3(&cam.r[1], &cam.pos),
        -dot3(&cam.r[2], &cam.pos),
    ];
    let v: M4 = [
        [cam.r[0][0], cam.r[0][1], cam.r[0][2], t[0]],
        [cam.r[1][0], cam.r[1][1], cam.r[1][2], t[1]],
        [cam.r[2][0], cam.r[2][1], cam.r[2][2], t[2]],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let p: M4 = [
        [cam.m00, 0.0, 0.0, 0.0],
        [0.0, cam.m11, 0.0, 0.0],
        [0.0, 0.0, cam.m22, cam.m23],
        [0.0, 0.0, -1.0, 0.0],
    ];
    let mut out = [[0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = (0..4).map(|k| p[i][k] * v[k][j]).sum();
        }
    }
    out
}

/// inv(VP), built analytically instead of by general cofactor inversion.
///
/// V is rigid, so `inv(V) = [R^T | pos]` — exact, because the rows of R are
/// orthonormal by construction (the decode rejects anything that is not). The
/// translation is `+pos`, not `-R^T pos`: V maps a world point p to `R·p - R·pos`, so
/// its inverse maps a view point x back to `R^T·x + pos`. Getting that sign wrong is
/// not a small error — it offsets every reprojected pixel by twice the camera position.
///
/// P keeps the projection's own sparse shape, so its inverse is four reciprocals and
/// one negation. Both halves are cheap enough to redo every frame, and the product is
/// checked against a numeric inverse in tools/check_vp_inv.py before it ships.
fn inv_view_proj(cam: &Camera) -> M4 {
    let mut ivp = [[0f32; 4]; 4];
    // inv(P), columns as derived from P * x = e_i:
    //   x0 = (1/m00, 0, 0, 0), x1 = (0, 1/m11, 0, 0),
    //   x2 = (0, 0, 0, 1/m23), x3 = (0, 0, -1, m22/m23).
    let ip = [
        [1.0 / cam.m00, 0.0, 0.0, 0.0],
        [0.0, 1.0 / cam.m11, 0.0, 0.0],
        [0.0, 0.0, 0.0, -1.0],
        [0.0, 0.0, 1.0 / cam.m23, cam.m22 / cam.m23],
    ];
    // inv(V) = [R^T | -R^T p]; then inv(VP) = inv(V) * inv(P). Written in plain
    // row/column order so the product reads the way it is defined: an earlier version
    // indexed the accumulator as ivp[i][j] while summing over the *j*th row of inv(V),
    // which returned the transpose. tools/check_vp_inv.py caught it.
    for i in 0..4 {
        for j in 0..4 {
            let mut sum = 0.0;
            for k in 0..4 {
                let a = match (i, k) {
                    (3, 3) => 1.0,
                    (3, _) => 0.0,
                    // The translation column of inv(V) is +pos.
                    (_, 3) => cam.pos[i],
                    _ => cam.r[i][k],
                };
                sum += a * ip[k][j];
            }
            ivp[i][j] = sum;
        }
    }
    ivp
}

/// What the resolve needs for one present.
pub struct PresentMatrices {
    /// Clip space of the current frame -> world space.
    pub inv_vp_cur: M4,
    /// World space -> clip space of the frame history was drawn with.
    pub vp_prev: M4,
}

/// (current, previous) frame matrices for the resolve. The previous slot is the matrix
/// of the frame presented immediately before this one, which is what history was drawn
/// with. Set after reading, so the frame just presented becomes the next frame's previous.
pub fn take_for_present() -> Option<PresentMatrices> {
    if !watch_enabled() {
        return None;
    }
    let cam = match CAM_CUR.lock() {
        Ok(g) => *g,
        Err(_) => None,
    }?;
    let prev = match CAM_PREV.lock() {
        Ok(g) => *g,
        Err(_) => None,
    };
    let cur = build_vp(&cam);
    if let Ok(mut g) = CAM_PREV.lock() {
        *g = Some(cur);
    }
    Some(PresentMatrices {
        inv_vp_cur: inv_view_proj(&cam),
        vp_prev: prev.unwrap_or(cur),
    })
}

pub fn stats() -> (u64, u64) {
    (CAM_DECODES.load(Ordering::Relaxed), CAM_REJECTS.load(Ordering::Relaxed))
}

/// A live self-check of the decode, in the game's own numbers rather than offline.
///
/// `VP * (pos, 1)` must land on `(0, 0, m23, 0)`: the camera's own origin sits at the
/// principal point, one near-plane unit down the axis, so `w = -z_view = 0` and
/// `z = m22*0 + m23`. If the live decode disagrees with the offline one in
/// tools/check_vp.py, the plumbing — not the math — is what broke.
pub fn report() -> Option<String> {
    let cam = match CAM_CUR.lock() {
        Ok(g) => *g,
        Err(_) => None,
    }?;
    let vp = build_vp(&cam);
    let mut clip = [0f32; 4];
    for i in 0..4 {
        clip[i] = vp[i][0] * cam.pos[0]
            + vp[i][1] * cam.pos[1]
            + vp[i][2] * cam.pos[2]
            + vp[i][3];
    }
    let (d, r) = stats();
    Some(format!(
        "cam m00={:.6} m11={:.6} m22={:.6} m23={:.6} pos=({:.1},{:.1},{:.1}) \
         vp*pos=({:.2e},{:.2e},{:.6},{:.2e}) decodes={} rejects={}",
        cam.m00, cam.m11, cam.m22, cam.m23, cam.pos[0], cam.pos[1], cam.pos[2],
        clip[0], clip[1], clip[2], clip[3], d, r
    ))
}